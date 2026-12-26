//! Раздача файлов панели и страниц модулей (`docs/rust/behavior/panel.md`, B1–B9, B25). Файл ищется на
//! диске на каждый запрос: ни списка файлов, ни содержимого ядро в памяти не держит. Отдаётся без входа,
//! поэтому наружу из `ui/` не выводит ни путь, ни ссылка. Всё, кроме `index.html` оболочки, — с CSP
//! `sandbox`: файл, открытый как документ, скрипты не исполняет.

use std::fs::{File, Metadata};
use std::future::Future;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use awgm_proto::error::Code;
use awgm_proto::name::ModuleName;
use axum::body::{Body, Bytes, HttpBody};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use hyper::body::{Frame, SizeHint};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::http::ApiError;
use crate::log;
use crate::module::disk::{MODULES_DIR, UI_DIR};

/// Кусок тела. Медленному клиенту hyper копит до 16 кусков.
const CHUNK: u64 = 16 << 10;

const NO_SHELL: &str = "файлы панели не найдены";

#[derive(Clone)]
#[cfg_attr(test, derive(Default))]
pub struct Ui {
    shell: PathBuf,
    modules: PathBuf,
}

/// Что нашлось по пути.
enum Hit {
    File(Found),
    /// `index.html` оболочки: сам по себе или на адрес страницы.
    Index(Found),
    Nothing,
    NoShell,
}

struct Found {
    file: File,
    meta: Metadata,
    gz: bool,
}

impl Ui {
    /// Нет `index.html` — строка `W`: пакет повреждён, но API работает (B8). Блокирующее.
    pub fn new(sys_root: &Path) -> Ui {
        let ui = Ui { shell: crate::under(sys_root, UI_DIR), modules: crate::under(sys_root, MODULES_DIR) };
        if !matches!(ui.find(&[], &[]), Ok(Hit::Index(_))) {
            log::warn(format_args!("{NO_SHELL}: {}", ui.shell.display()));
        }
        ui
    }

    /// Ответ на запрос вне `/api/*`. `live` — модули не `outdated`, по алфавиту; версия — только у
    /// сторонних: их файлы идут по `/_x/<имя>/<версия>/`, а не по `/_app/` (B2, B25).
    pub async fn serve(&self, method: &Method, path: &str, headers: &HeaderMap, live: &[(ModuleName, Option<String>)]) -> Response {
        let mut r = self.answer(method, path, headers, live).await;
        let h = r.headers_mut();
        h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        // Чего ответ не выбрал сам — строгое: новый вид ответа не окажется без защиты.
        h.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
        h.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static("sandbox"));
        r
    }

    async fn answer(&self, method: &Method, path: &str, headers: &HeaderMap, live: &[(ModuleName, Option<String>)]) -> Response {
        if method != Method::GET && method != Method::HEAD {
            let e = ApiError::new(Code::MethodNotAllowed, "метод не поддерживается");
            return ([(header::ALLOW, "GET, HEAD")], e).into_response();
        }
        let (ui, owned, live) = (self.clone(), path.to_owned(), live.to_vec());
        let find = move || resolve(&owned).map_or(Ok(Hit::Nothing), |segs| ui.find(&segs, &live));
        let (f, index) = match spawn_blocking(find).await.unwrap_or_else(|e| Err(e.into())) {
            Ok(Hit::File(f)) => (f, false),
            Ok(Hit::Index(f)) => (f, true),
            Ok(Hit::Nothing) => return ApiError::new(Code::NotFound, "нет такого файла").into_response(),
            Ok(Hit::NoShell) => return ApiError::new(Code::Internal, NO_SHELL).into_response(),
            Err(e) => return ApiError::new(Code::Internal, format!("файл панели не читается: {e}")).into_response(),
        };
        if f.gz && !accepts_gzip(headers) {
            return (StatusCode::NOT_ACCEPTABLE, [(header::VARY, "Accept-Encoding")], "нужен клиент с Accept-Encoding: gzip\n").into_response();
        }

        let mut out = HeaderMap::new();
        if f.gz {
            out.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            out.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        if index {
            out.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
            out.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("frame-ancestors 'none'"));
        } else if path.starts_with("/_app/immutable/") {
            out.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
        } else if path != "/_app/version.json" && !path.starts_with("/_x/") {
            out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            let tag = etag(&f);
            let same = matches(headers, &tag);
            out.insert(header::ETAG, HeaderValue::try_from(tag).expect("в метке только ASCII"));
            if same {
                return (StatusCode::NOT_MODIFIED, out).into_response();
            }
        }
        out.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind(if index { "index.html" } else { path })));
        out.insert(header::CONTENT_LENGTH, f.meta.len().into());
        let body = if method == Method::HEAD { Body::empty() } else { Body::new(Chunks { file: Arc::new(f.file), left: f.meta.len(), read: None }) };
        (out, body).into_response()
    }

    /// Порядок B2. Блокирующее.
    fn find(&self, segs: &[&str], live: &[(ModuleName, Option<String>)]) -> io::Result<Hit> {
        let shell = |segs: &[&str]| open(|| self.shell.canonicalize(), segs);
        // `current` переключает установщик: ссылка раскрывается один раз, и весь поиск идёт в одной
        // версии. Сам `ui` ссылкой быть не может — `open` её не примет.
        let module = |n: &ModuleName, at: &str, segs: &[&str]| open(|| Ok(self.modules.join(n.as_str()).join(at).canonicalize()?.join("ui")), segs);
        let found = match segs {
            ["_app", ..] => {
                let mut found = shell(segs)?;
                for (n, _) in live.iter().filter(|(_, v)| v.is_none()) {
                    if found.is_some() {
                        break;
                    }
                    found = module(n, "current", segs)?;
                }
                found
            }
            ["_x", name, version, rest @ ..] => match live.iter().find(|(n, v)| n.as_str() == *name && v.as_deref() == Some(*version)) {
                // Не `current`: при обновлении ссылка уходит на новую версию раньше реестра.
                Some((n, _)) => module(n, version, rest)?,
                None => None,
            },
            ["_x", ..] => None,
            _ => {
                if *segs != ["index.html"] && let Some(f) = shell(segs)? {
                    return Ok(Hit::File(f));
                }
                return Ok(shell(&["index.html"])?.map_or(Hit::NoShell, Hit::Index));
            }
        };
        Ok(found.map_or(Hit::Nothing, Hit::File))
    }
}

/// Есть ли у версии стороннего вход `ui/index.js` (или `.gz`) — тем же поиском, что и раздача. Блокирующее.
pub(crate) fn has_entry(version: &Path) -> io::Result<bool> {
    Ok(open(|| Ok(version.canonicalize()?.join("ui")), &["index.js"])?.is_some())
}

/// Сегменты пути (B4). Путь — сырой: `%2e%2e` — имя, а не «выше», файлов с `%` в сборке нет. С чертой на конце —
/// адрес страницы, не файла: сегментов нет, это `index.html`; под `/_app` и `/_x` страниц нет.
fn resolve(path: &str) -> Option<Vec<&str>> {
    let mut segs: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    let page = segs.ends_with(&[""]) && !matches!(segs[0], "_app" | "_x");
    if page {
        segs.pop();
    }
    let good = segs.iter().all(|s| !matches!(*s, "" | "." | "..") && !s.contains(['\0', '\\']));
    good.then(|| if page { Vec::new() } else { segs })
}

/// Файл под корнем: `<путь>.gz`, затем `<путь>` (B6). Нет его, это не файл или он вне корня — `None`; прочий
/// отказ — ошибка: нехватка дескрипторов не должна сойти за «нет файла». `O_NONBLOCK` — чтобы не ждать
/// писателя у FIFO. Блокирующее.
fn open(root: impl FnOnce() -> io::Result<PathBuf>, segs: &[&str]) -> io::Result<Option<Found>> {
    let Some((name, dirs)) = segs.split_last() else { return Ok(None) };
    let dir = root().and_then(|r| Ok((r.join(dirs.iter().collect::<PathBuf>()).canonicalize()?, r)));
    let Some((dir, root)) = present(dir)? else { return Ok(None) };
    if !dir.starts_with(&root) {
        return Ok(None);
    }
    for gz in [true, false] {
        let p = dir.join(format!("{name}{}", if gz { ".gz" } else { "" }));
        if let Some(file) = present(File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p))? {
            let meta = file.metadata()?;
            if meta.is_file() {
                return Ok(Some(Found { file, meta, gz }));
            }
        }
    }
    Ok(None)
}

/// Отказы, которые значат «такого файла нет»; `ELOOP` — ссылка под `O_NOFOLLOW`.
fn present<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP | libc::ENAMETOOLONG)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `Content-Type` по расширению (B7).
fn kind(name: &str) -> &'static str {
    match name.rsplit_once('.').map_or("", |(_, ext)| ext) {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Метка файла: размер и время изменения. Сжатый и исходный — разные представления, метки у них разные.
fn etag(f: &Found) -> String {
    format!("\"{:x}-{:x}.{:x}{}\"", f.meta.len(), f.meta.mtime(), f.meta.mtime_nsec(), if f.gz { "-gz" } else { "" })
}

/// Элементы списков через запятую во всех строках заголовка.
fn items(h: &HeaderMap, name: header::HeaderName) -> impl Iterator<Item = &str> {
    h.get_all(name).into_iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).map(str::trim)
}

/// `If-None-Match` (RFC 9110 §13.1.2): сравнение слабое — прокси по дороге вправе ослабить метку.
fn matches(h: &HeaderMap, tag: &str) -> bool {
    items(h, header::IF_NONE_MATCH).any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == tag)
}

/// `gzip;q=0` — отказ от gzip.
fn accepts_gzip(h: &HeaderMap) -> bool {
    items(h, header::ACCEPT_ENCODING).any(|t| {
        let (coding, q) = t.split_once(';').unwrap_or((t, ""));
        let zero = q.trim().strip_prefix("q=").and_then(|q| q.parse::<f32>().ok()) == Some(0.0);
        coding.trim().eq_ignore_ascii_case("gzip") && !zero
    })
}

/// Тело — файл кусками по `CHUNK`, каждый читается, когда его просят: медленный клиент не держит ни
/// потока, ни файла в памяти. Файл стал короче обещанного — обрыв, а не конец тела.
struct Chunks {
    file: Arc<File>,
    left: u64,
    read: Option<JoinHandle<io::Result<Bytes>>>,
}

impl HttpBody for Chunks {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        let me = &mut *self;
        if me.left == 0 {
            return Poll::Ready(None);
        }
        let n = me.left.min(CHUNK);
        let read = me.read.get_or_insert_with(|| {
            let file = me.file.clone();
            spawn_blocking(move || {
                let mut b = vec![0; n as usize];
                (&*file).read_exact(&mut b)?;
                Ok(b.into())
            })
        });
        let r = ready!(Pin::new(read).poll(cx)).unwrap_or_else(|e| Err(e.into()));
        me.read = None;
        me.left -= n;
        Poll::Ready(Some(r.map(Frame::data)))
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::FileTimes;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::time::{Duration, UNIX_EPOCH};

    use http_body_util::BodyExt;
    use serde_json::{Value, json};

    use super::*;
    use crate::testutil::TmpDir;

    const IMMUTABLE: &str = "public, max-age=31536000, immutable";

    /// Корень роутера с оболочкой: `index.html` и по желанию — остальное.
    struct Root(TmpDir);

    impl Root {
        fn new() -> Root {
            let r = Root(TmpDir::new("ui"));
            r.shell("index.html", "INDEX");
            r
        }

        fn put(&self, p: PathBuf, data: impl AsRef<[u8]>) -> PathBuf {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, data).unwrap();
            p
        }

        fn shell(&self, rel: &str, data: impl AsRef<[u8]>) -> PathBuf {
            self.put(self.0.join("opt/share/awg-manager/ui").join(rel), data)
        }

        /// Каталог `ui/` версии модуля, на которую указывает `current`.
        fn ui(&self, name: &str, version: &str) -> PathBuf {
            let home = self.0.join("opt/lib/awg-manager/modules").join(name);
            std::fs::create_dir_all(home.join(version).join("ui")).unwrap();
            let _ = std::fs::remove_file(home.join("current"));
            symlink(version, home.join("current")).unwrap();
            home.join(version).join("ui")
        }

        fn module(&self, name: &str, rel: &str, data: &str) -> PathBuf {
            self.put(self.ui(name, "1.0").join(rel), data)
        }

        async fn ask(&self, method: Method, path: &str, h: &[(header::HeaderName, &str)], live: &[(&str, Option<&str>)]) -> Got {
            let h: HeaderMap = h.iter().map(|(n, v)| (n.clone(), HeaderValue::from_str(v).unwrap())).collect();
            let live: Vec<_> = live.iter().map(|(n, v)| (n.parse().unwrap(), v.map(str::to_owned))).collect();
            let (p, b) = Ui::new(&self.0).serve(&method, path, &h, &live).await.into_parts();
            Got { status: p.status.as_u16(), headers: p.headers, body: b.collect().await.unwrap().to_bytes() }
        }

        async fn get(&self, path: &str, live: &[(&str, Option<&str>)]) -> Got {
            self.ask(Method::GET, path, &[], live).await
        }
    }

    struct Got {
        status: u16,
        headers: HeaderMap,
        body: Bytes,
    }

    impl Got {
        /// Статус и тело: у ошибки — код контракта.
        fn is(&self) -> (u16, String) {
            let text = String::from_utf8_lossy(&self.body).into_owned();
            (self.status, serde_json::from_str::<Value>(&text).ok().and_then(|v| Some(v["code"].as_str()?.to_owned())).unwrap_or(text))
        }

        fn h(&self, n: header::HeaderName) -> &str {
            self.headers.get(n).map_or("", |v| v.to_str().unwrap())
        }
    }

    fn ok(body: &str) -> (u16, String) {
        (200, body.to_owned())
    }

    fn none() -> (u16, String) {
        (404, "not_found".to_owned())
    }

    // B2, B4. Мутации: `/tunnels/` — 404; `/favicon.svg/` — файл; черта снята и под `/_app`; модуль раньше
    // оболочки; `live` с конца; модули — все с диска, а не из `live`; нет под `/_app/` → `index.html`; сторонний — и
    // под `/_app/` → красный.
    // Мутации: каталог — тоже файл; файл посреди пути (`ENOTDIR`) — отказ → красный.
    #[tokio::test]
    async fn ui_order_of_lookup() {
        let r = Root::new();
        r.shell("_app/a.js", "shell");
        r.shell("favicon.svg", "icon");
        r.shell("_app/immutable/z.js", "z");
        for (m, body) in [("aa", "aa"), ("bb", "bb"), ("old", "old"), ("x-foo", "foo")] {
            r.module(m, "_app/a.js", body);
            r.module(m, &format!("_app/{m}.js"), body);
        }
        r.module("aa", "_app/both.js", "aa");
        r.module("bb", "_app/both.js", "bb");
        let live = [("aa", None), ("bb", None), ("x-foo", Some("1.0"))];
        for (path, want) in [
            ("/_app/a.js", ok("shell")),
            ("/_app/both.js", ok("aa")),
            ("/_app/bb.js", ok("bb")),
            ("/_app/old.js", none()),
            ("/_app/x-foo.js", none()),
            ("/_app/none.js", none()),
            ("/_app", none()),
            ("/_x", none()),
            ("/favicon.svg", ok("icon")),
            ("/", ok("INDEX")),
            ("/index.html", ok("INDEX")),
            ("/tunnels/awg1", ok("INDEX")),
            ("/tunnels/", ok("INDEX")),
            ("/favicon.svg/", ok("INDEX")),
            ("/_app/a.js/", none()),
            ("/_x/x-foo/1.0/_app/a.js/", none()),
            ("/favicon.svg/x", ok("INDEX")),
            // Каталог — не файл.
            ("/_app/immutable", none()),
        ] {
            assert_eq!(r.get(path, &live).await.is(), want, "{path}");
        }
    }

    // B2. Мутация: проверка метода снята → 200, красный.
    #[tokio::test]
    async fn ui_only_get_and_head() {
        let r = Root::new();
        let got = r.ask(Method::POST, "/", &[], &[]).await;
        assert_eq!((got.is(), got.h(header::ALLOW)), ((405, "method_not_allowed".to_owned()), "GET, HEAD"));
        let got = r.ask(Method::HEAD, "/", &[], &[]).await;
        assert_eq!((got.is(), got.h(header::CONTENT_LENGTH)), (ok(""), "5"));
    }

    // B4. Мутации: `resolve` пускает `..`, пустой сегмент, `.`, NUL или `\`; без `starts_with` — `dir`
    // и `ui`-ссылка; без `O_NOFOLLOW` — `link.js` → красный.
    #[tokio::test]
    async fn ui_refuses_escape() {
        for p in ["/_app/../x", "/_app//x", "/a/./b", "/a\0b", "/a\\b", "//", "/a//", "/../", "/_app/", "/_x/", "/_app/a/", "x"] {
            assert_eq!(resolve(p), None, "{p:?}");
        }
        for p in ["/", "/tunnels/", "/tunnels/awg1/"] {
            assert_eq!(resolve(p), Some(vec![]), "{p}");
        }
        assert_eq!(resolve("/_app/%2e%2e/x"), Some(vec!["_app", "%2e%2e", "x"]));

        let r = Root::new();
        let secret = r.put(r.0.join("out/secret.js"), "SECRET");
        r.shell("_app/in/a.js", "a");
        let ui = r.0.join("opt/share/awg-manager/ui");
        let mod_ui = r.ui("aa", "1.0");
        std::fs::create_dir(mod_ui.join("_app")).unwrap();
        for app in [ui.join("_app"), mod_ui.join("_app")] {
            symlink(&secret, app.join("link.js")).unwrap();
            symlink(&secret, app.join("link2.js.gz")).unwrap();
            symlink(secret.parent().unwrap(), app.join("dir")).unwrap();
        }
        symlink(ui.join("_app/in"), ui.join("_app/inside")).unwrap();
        // `ui` стороннего — сама ссылка наружу.
        let x = r.ui("x-foo", "1.0");
        std::fs::remove_dir(&x).unwrap();
        symlink(secret.parent().unwrap(), &x).unwrap();
        r.shell("../out.js", "SECRET");
        let live = [("aa", None), ("x-foo", Some("1.0"))];
        for p in [
            "/_app/link.js", "/_app/link2.js", "/_app/dir/secret.js", "/_x/x-foo/1.0/secret.js", "/_app/../index.html",
            "/_app/../../out.js", "/_app/%2e%2e/index.html", "/../out.js", "/_x/x-foo/1.0/../manifest.json",
        ] {
            assert_eq!(r.get(p, &live).await.is(), none(), "{p}");
        }
        // Ссылка на каталог внутри корня — можно.
        assert_eq!(r.get("/_app/inside/a.js", &live).await.is(), ok("a"));
    }

    // `current` переключили и прежнюю версию стёрли — отдаётся новая. Мутация: корень модуля без `canonicalize`
    // `current` (путь с ссылкой не начало раскрытого) → красный.
    #[tokio::test]
    async fn ui_follows_current() {
        let r = Root::new();
        r.module("aa", "_app/a.js", "1");
        assert_eq!(r.get("/_app/a.js", &[("aa", None)]).await.is(), ok("1"));
        r.put(r.ui("aa", "2.0").join("_app/a.js"), "2");
        std::fs::remove_dir_all(r.0.join("opt/lib/awg-manager/modules/aa/1.0")).unwrap();
        assert_eq!(r.get("/_app/a.js", &[("aa", None)]).await.is(), ok("2"));
    }

    // B25. Мутация: версия не сверяется → красный.
    #[tokio::test]
    async fn ui_third_party_needs_exact_version() {
        let r = Root::new();
        r.module("x-foo", "index.js", "foo");
        r.module("hello", "index.js", "hello");
        let live = [("hello", None), ("x-foo", Some("1.0"))];
        for (path, want) in [
            ("/_x/x-foo/1.0/index.js", ok("foo")),
            ("/_x/x-foo/1.1/index.js", none()),
            ("/_x/x-foo/current/index.js", none()),
            ("/_x/x-foo/1.0/none.js", none()),
            ("/_x/x-foo/1.0", none()),
            ("/_x/hello/1.0/index.js", none()),
            ("/_x/x-bar/1.0/index.js", none()),
        ] {
            assert_eq!(r.get(path, &live).await.is(), want, "{path}");
        }
    }

    // Обновление: `current` уже на новой версии, реестр ещё с прежней. Мутация: файлы — через `current` → под
    // адресом 1.0 код 2.0, красный.
    #[tokio::test]
    async fn ui_third_party_address_keeps_its_version() {
        let r = Root::new();
        r.module("x-foo", "index.js", "1");
        r.put(r.ui("x-foo", "2.0").join("index.js"), "2");
        let live = [("x-foo", Some("1.0"))];
        assert_eq!(r.get("/_x/x-foo/1.0/index.js", &live).await.is(), ok("1"));
        assert_eq!(r.get("/_x/x-foo/2.0/index.js", &live).await.is(), none());
        std::fs::remove_dir_all(r.0.join("opt/lib/awg-manager/modules/x-foo/1.0")).unwrap();
        assert_eq!(r.get("/_x/x-foo/1.0/index.js", &live).await.is(), none());
    }

    // B5, B25, В4 (б). Мутации: `no-cache` и у стороннего; год — по адресу запроса, и для 404 и 406;
    // `version.json` или `index.html` с `no-cache` → красный.
    #[tokio::test]
    async fn ui_cache_by_found_file() {
        let r = Root::new();
        r.shell("_app/version.json", "{}");
        r.shell("_app/immutable/a.js", "a");
        r.shell("_app/immutable/z.js.gz", "z");
        r.shell("fonts/f.woff2", "f");
        r.module("aa", "_app/immutable/m.js", "m");
        r.module("x-foo", "_app/immutable/x.js", "x");
        for (path, status, cache) in [
            ("/_app/immutable/a.js", 200, IMMUTABLE),
            ("/_app/immutable/m.js", 200, IMMUTABLE),
            ("/_app/immutable/none.js", 404, "no-store"),
            ("/_app/immutable/z.js", 406, "no-store"),
            ("/_app/version.json", 200, "no-store"),
            ("/", 200, "no-store"),
            ("/index.html", 200, "no-store"),
            ("/tunnels", 200, "no-store"),
            ("/fonts/f.woff2", 200, "no-cache"),
            ("/_x/x-foo/1.0/_app/immutable/x.js", 200, "no-store"),
        ] {
            let got = r.get(path, &[("aa", None), ("x-foo", Some("1.0"))]).await;
            assert_eq!((got.status, got.h(header::CACHE_CONTROL)), (status, cache), "{path}");
            assert_eq!(got.headers.contains_key(header::ETAG), cache == "no-cache", "{path}");
        }
    }

    // В4 (б). Мутации: `If-None-Match` не читается → 200; метка без времени, без размера или без признака
    // `.gz` → совпала у другого файла; `W/` не снимается; 304 с телом → красный.
    #[tokio::test]
    async fn ui_etag_and_304() {
        let r = Root::new();
        // Время файла задано: часы роутера до синхронизации стоят в 1970.
        let put = |rel: &str, data: &str, secs: u64| {
            let p = r.shell(rel, data);
            let t = FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(secs));
            File::options().write(true).open(p).unwrap().set_times(t).unwrap();
        };
        let ask = async |tag: &str| r.ask(Method::GET, "/f.svg", &[(header::ACCEPT_ENCODING, "gzip"), (header::IF_NONE_MATCH, tag)], &[]).await;
        put("f.svg", "one", 5);
        let got = ask("\"x\"").await;
        assert_eq!(got.is(), ok("one"));
        let tag = got.h(header::ETAG).to_owned();
        assert!(tag.len() > 2 && tag.starts_with('"') && tag.ends_with('"'), "{tag}");
        for sent in [tag.clone(), format!("W/{tag}"), format!("\"x\", {tag}"), "*".into()] {
            let got = ask(&sent).await;
            assert_eq!((got.is(), got.h(header::ETAG), got.h(header::CACHE_CONTROL)), ((304, String::new()), &*tag, "no-cache"), "{sent}");
            assert!(!got.headers.contains_key(header::CONTENT_LENGTH));
        }
        put("f.svg", "two", 6);
        assert_eq!(ask(&tag).await.is(), ok("two"));
        put("f.svg", "three", 5);
        assert_eq!(ask(&tag).await.is(), ok("three"));
        put("f.svg.gz", "one", 5);
        let got = ask(&tag).await;
        assert_eq!((got.is(), got.h(header::CONTENT_ENCODING)), (ok("one"), "gzip"));
        let got = ask(got.h(header::ETAG)).await;
        assert_eq!((got.status, got.h(header::VARY)), (304, "Accept-Encoding"));
    }

    // B6. Мутации: `.gz` без `Content-Encoding`; `Vary` забыт или на всех; без проверки клиента → 200; `q=0`
    // принят → красный.
    #[tokio::test]
    async fn ui_gzip_as_is_and_406() {
        let r = Root::new();
        // Не gzip: распаковка не вернула бы эти байты.
        let raw = [0x1f, 0x8b, 0, 255, 7];
        r.shell("a.js.gz", raw);
        r.shell("b.png", "png");
        let head = |g: &Got| [header::CONTENT_ENCODING, header::VARY, header::CONTENT_TYPE].map(|n| g.h(n).to_owned());
        for ae in ["gzip", "br;q=1.0, GZIP ;q=0.5"] {
            let got = r.ask(Method::GET, "/a.js", &[(header::ACCEPT_ENCODING, ae)], &[]).await;
            assert_eq!((got.status, &got.body[..], got.h(header::CONTENT_LENGTH)), (200, &raw[..], "5"), "{ae}");
            assert_eq!(head(&got), ["gzip", "Accept-Encoding", "text/javascript; charset=utf-8"]);
            let got = r.ask(Method::GET, "/b.png", &[(header::ACCEPT_ENCODING, ae)], &[]).await;
            assert_eq!((got.is(), head(&got)), (ok("png"), ["", "", "image/png"].map(str::to_owned)));
        }
        for ae in ["", "br", "gzip;q=0", "gzip; q=0.0"] {
            let got = r.ask(Method::GET, "/a.js", &[(header::ACCEPT_ENCODING, ae)], &[]).await;
            assert_eq!((got.status, head(&got)), (406, ["", "Accept-Encoding", "text/plain; charset=utf-8"].map(str::to_owned)), "{ae}");
        }
        assert_eq!(r.get("/a.js", &[]).await.status, 406);
        assert_eq!(r.get("/b.png", &[]).await.is(), ok("png"));
    }

    // Мутации: файл читается целиком; куски не по порядку или без хвоста → красный.
    #[tokio::test]
    async fn ui_streams_in_chunks() {
        let r = Root::new();
        let data: Vec<u8> = (0..(1 << 20) + 7u32).map(|i| (i / 251) as u8).collect();
        r.shell("big.png", &data);
        let resp = Ui::new(&r.0).serve(&Method::GET, "/big.png", &HeaderMap::new(), &[]).await;
        assert_eq!(resp.headers()[header::CONTENT_LENGTH], data.len().to_string());
        let (mut body, mut got) = (resp.into_body(), Vec::new());
        while let Some(f) = body.frame().await {
            let b = f.unwrap().into_data().unwrap();
            assert!(b.len() <= 16 << 10, "{}", b.len());
            got.extend_from_slice(&b);
        }
        assert!(got == data);
    }

    // Файл укоротили после заголовков. Мутация: `read` вместо `read_exact` → нули или конец тела, красный.
    #[tokio::test]
    async fn ui_shrunk_file_breaks_body() {
        let r = Root::new();
        let p = r.shell("big.png", vec![1; 40 << 10]);
        let mut body = Ui::new(&r.0).serve(&Method::GET, "/big.png", &HeaderMap::new(), &[]).await.into_body();
        assert_eq!(body.frame().await.unwrap().unwrap().into_data().unwrap().len(), 16 << 10);
        File::options().write(true).open(p).unwrap().set_len(20 << 10).unwrap();
        assert!(body.frame().await.unwrap().is_err());
    }

    // B7. Мутации: `sandbox` и на `index.html`; `DENY` на всех; без `sandbox` на файле модуля; без `nosniff` →
    // красный.
    #[tokio::test]
    async fn ui_headers_by_kind() {
        let kinds = [
            ("a.html", "text/html; charset=utf-8"),
            ("a.js", "text/javascript; charset=utf-8"),
            ("a.css", "text/css; charset=utf-8"),
            ("a.json", "application/json"),
            ("a.svg", "image/svg+xml"),
            ("a.png", "image/png"),
            ("a.ico", "image/x-icon"),
            ("a.woff2", "font/woff2"),
            ("a.webmanifest", "application/manifest+json"),
            ("a.txt", "text/plain; charset=utf-8"),
            ("openapi.yaml", "application/octet-stream"),
            ("html", "application/octet-stream"),
        ];
        let r = Root::new();
        let head = |g: &Got| [header::CONTENT_TYPE, header::CONTENT_SECURITY_POLICY, header::X_FRAME_OPTIONS, header::X_CONTENT_TYPE_OPTIONS].map(|n| g.h(n).to_owned());
        for (name, want) in kinds {
            r.shell(name, "x");
            r.module("x-foo", name, "x");
            for path in [format!("/{name}"), format!("/_x/x-foo/1.0/{name}")] {
                assert_eq!(head(&r.get(&path, &[("x-foo", Some("1.0"))]).await), [want, "sandbox", "", "nosniff"], "{path}");
            }
        }
        r.module("x-foo", "index.html", "x");
        assert_eq!(head(&r.get("/_x/x-foo/1.0/index.html", &[("x-foo", Some("1.0"))]).await)[1..], ["sandbox", "", "nosniff"]);
        for path in ["/", "/index.html", "/tunnels/a.b"] {
            assert_eq!(head(&r.get(path, &[]).await), ["text/html; charset=utf-8", "frame-ancestors 'none'", "DENY", "nosniff"], "{path}");
        }
        assert_eq!(head(&r.get("/_app/none", &[]).await)[1..], ["sandbox", "", "nosniff"]);
    }

    // B8. Мутации: 404; строки `W` нет или она на каждый запрос → красный.
    #[tokio::test]
    async fn ui_missing_shell_is_500_json() {
        let t = TmpDir::new("ui");
        log::take_lines();
        let ui = Ui::new(&t);
        let lines = log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("W файлы панели не найдены: ") && lines[0].ends_with("awg-manager/ui"), "{lines:?}");
        for path in ["/", "/tunnels"] {
            let (p, b) = ui.serve(&Method::GET, path, &HeaderMap::new(), &[]).await.into_parts();
            let v: Value = serde_json::from_slice(&b.collect().await.unwrap().to_bytes()).unwrap();
            assert_eq!((p.status.as_u16(), v), (500, json!({"code": "internal", "message": "файлы панели не найдены"})));
        }
        assert_eq!(log::take_lines(), Vec::<String>::new());
        // Сжатый `index.html` — тоже оболочка.
        let r = Root::new();
        let index = r.0.join("opt/share/awg-manager/ui/index.html");
        std::fs::rename(&index, index.with_extension("html.gz")).unwrap();
        log::take_lines();
        assert_eq!(r.ask(Method::GET, "/", &[(header::ACCEPT_ENCODING, "gzip")], &[]).await.is(), ok("INDEX"));
        assert_eq!(log::take_lines(), Vec::<String>::new());
    }

    // Файл есть, а открыть его нельзя (`ENXIO` у сокета): причина — в ответе, журнал запросами без входа не
    // наполнить. Мутации: любой отказ — «нет файла» → 404; без текста системы; строка в журнал → красный.
    #[tokio::test]
    async fn ui_open_failure_is_not_404() {
        let r = Root::new();
        let _s = UnixListener::bind(r.shell("_app/x", "").with_file_name("a.js")).unwrap();
        let ui = Ui::new(&r.0);
        log::take_lines();
        let (p, b) = ui.serve(&Method::GET, "/_app/a.js", &HeaderMap::new(), &[]).await.into_parts();
        let v: Value = serde_json::from_slice(&b.collect().await.unwrap().to_bytes()).unwrap();
        let why = io::Error::from_raw_os_error(libc::ENXIO);
        assert_eq!((p.status.as_u16(), v), (500, json!({"code": "internal", "message": format!("файл панели не читается: {why}")})));
        assert_eq!(log::take_lines(), Vec::<String>::new());
        // Имя длиннее, чем бывает у файла, — адрес страницы.
        assert_eq!(r.get(&format!("/{}", "a".repeat(300)), &[]).await.is(), ok("INDEX"));
    }

    // Мутация: без `O_NONBLOCK` → `open` ждёт писателя, красный.
    #[tokio::test]
    async fn ui_fifo_is_not_waited() {
        let r = Root::new();
        let p = r.shell("_app/x", "").with_file_name("a.js");
        crate::module::mkfifo(&p);
        let got = tokio::time::timeout(Duration::from_secs(60), r.get("/_app/a.js", &[])).await;
        // Повисший `open` отпустить: иначе и провал ждал бы его вечно.
        let _ = File::options().write(true).custom_flags(libc::O_NONBLOCK).open(&p);
        assert_eq!(got.expect("открытие ждёт писателя").is(), none());
    }
}
