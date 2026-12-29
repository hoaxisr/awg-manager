//! Интеграционные тесты установки стороннего компонента из локального файла
//! (`POST /api/modules/probe-file`) на реальном пути HTTP.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Bytes;
use axum::http::StatusCode;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::auth::session::{COOKIE, Method, Who};
use crate::conn::{Conns, Limits};
use crate::sys::accept::Acceptor;
use crate::testutil::guarded;

/// Скрипт помощника `awgm-fetch`: при заданной `AWGM_TEST_FETCH` запускает настоящий бинарник
/// `awgm-fetch module` (`exec`), иначе проверяет магию zstd и распаковывает raw zstd tar-фикстуру.
const REAL_FILE_FETCH: &str = r#"if [ -n "${AWGM_TEST_FETCH:-}" ]; then
  if [ ! -x "$AWGM_TEST_FETCH" ]; then
    echo "AWGM_TEST_FETCH не найден или не исполняем: $AWGM_TEST_FETCH" >&2
    exit 1
  fi
  printf '%s' "$req" | exec "$AWGM_TEST_FETCH" module
fi
file=${req##*\"file\":\"}
file=${file%%\"*}
if [ "$file" = "$req" ] || [ ! -f "$file" ]; then
  echo "файл архива не найден" >&2
  exit 12
fi
magic=$(od -An -tx1 -N4 "$file" | tr -d ' \n')
if [ "$magic" != "28b52ffd" ]; then
  echo "не zstd" >&2
  exit 12
fi
size=$(wc -c < "$file" | tr -d ' ')
hash=$(sha256sum "$file" | awk '{print $1}')
mkdir -p "$dir"
if command -v zstd >/dev/null 2>&1; then
  zstd -q -d -c "$file" | tar -xf - -C "$dir" 2>/dev/null
else
  tail -c +10 "$file" | tar -xf - -C "$dir" 2>/dev/null
fi
if [ $? -ne 0 ]; then
  rm -rf "$dir"
  echo "не zstd или битый tar" >&2
  exit 12
fi
unpacked=$(find "$dir" -type f -exec cat {} + | wc -c | tr -d ' ')
echo "download $size $size"
echo "verify"
echo "unpack $unpacked $unpacked"
echo "done $hash $size $unpacked"
"#;

/// Собрать POSIX ustar tar без ведущего `./` и с двумя завершающими нулевыми блоками (512×2),
/// совместимый с `awgm-fetch/src/unpack.rs`.
fn tar_bytes(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (path, data) in entries {
        assert!(!path.starts_with("./") && !path.starts_with('/') && !path.ends_with('/') && path.len() <= 100, "path: {path}");
        let mut h = [0u8; 512];
        h[..path.len()].copy_from_slice(path.as_bytes());
        h[100..108].copy_from_slice(b"0000644\0");
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[148..156].copy_from_slice(b"        ");
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// Упаковать байты в валидный raw-кадр Zstandard (RFC 8878) без внешнего CLI `zstd`:
/// декодируется `ruzstd` в настоящем `awgm-fetch` и системным `zstd`.
fn zstd_raw(data: &[u8]) -> Vec<u8> {
    const BLOCK_MAX: usize = 128 << 10;
    let mut out = Vec::with_capacity(data.len() + 16);
    out.extend_from_slice(&[0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x00]);
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00]);
        return out;
    }
    let chunks = data.chunks(BLOCK_MAX);
    let total = chunks.len();
    for (i, chunk) in chunks.enumerate() {
        let last = u32::from(i + 1 == total);
        let hdr = ((chunk.len() as u32) << 3) | last;
        out.extend_from_slice(&hdr.to_le_bytes()[..3]);
        out.extend_from_slice(chunk);
    }
    out
}

/// Собрать все файлы каталога `src` в отсортированный список `(относительный_путь, байты)`.
fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_files(root, &p, out);
        } else {
            let rel = p.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
            out.push((rel, std::fs::read(&p).unwrap()));
        }
    }
}

/// Собрать настоящий `.tar.zst` (ustar + raw zstd frame) из каталога `src` без внешнего `zstd`.
fn pack_tar_zst(src: &Path) -> (Vec<u8>, String) {
    let mut files = Vec::new();
    collect_files(src, src, &mut files);
    let bytes = zstd_raw(&tar_bytes(&files));
    let sum: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    (bytes, sum)
}

/// Есть ли в `mods/` временные файлы `.upload*`.
fn has_uploads(x: &Ix) -> bool {
    let Ok(rd) = std::fs::read_dir(x.d.join("mods")) else { return false };
    rd.filter_map(Result::ok).any(|e| e.file_name().to_str().is_some_and(|n| n.starts_with(".upload")))
}

/// Стандартный `POST /api/modules/probe-file` с `Content-Type: application/octet-stream`.
fn probe_file_req(body: Body) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/modules/probe-file")
        .header("content-type", "application/octet-stream")
        .body(body)
        .unwrap()
}

/// Выполнить `oneshot`-запрос и разобрать `(статус, JSON | Null)`.
async fn send_json(app: axum::Router, req: Request<Body>) -> (u16, Value) {
    let r = app.oneshot(req).await.unwrap();
    let s = r.status().as_u16();
    let b = r.into_body().collect().await.unwrap().to_bytes();
    (s, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).unwrap() })
}

/// Запустить фоновую потоковую загрузку `probe-file` с первым фрагментом и дождаться события `probe`.
async fn start_stream_upload(x: &mut Ix, first: &'static [u8]) -> (mpsc::Sender<Bytes>, tokio::task::JoinHandle<(u16, Value)>) {
    let (tx, rx) = mpsc::channel::<Bytes>(1);
    tx.send(Bytes::from_static(first)).await.unwrap();
    let app = x.app.clone();
    let task = tokio::spawn(async move { send_json(app, probe_file_req(Body::from_stream(ChannelBody(rx)))).await });
    while *x.tap.recv().await.unwrap() != changed("probe") {}
    (tx, task)
}

/// Загрузить архив через `probe-file`, дождаться завершения и сверить `pending`.
async fn upload_and_expect_pending(x: &mut Ix, archive: Vec<u8>, name: &str, version: &str) {
    assert_eq!(x.app.clone().oneshot(probe_file_req(Body::from(archive))).await.unwrap().status(), StatusCode::ACCEPTED);
    x.finished().await;
    assert!(x.inst.view().operation.is_none());
    assert_eq!(x.pending(), Some((name.into(), version.into())));
}

/// Запустить штатный URL `probe` с фикстурой `third_archive` и дождаться завершения.
async fn probe_url_ok(x: &mut Ix, name: &str, version: &str, ch: char) {
    x.fetch(&third_archive(&x.d, name, version, ch));
    assert_eq!(x.call("POST", "/api/modules/probe", &json!({"url": URL}).to_string()).await, (202, Value::Null));
    x.finished().await;
}

/// Упаковать сторонний модуль `n` версии `v` в настоящий `.tar.zst` с правкой манифеста `f`.
fn build_pkg(d: &Path, n: &str, v: &str, f: impl FnOnce(&mut Manifest, &Path)) -> (Vec<u8>, String) {
    let src = d.join("tree").join(n);
    let _ = std::fs::remove_dir_all(&src);
    tree(d, n, |m| {
        third(m, v);
        f(m, &src);
    });
    pack_tar_zst(&src)
}

/// Поднять реальный HTTP/1.1 сервер с допуском `guard::admit` и сессией администратора.
fn start_http(x: &Ix) -> (SocketAddr, String, Conns, tokio::task::JoinHandle<()>) {
    let stack = guarded(x.app.clone(), x.access.auth.clone(), x.m.clone());
    let at = Acceptor::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = at.local_addr().unwrap();
    let conns = Conns::new(stack, Limits::PANEL);
    let accept = conns.accept(at);
    let token = x.access.auth.sessions.create(Who { login: "admin".into(), method: Method::Router }, None);
    (addr, format!("{COOKIE}={token}"), conns, accept)
}

/// Выполнить настоящий HTTP/1.1 запрос по TCP с `Connection: close`.
async fn http_req(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> (u16, Value) {
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len()).into_bytes();
    for (k, v) in headers {
        raw.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    raw.extend_from_slice(body);
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&raw).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let end = out.windows(4).position(|w| w == b"\r\n\r\n").expect("нет конца заголовков ответа");
    let head = std::str::from_utf8(&out[..end]).unwrap();
    let status: u16 = head.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    let payload = &out[end + 4..];
    (status, if payload.is_empty() { Value::Null } else { serde_json::from_slice(payload).unwrap() })
}

struct ChannelBody(mpsc::Receiver<Bytes>);

impl futures_core::Stream for ChannelBody {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|c| c.map(Ok))
    }
}

/// Поток заданной длины из одного буфера 64 КиБ — проверка лимита без выделения 64 МиБ в RAM.
struct RepeatBody {
    left: u64,
    chunk: Bytes,
}

impl futures_core::Stream for RepeatBody {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let n = self.left.min(self.chunk.len() as u64) as usize;
        self.left -= n as u64;
        Poll::Ready(Some(Ok(self.chunk.slice(..n))))
    }
}

// Полный путь по реальному HTTP/1.1: загрузка валидного `.tar.zst` (`x-*`) → preview (`pending`) →
// confirm с реальным SHA → проверка установленных файлов на диске, повторная загрузка (`same`) и
// отказ автообновления без URL (`relink`).
#[tokio::test]
async fn probe_file_http_e2e_preview_confirm_and_installed_files() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, sum) = build_pkg(&x.d, "x-local", "0.4.1", |m, src| {
        m.capabilities = vec![awgm_proto::manifest::Capability::NdmsWrite];
        std::fs::create_dir_all(src.join("assets")).unwrap();
        std::fs::write(src.join("assets/hello.txt"), "привет из пакета").unwrap();
    });
    let (addr, cookie, conns, accept) = start_http(&x);
    let origin = format!("http://{addr}");
    let auth = [("Origin", origin.as_str()), ("Cookie", cookie.as_str())];

    let upload_hdrs = [("Origin", origin.as_str()), ("Cookie", cookie.as_str()), ("Content-Type", "application/octet-stream")];
    assert_eq!(http_req(addr, "POST", "/api/modules/probe-file", &upload_hdrs, &archive).await, (202, Value::Null));
    x.finished().await;

    // Preview: настоящий SHA, без `source` и `installedSource`, временный `.upload` уже удалён.
    let (s, cat) = http_req(addr, "GET", "/api/modules/catalog", &auth, b"").await;
    assert_eq!(s, 200);
    let p = &cat["pending"];
    assert_eq!((&p["name"], &p["version"], &p["sha256"], &p["same"]), (&json!("x-local"), &json!("0.4.1"), &json!(sum), &json!(false)), "{p}");
    assert_eq!((p.get("source"), p.get("installedSource")), (None, None), "{p}");
    assert_eq!(p["size"], json!(archive.len() as u64));
    assert!(!has_uploads(&x) && x.has("mods/.staging/tree/manifest.json"));
    assert_eq!(http_req(addr, "GET", "/api/modules", &auth, b"").await, (200, json!([])));

    // Чужой SHA — 409; верный SHA — 202 и реальная установка файлов.
    let bad_sha = json!({"sha256": sha('f')}).to_string();
    let (s, v) = http_req(addr, "POST", "/api/modules/confirm", &auth, bad_sha.as_bytes()).await;
    assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");

    let ok_sha = json!({"sha256": sum}).to_string();
    assert_eq!(http_req(addr, "POST", "/api/modules/confirm", &auth, ok_sha.as_bytes()).await, (202, Value::Null));
    x.finished().await;

    assert_eq!(x.link("x-local").as_deref(), Some("0.4.1"));
    assert_eq!(x.ls("mods"), ["x-local"]);
    assert_eq!(x.ls("mods/x-local"), ["0.4.1", "current"]);
    let installed = x.d.join("mods/x-local/0.4.1");
    assert_eq!(std::fs::read_to_string(installed.join("assets/hello.txt")).unwrap(), "привет из пакета");
    assert_eq!(std::fs::read(installed.join("awgm-mod")).unwrap(), std::fs::read("/bin/true").unwrap());
    let mode = |f: &str| installed.join(f).metadata().unwrap().permissions().mode() & 0o7777;
    assert_eq!((mode("awgm-mod"), mode("origin.json")), (0o755, 0o600));
    let origin_json: Value = serde_json::from_slice(&std::fs::read(installed.join("origin.json")).unwrap()).unwrap();
    assert_eq!(origin_json, json!({"sha256": sum}));
    assert!(!x.has("mods/.staging") && !has_uploads(&x));

    let (s, mods) = http_req(addr, "GET", "/api/modules", &auth, b"").await;
    assert_eq!((s, &mods[0]["name"], &mods[0]["source"], &mods[0]["version"]), (200, &json!("x-local"), &json!("thirdParty"), &json!("0.4.1")));

    // Повторная загрузка того же архива распознаётся как `same: true`, confirm → 409.
    assert_eq!(http_req(addr, "POST", "/api/modules/probe-file", &upload_hdrs, &archive).await, (202, Value::Null));
    x.finished().await;
    let (_, cat) = http_req(addr, "GET", "/api/modules/catalog", &auth, b"").await;
    assert_eq!((&cat["pending"]["same"], &cat["pending"]["installed"], cat["pending"].get("installedSource")), (&json!(true), &json!("0.4.1"), None));
    let (s, v) = http_req(addr, "POST", "/api/modules/confirm", &auth, ok_sha.as_bytes()).await;
    assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    assert_eq!(http_req(addr, "DELETE", "/api/modules/pending", &auth, b"").await, (204, Value::Null));

    // Обновление по URL для локально поставленного компонента сообщает `relink: true`.
    let (s, v) = http_req(addr, "POST", "/api/modules/x-local/install", &auth, b"").await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &json!({"relink": true})), "{v}");

    accept.abort();
    conns.drain().await;
    x.fin().await;
}

// Отмена показанного `pending`, сериализация с другими операциями во время потоковой загрузки и
// отмена идущей загрузки через `DELETE /api/modules/pending`.
#[tokio::test]
async fn probe_file_cancel_and_serialization() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, sum) = build_pkg(&x.d, "x-cancel", "1.0.0", |_, _| {});

    // 1. Отмена готового preview убирает `.staging` и не позволяет `confirm`.
    assert_eq!(x.app.clone().oneshot(probe_file_req(Body::from(archive.clone()))).await.unwrap().status(), StatusCode::ACCEPTED);
    x.finished().await;
    assert!(x.pending().is_some() && x.has("mods/.staging/tree/manifest.json"));
    assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
    assert_eq!((x.pending(), x.inst.confirm(&sum, None).await), (None, Err(Refused::NotFound)));
    assert!(!has_uploads(&x));

    // 2. Во время потоковой загрузки слот операции занят: соседние операции получают 409 Busy,
    // а `DELETE /api/modules/pending` отменяет загрузку и стирает `.upload`.
    let (tx, upload) = start_stream_upload(&mut x, b"part1").await;
    assert_eq!(x.inst.view().operation, Some((None, "probe")));
    assert_eq!(x.call("POST", "/api/modules/probe", &json!({"url": URL}).to_string()).await.0, 409);
    assert_eq!(x.app.clone().oneshot(probe_file_req(Body::from("abc"))).await.unwrap().status(), StatusCode::CONFLICT);

    assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
    drop(tx);
    let (status, v) = upload.await.unwrap();
    assert_eq!((status, &v["code"]), (409, &json!("conflict")), "{v}");
    x.finished().await;
    assert_eq!((x.inst.view().operation, x.has("mods/.staging"), has_uploads(&x)), (None, false, false));

    // Сразу после отмены следующая загрузка проходит.
    upload_and_expect_pending(&mut x, archive, "x-cancel", "1.0.0").await;
    x.fin().await;
}

// Обрыв TCP-соединения клиента посреди передачи файла корректно снимает операцию и удаляет `.upload`.
#[tokio::test]
async fn probe_file_client_disconnect_cleans_up() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, _) = build_pkg(&x.d, "x-after", "1.0.0", |_, _| {});
    let (addr, cookie, conns, accept) = start_http(&x);
    let origin = format!("http://{addr}");

    {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let partial = format!(
            "POST /api/modules/probe-file HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nCookie: {cookie}\r\nContent-Type: application/octet-stream\r\nContent-Length: 4096\r\n\r\npartial"
        );
        s.write_all(partial.as_bytes()).await.unwrap();
        while *x.tap.recv().await.unwrap() != changed("probe") {}
        // Обрыв соединения без досылки оставшихся байт.
    }
    x.finished().await;
    assert_eq!((x.inst.view().operation, x.has("mods/.staging"), has_uploads(&x)), (None, false, false));

    // После обрыва новая загрузка работает штатно.
    let hdrs = [("Origin", origin.as_str()), ("Cookie", cookie.as_str()), ("Content-Type", "application/octet-stream")];
    assert_eq!(http_req(addr, "POST", "/api/modules/probe-file", &hdrs, &archive).await, (202, Value::Null));
    x.finished().await;
    assert_eq!(x.pending(), Some(("x-after".into(), "1.0.0".into())));

    accept.abort();
    conns.drain().await;
    x.fin().await;
}

// Ошибки формата, заголовков, имени (не `x-*`) и несовместимости (контракт, kmod).
#[tokio::test]
async fn probe_file_errors_and_incompatibility() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);

    // Неверный/отсутствующий Content-Type и пустое тело с Content-Length: 0 (отказ до `begin_upload`, без событий).
    for (ct, body) in [(None, &b"abc"[..]), (Some("application/json"), &b"{}"[..]), (Some("application/octet-stream"), &b""[..])] {
        let mut b = Request::builder().method("POST").uri("/api/modules/probe-file").header("content-length", body.len().to_string());
        if let Some(ct) = ct {
            b = b.header("content-type", ct);
        }
        let r = x.app.clone().oneshot(b.body(Body::from(body.to_vec())).unwrap()).await.unwrap();
        let s = r.status().as_u16();
        let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{ct:?}: {v}");
    }
    assert!(x.tap.try_recv().is_err(), "отказ до begin_upload не должен публиковать события");
    // Пустой потоковый запрос без Content-Length (отказ в `stream_body` с очисткой `Upload` и `finished`).
    let (tx, rx) = mpsc::channel::<Bytes>(1);
    drop(tx);
    let r = x.app.clone().oneshot(
        Request::builder().method("POST").uri("/api/modules/probe-file").header("content-type", "application/octet-stream").body(Body::from_stream(ChannelBody(rx))).unwrap(),
    ).await.unwrap();
    let s = r.status().as_u16();
    let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{v}");
    x.finished().await;
    assert!(!has_uploads(&x) && x.inst.view().operation.is_none());

    // Битый архив (не `.tar.zst`), не-`x-*` имя, несовместимый контракт, `requires.kmod`.
    let (non_third, _) = build_pkg(&x.d, "aa", "1.0.0", |_, _| {});
    let (bad_contract, _) = build_pkg(&x.d, "x-future", "1.0.0", |m, _| m.contract = Some(awgm_proto::CONTRACT + 1));
    let (needs_kmod, _) = build_pkg(&x.d, "x-kmod", "1.0.0", |m, _| m.requires.kmod = true);

    for (label, bytes, want_code) in [
        ("corrupt", b"not a valid zstd tar".to_vec(), "bad_archive"),
        ("non-x", non_third, "bad_archive"),
        ("contract", bad_contract, "version_mismatch"),
        ("kmod", needs_kmod, "bad_archive"),
    ] {
        let req = Request::builder().method("POST").uri("/api/modules/probe-file").header("content-type", "application/octet-stream").body(Body::from(bytes)).unwrap();
        assert_eq!(x.app.clone().oneshot(req).await.unwrap().status(), StatusCode::ACCEPTED, "{label}");
        x.finished().await;
        assert!(x.inst.view().operation.is_none(), "{label}");
        let c = x.catalog().await;
        assert_eq!((&c["pending"], &c["probeError"]["code"], &c["probeError"]["kind"]), (&Value::Null, &json!(want_code), &json!("probe")), "{label}: {c}");
        assert!(!x.has("mods/.staging") && !has_uploads(&x), "{label}");
    }
    x.fin().await;
}

// Превышение лимита `THIRD_ARCHIVE_MAX` (64 МиБ): по заголовку `Content-Length` и при потоковом чтении.
#[tokio::test]
async fn probe_file_enforces_size_limit() {
    let x = ix(|_| Vec::new()).await;
    let over = THIRD_ARCHIVE_MAX + 1;

    // 1. По заголовку Content-Length: отказ сразу, без создания `.upload`.
    // 2. Потоковое тело без Content-Length > 64 МиБ: читается чанками по 64 КиБ, отказ 413, файл стёрт.
    let by_header = Request::builder()
        .method("POST")
        .uri("/api/modules/probe-file")
        .header("content-type", "application/octet-stream")
        .header("content-length", over.to_string())
        .body(Body::empty())
        .unwrap();
    let by_stream = probe_file_req(Body::from_stream(RepeatBody { left: over, chunk: Bytes::from(vec![0u8; 64 << 10]) }));
    for req in [by_header, by_stream] {
        let (s, v) = send_json(x.app.clone(), req).await;
        assert_eq!((s, &v["code"]), (413, &json!("body_too_large")), "{v}");
        assert!(!has_uploads(&x) && x.inst.view().operation.is_none());
    }
    x.fin().await;
}

// Права доступа `POST /api/modules/probe-file` совпадают с `POST /api/modules/probe`.
#[tokio::test]
async fn probe_file_access_control_matches_probe() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, _) = build_pkg(&x.d, "x-acl", "1.0.0", |_, _| {});
    let (addr, cookie, conns, accept) = start_http(&x);
    let origin = format!("http://{addr}");

    // Без входа → 401 на обе ручки.
    for (path, ct, body) in [("/api/modules/probe", "application/json", br#"{"url":"https://h/a"}"#.as_slice()), ("/api/modules/probe-file", "application/octet-stream", archive.as_slice())] {
        let (s, v) = http_req(addr, "POST", path, &[("Origin", origin.as_str()), ("Content-Type", ct)], body).await;
        assert_eq!((s, &v["code"]), (401, &json!("auth_required")), "{path}: {v}");
    }
    // С cookie, но без Origin или с чужим Origin → 403.
    let (s, v) = http_req(addr, "POST", "/api/modules/probe-file", &[("Cookie", cookie.as_str()), ("Content-Type", "application/octet-stream")], &archive).await;
    assert_eq!((s, &v["code"], &v["details"]["reason"]), (403, &json!("forbidden"), &json!("no_origin")), "{v}");
    let (s, v) = http_req(addr, "POST", "/api/modules/probe-file", &[("Origin", "http://evil.example"), ("Cookie", cookie.as_str()), ("Content-Type", "application/octet-stream")], &archive).await;
    assert_eq!((s, &v["code"], &v["details"]["reason"]), (403, &json!("forbidden"), &json!("cross_site")), "{v}");

    // По ключу API без Origin → 202.
    let key = x.access.issue_key().await.unwrap();
    let bearer = format!("Bearer {key}");
    assert_eq!(
        http_req(addr, "POST", "/api/modules/probe-file", &[("Authorization", bearer.as_str()), ("Content-Type", "application/octet-stream")], &archive).await,
        (202, Value::Null)
    );
    x.finished().await;
    assert_eq!(x.pending(), Some(("x-acl".into(), "1.0.0".into())));

    accept.abort();
    conns.drain().await;
    x.fin().await;
}

// Регрессия штатного URL `probe` и его сосуществование с `probe-file`.
#[tokio::test]
async fn probe_file_keeps_url_probe_working() {
    let mut x = ix(|_| Vec::new()).await;
    let (archive, file_sha) = build_pkg(&x.d, "x-file", "0.2.0", |_, _| {});

    // 1. Штатный URL `probe` сохраняет `source` (без query/fragment) и `origin.json` с `url`.
    probe_url_ok(&mut x, "x-foo", "0.4.1", 'a').await;
    let c = x.catalog().await;
    assert_eq!((&c["pending"]["name"], &c["pending"]["source"], &c["pending"]["sha256"]), (&json!("x-foo"), &json!("https://h/p/a.tar.zst"), &json!(sha('a'))));

    // 2. Локальный `probe-file` замещает ожидающий URL `pending`.
    x.fetch(REAL_FILE_FETCH);
    upload_and_expect_pending(&mut x, archive, "x-file", "0.2.0").await;
    let c = x.catalog().await;
    assert_eq!((&c["pending"]["name"], &c["pending"]["sha256"], c["pending"].get("source")), (&json!("x-file"), &json!(file_sha), None));

    // 3. Обратно: URL `probe` замещает локальный `pending` и штатно устанавливается с `origin.url`.
    probe_url_ok(&mut x, "x-foo", "0.4.1", 'a').await;
    assert_eq!(x.confirm("x-foo", 'a').await, None);
    assert_eq!(x.origin(), json!({"url": URL, "sha256": sha('a')}));
    x.fin().await;
}

// Регрессия замечания 1 (AUDIT-RUST): зависание чтения тела без FIN/RST завершается по idle-таймауту
// (`400 invalid_body`), удаляет временный файл и освобождает слот установщика.
#[tokio::test(start_paused = true)]
async fn probe_file_idle_timeout_releases_slot_and_file() {
    let h = hold();
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, _) = build_pkg(&x.d, "x-timeout", "1.0.0", |_, _| {});

    let (tx, stalled) = start_stream_upload(&mut x, b"a").await;
    // Досылаем два фрагмента через канал ёмкости 1: возврат гарантирует, что `create_upload`
    // завершён и `stream_body` уже читает фреймы в цикле.
    tx.send(Bytes::from_static(b"b")).await.unwrap();
    tx.send(Bytes::from_static(b"c")).await.unwrap();
    tokio::task::yield_now().await;
    assert_eq!(x.inst.view().operation, Some((None, "probe")));

    tokio::time::advance(crate::http::UPLOAD_IDLE_BOUND + Duration::from_secs(1)).await;
    let (status, v) = stalled.await.unwrap();
    drop(tx);
    assert_eq!((status, &v["code"]), (400, &json!("invalid_body")), "{v}");
    x.finished().await;
    assert_eq!((x.inst.view().operation, has_uploads(&x)), (None, false));

    // После таймаута слот свободен и следующая загрузка проходит.
    upload_and_expect_pending(&mut x, archive, "x-timeout", "1.0.0").await;
    drop(h);
    x.fin().await;
}

// Регрессия замечаний 2 и 3 (AUDIT-RUST): уникальные пути `.upload.<id>` на попытку, флаг `live`
// защищает от бесхозного файла при сбросе, а `Upload::finish` явно отклоняет отмену (включая `send(())`).
#[tokio::test]
async fn probe_file_unique_upload_path_and_explicit_cancel_in_finish() {
    use std::sync::atomic::Ordering;

    let x = ix(|_| Vec::new()).await;
    let first = x.inst.begin_upload().unwrap();
    let p1 = first.path().to_path_buf();
    let live1 = first.live();
    assert!(p1.file_name().unwrap().to_str().unwrap().starts_with(".upload."));
    assert!(live1.load(Ordering::Acquire));
    drop(first);
    assert!(!live1.load(Ordering::Acquire));

    let second = x.inst.begin_upload().unwrap();
    let p2 = second.path().to_path_buf();
    assert_ne!(p1, p2, "повторная попытка должна получать уникальный путь");
    // Явная сигнализация через `watch::Sender::send_replace(())` (не только drop) также отклоняется в `finish`.
    {
        let hand = lock(&x.inst.0.hand);
        hand.as_ref().unwrap().probe.as_ref().unwrap().send_replace(());
    }
    assert!(second.is_cancelled());
    assert_eq!(second.finish(), Err(Refused::Conflict("загрузка отменена")));
    assert_eq!((x.inst.view().operation, has_uploads(&x)), (None, false));
    x.fin().await;
}
