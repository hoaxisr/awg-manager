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
        self.put(self.0.join("opt/share/awgm/ui").join(rel), data)
    }

    /// Каталог `ui/` версии модуля, на которую указывает `current`.
    fn ui(&self, name: &str, version: &str) -> PathBuf {
        let home = self.0.join("opt/lib/awgm/modules").join(name);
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
    let live = [("aa", Some("1.0")), ("bb", None), ("x-foo", Some("1.0"))];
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
    let ui = r.0.join("opt/share/awgm/ui");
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
    std::fs::remove_dir_all(r.0.join("opt/lib/awgm/modules/aa/1.0")).unwrap();
    assert_eq!(r.get("/_app/a.js", &[("aa", None)]).await.is(), ok("2"));
}

// B25. Мутации: версия не сверяется; только сторонним → красный.
#[tokio::test]
async fn ui_module_needs_exact_version() {
    let r = Root::new();
    r.module("x-foo", "index.js", "foo");
    for n in ["hello", "bad", "old"] {
        r.module(n, "index.js", n);
    }
    // У `bad` версия не прочитана, `old` ядру не годен.
    let live = [("bad", None), ("hello", Some("1.0")), ("x-foo", Some("1.0"))];
    for (path, want) in [
        ("/_x/x-foo/1.0/index.js", ok("foo")),
        ("/_x/x-foo/1.1/index.js", none()),
        ("/_x/x-foo/current/index.js", none()),
        ("/_x/x-foo/1.0/none.js", none()),
        ("/_x/x-foo/1.0", none()),
        ("/_x/hello/1.0/index.js", ok("hello")),
        ("/_x/hello/1.1/index.js", none()),
        ("/_x/hello/current/index.js", none()),
        ("/_x/bad/1.0/index.js", none()),
        ("/_x/old/1.0/index.js", none()),
        ("/_x/x-bar/1.0/index.js", none()),
    ] {
        assert_eq!(r.get(path, &live).await.is(), want, "{path}");
    }
}

// Обновление: `current` уже на новой версии, реестр ещё с прежней. Мутация: файлы — через `current` → под
// адресом 1.0 код 2.0, красный.
#[tokio::test]
async fn ui_module_address_keeps_its_version() {
    let r = Root::new();
    r.module("x-foo", "index.js", "1");
    r.put(r.ui("x-foo", "2.0").join("index.js"), "2");
    let live = [("x-foo", Some("1.0"))];
    assert_eq!(r.get("/_x/x-foo/1.0/index.js", &live).await.is(), ok("1"));
    assert_eq!(r.get("/_x/x-foo/2.0/index.js", &live).await.is(), none());
    std::fs::remove_dir_all(r.0.join("opt/lib/awgm/modules/x-foo/1.0")).unwrap();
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
    assert!(lines.len() == 1 && lines[0].starts_with("W файлы панели не найдены: ") && lines[0].ends_with("awgm/ui"), "{lines:?}");
    for path in ["/", "/tunnels"] {
        let (p, b) = ui.serve(&Method::GET, path, &HeaderMap::new(), &[]).await.into_parts();
        let v: Value = serde_json::from_slice(&b.collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!((p.status.as_u16(), v), (500, json!({"code": "internal", "message": "файлы панели не найдены"})));
    }
    assert_eq!(log::take_lines(), Vec::<String>::new());
    // Сжатый `index.html` — тоже оболочка.
    let r = Root::new();
    let index = r.0.join("opt/share/awgm/ui/index.html");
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
    awgm_devkit::fifo(&p);
    let got = tokio::time::timeout(Duration::from_secs(60), r.get("/_app/a.js", &[])).await;
    // Повисший `open` отпустить: иначе и провал ждал бы его вечно.
    let _ = File::options().write(true).custom_flags(libc::O_NONBLOCK).open(&p);
    assert_eq!(got.expect("открытие ждёт писателя").is(), none());
}
