//! Тесты запуска и остановки ядра и стражи исходников.

use super::*;
use awgm_devkit::{FakeNdms, KN1810, Reply, TmpDir};
use serde_json::json;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Метки `dead_code` (`expect`/`allow`) в коде: файл и строка за меткой.
fn dead_code_markers(files: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (rel, code) in files {
        let lines: Vec<&str> = code.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            if l.contains("expect(dead_code") || l.contains("allow(dead_code") {
                out.push((rel.clone(), lines.get(i + 1).map_or(String::new(), |n| n.trim().to_owned())));
            }
        }
    }
    out
}

// Всё P3, надзор модулей и установщик подключены к `serve`: метки — у `Saver::status`
// (потребитель — статус сохранения в UI, P4), у `grant::Ports` и части `module::ports` (ручки портов).
// Мутация: вернуть метку на `coresock::bind` → красный.
#[test]
fn p3_no_dead_code_markers_left() {
    let planted = [("x.rs".to_owned(), "#[allow(dead_code)]\nfn f() {}\n#![cfg_attr(not(test), expect(dead_code))]\n".to_owned())];
    assert_eq!(dead_code_markers(&planted), [("x.rs".to_owned(), "fn f() {}".to_owned()), ("x.rs".to_owned(), String::new())]);
    let mut found = dead_code_markers(&crate::testutil::prod_sources());
    found.sort();
    let want = [("ndms/save.rs", "pub fn status(")];
    assert_eq!(found.len(), want.len(), "{found:?}");
    assert!(found.iter().zip(want).all(|(f, w)| f.0 == w.0 && f.1.starts_with(w.1)), "{found:?}");
}

// Без feature `dev` маркер dev-сборки живёт только в элементах под
// `#[cfg(feature = "dev")]`: в выпуск он не попадает. Мутация: снять cfg у `DEV_MARKER`
// → красный (и сборка выпуска ломается на `--module`).
#[cfg(not(feature = "dev"))]
#[test]
fn release_sources_have_no_marker_outside_cfg() {
    /// Строки с маркером вне элементов под `#[cfg(feature = "dev")]`: (файл, номер строки).
    /// Элемент — строки за cfg до баланса скобок и конца на `;`, `,` или `}`; строки
    /// следующих атрибутов (`#[…]`) так не кончаются и входят в элемент. Страж по тексту:
    /// скобки внутри строковых литералов он тоже считает.
    fn outside(files: &[(String, String)]) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        for (rel, code) in files {
            let lines: Vec<&str> = code.lines().collect();
            let mut i = 0;
            while i < lines.len() {
                if lines[i].trim() == "#[cfg(feature = \"dev\")]" {
                    i += 1;
                    let mut depth = 0i32;
                    while i < lines.len() {
                        let l = lines[i];
                        i += 1;
                        for c in l.chars() {
                            match c {
                                '(' | '[' | '{' => depth += 1,
                                ')' | ']' | '}' => depth -= 1,
                                _ => {}
                            }
                        }
                        if depth <= 0 && l.trim_end().ends_with([';', ',', '}']) {
                            break;
                        }
                    }
                    continue;
                }
                if lines[i].contains("AWGM-DEV-UNSIGNED-MODULES") {
                    out.push((rel.clone(), i + 1));
                }
                i += 1;
            }
        }
        out
    }
    let m = "\"AWGM-DEV-UNSIGNED-MODULES\"";
    let cfg = "#[cfg(feature = \"dev\")]";
    let planted = [(
        "x.rs".to_owned(),
        [
            format!("const A: &str = {m};"),
            cfg.to_owned(),
            format!("const B: &str = {m};"),
            cfg.to_owned(),
            "fn f() {".to_owned(),
            format!("    g({m});"),
            "}".to_owned(),
            cfg.to_owned(),
            "#[inline]".to_owned(),
            format!("fn h() -> &'static str {{ {m} }}"),
            cfg.to_owned(),
            "log(format_args!(".to_owned(),
            format!("    {m},"),
            "));".to_owned(),
            cfg.to_owned(),
            "const L: &[&str] = &[".to_owned(),
            "    \"x\",".to_owned(),
            format!("    {m},"),
            "];".to_owned(),
            format!("const C: &str = {m};"),
        ]
        .join("\n"),
    )];
    assert_eq!(outside(&planted), [("x.rs".to_owned(), 1), ("x.rs".to_owned(), 20)]);
    let src = crate::testutil::prod_sources();
    assert!(src.iter().any(|(_, c)| c.contains("AWGM-DEV-UNSIGNED-MODULES")), "сканер не видит маркер");
    assert_eq!(outside(&src), []);
}

#[test]
fn serve_sys_root_prefixes_system_paths() {
    assert_eq!(under(Path::new("/"), COMPONENTS_XML), PathBuf::from("/etc/components.xml"));
    assert_eq!(under(Path::new("/r"), SPOOL_DIR), PathBuf::from("/r/var/run/awgm-core/hooks"));
}

// storage B1 (Go AtomicWrite…Parent…): каталог данных и недостающие родители — 0700.
#[test]
fn data_dir_created_0700() {
    use std::os::unix::fs::PermissionsExt;
    let t = crate::testutil::TmpDir::new("datadir");
    let d = t.join("a/b");
    create_data_dir(&d).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    for p in [t.join("a"), d.clone()] {
        assert_eq!(mode(&p), 0o700, "{p:?}");
    }
    create_data_dir(&d).unwrap();
    // Существующий каталог (2.x делит его с ядром) и родитель над созданным не трогаются.
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&*t, std::fs::Permissions::from_mode(0o751)).unwrap();
    create_data_dir(&d).unwrap();
    create_data_dir(&t.join("c")).unwrap();
    assert_eq!(mode(&d), 0o755);
    assert_eq!(mode(&t), 0o751);
    assert_eq!(mode(&t.join("c")), 0o700);
}

/// Ядро, которому роутер на `router` проверяет пароль: задача, остановка, клиент с отправленным входом.
async fn serve_login(t: &TmpDir, router: u16) -> (JoinHandle<Result<(), String>>, oneshot::Sender<()>, tokio::net::TcpStream) {
    use tokio::io::AsyncWriteExt;
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Bridge0", json!({"address": "127.0.0.1"}));
    f.get_rule("/rci/show/rc/ip/http", Reply::Raw(json!({"port": router}).to_string().leak()));
    let root = t.join("root");
    std::fs::create_dir_all(root.join("sys/class/net")).unwrap();
    let cfg = ndms_config(&root, Some(f.addr()), None, Arc::new(SpoolLock::take(t.join("spool")).unwrap()));
    let l = listen::First::any();
    let addr = l.addr();
    let (stop, stopped) = oneshot::channel::<()>();
    let env = test_env(t);
    let core = tokio::spawn(async move {
        // Фейк живёт, пока живо ядро.
        let _f = f;
        serve_with(l, cfg, env, async move {
            let _ = stopped.await;
        })
        .await
    });
    // Часы стоят, пока есть работа: старт канала на фейке в этот срок кончается.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    let body = r#"{"login":"admin","password":"x","method":"router"}"#;
    let req = format!("POST /api/auth/login HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    client.write_all(req.as_bytes()).await.unwrap();
    (core, stop, client)
}

// Вход в настоящем сервере: адрес клиента до ручки доходит, а остановка дожидается ответа роутера на уже
// отправленный пароль и записывает отказ. Мутации: сервер без `ConnectInfo`; без `settle` → красный.
#[tokio::test(start_paused = true)]
async fn serve_stop_waits_for_router_answer() {
    use crate::auth::access::tests::{refused, slow_router};
    use tokio::io::AsyncReadExt;
    let t = TmpDir::new("serve-login");
    let (router, mut asked) = slow_router().await;
    let (mut core, stop, mut client) = serve_login(&t, router).await;
    let mut out = String::new();
    let reply = tokio::select! {
        r = asked.recv() => r.unwrap(),
        _ = client.read_to_string(&mut out) => panic!("{out}"),
    };
    drop(client);
    stop.send(()).unwrap();
    // Меньше срока запроса к роутеру; всё остальное уже остановлено.
    assert!(tokio::time::timeout(Duration::from_secs(9), &mut core).await.is_err(), "ответа роутера не дождались");
    assert!(!t.join("spool").exists());
    reply.send(refused()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), core).await.expect("остановка зависла").unwrap().unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(t.join("run").join(AUTH_FILE)).unwrap()).unwrap();
    assert_eq!(saved["routerFailures"][0]["proxy"], true, "{saved}");
    assert!(saved["routerFailures"][0]["at"].as_u64().is_some_and(|at| at.abs_diff(ndms::save::read_uptime().unwrap() as u64) < 60), "{saved}");
}

// Пароль роутеру ещё не отправлен: вход прекращается по сигналу и дренаж HTTP не держит. Мутация: `settle`
// после `halt` → остановка ждёт срока запроса, красный.
#[tokio::test(start_paused = true)]
async fn serve_stop_drops_login_before_proof() {
    use tokio::io::AsyncReadExt;
    let t = TmpDir::new("serve-login-early");
    // Соединения принимает ядро ОС, отвечать некому.
    let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (core, stop, mut client) = serve_login(&t, mute.local_addr().unwrap().port()).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let begun = Instant::now();
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), core).await.expect("остановка зависла").unwrap().unwrap();
    assert!(begun.elapsed() < Duration::from_secs(1), "{:?}", begun.elapsed());
    let mut out = String::new();
    client.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 503") && out.contains(r#""code":"unavailable""#), "{out}");
    let lines = log::take_lines();
    assert!(!lines.iter().any(|l| l.starts_with("E ")), "{lines:?}");
}

// На месте родителя файл — отказ старта с путём, а не паника или молчание.
#[test]
fn data_dir_parent_is_file_errors_with_path() {
    let t = crate::testutil::TmpDir::new("datadir-file");
    std::fs::write(t.join("f"), b"").unwrap();
    let d = t.join("f/data");
    let e = create_data_dir(&d).unwrap_err();
    assert!(e.contains(&d.display().to_string()), "{e}");
}

/// Сервер с одним запросом в полёте, который не кончается.
async fn hung_core_sock(t: &crate::testutil::TmpDir) -> (Server, PathBuf, tokio::net::UnixStream) {
    use tokio::io::AsyncWriteExt;
    let run = t.join("run");
    let l = coresock::bind(&run).unwrap();
    let (entered, mut in_flight) = tokio::sync::mpsc::unbounded_channel();
    let hang = axum::routing::get(move || async move {
        let _ = entered.send(());
        std::future::pending::<()>().await
    });
    let r = axum::Router::new().route("/x", hang);
    let cs = Server::spawn(|rx| coresock::serve(l, r, async move {
        let _ = rx.await;
    }));
    let path = run.join(CORE_SOCK_FILE);
    let mut c = tokio::net::UnixStream::connect(&path).await.unwrap();
    c.write_all(b"GET /x HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    // Соединение принято, запрос в обработчике: иначе остановка его не застала бы.
    in_flight.recv().await.unwrap();
    (cs, path, c)
}

fn http_server(l: tokio::net::TcpListener, r: axum::Router) -> Server {
    Server::spawn(|rx| async move {
        axum::serve(l, r)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await
    })
}

// Незаконченный запрос core.sock держит остановку не дольше HTTP_DRAIN_BOUND от
// сигнала, файл сокета снят. Мутация: `core.sock` без границы (`task.await`) → внешний
// срок, красный; без `remove_file` → файл остался, красный.
#[tokio::test(start_paused = true)]
async fn serve_core_sock_stop_bounded() {
    let t = crate::testutil::TmpDir::new("halt-bound");
    let (cs, path, _c) = hung_core_sock(&t).await;
    let http = http_server(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(), axum::Router::new());
    let (bus, modules) = (bus::Bus::new("x".into()), Modules::fixed(Vec::new()));
    let t0 = Instant::now();
    let r = tokio::time::timeout(HTTP_DRAIN_BOUND * 2, halt(&bus, (http, "HTTP"), Installer::idle(disk::empty_catalog()), modules, cs, &path)).await.expect("остановка без границы");
    assert_eq!(r, Ok(()));
    assert_eq!(t0.elapsed(), HTTP_DRAIN_BOUND);
    assert!(!path.exists(), "core.sock остался");
}

// Процесс модуля пережил SIGKILL: его владелец не кончается, а остановка идёт дальше — по
// границе и с предупреждением — только о модулях: соединений у `core.sock` нет. Мутации:
// ждать модули без `timeout_at` → внешний срок; ждать их всё окно → ложное предупреждение о
// `core.sock` — красный.
#[tokio::test(start_paused = true)]
async fn serve_halt_does_not_wait_stuck_module() {
    let t = crate::testutil::TmpDir::new("halt-stuck");
    let run = t.join("run");
    let cl = coresock::bind(&run).unwrap();
    let path = run.join(CORE_SOCK_FILE);
    let cs = Server::spawn(|rx| coresock::serve(cl, axum::Router::new(), async move {
        let _ = rx.await;
    }));
    let http = http_server(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(), axum::Router::new());
    log::take_lines();
    let t0 = Instant::now();
    let b = bus::Bus::new("x".into());
    let halted = halt(&b, (http, "HTTP"), Installer::idle(disk::empty_catalog()), Modules::stuck(), cs, &path);
    assert!(tokio::time::timeout(HTTP_DRAIN_BOUND * 2, halted).await.expect("остановка ждёт модуль").is_ok());
    assert_eq!(t0.elapsed(), MODULES_DOWN_BOUND);
    let warns: Vec<String> = log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect();
    assert!(matches!(&warns[..], [w] if w.contains("модули не вышли")), "{warns:?}");
    assert!(!path.exists(), "core.sock остался");
}

// HTTP занял всё окно, у `core.sock` соединений нет: предупреждение — только об HTTP.
// Мутация: останавливать `core.sock` после дренажа HTTP → и о `core.sock`, красный.
#[tokio::test(start_paused = true)]
async fn serve_halt_hung_http_does_not_blame_core_sock() {
    let t = crate::testutil::TmpDir::new("halt-http");
    let run = t.join("run");
    let cl = coresock::bind(&run).unwrap();
    let cs = Server::spawn(|rx| coresock::serve(cl, axum::Router::new(), async move {
        let _ = rx.await;
    }));
    let http = Server::spawn(|_| std::future::pending());
    log::take_lines();
    let b = bus::Bus::new("x".into());
    assert_eq!(halt(&b, (http, "HTTP"), Installer::idle(disk::empty_catalog()), Modules::fixed(Vec::new()), cs, &run.join(CORE_SOCK_FILE)).await, Ok(()));
    let warns: Vec<String> = log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect();
    assert!(matches!(&warns[..], [w] if w.contains("соединения HTTP")), "{warns:?}");
}

// Потоки событий (панель и модуль) кончаются по закрытию шины, а не по границе. Мутация:
// без `bus.close()` в `halt` → остановка ждёт HTTP_DRAIN_BOUND, красный.
#[tokio::test(start_paused = true)]
async fn serve_halt_closes_event_streams() {
    use http_body_util::BodyExt;
    let t = crate::testutil::TmpDir::new("halt-sse");
    let bus = bus::Bus::new("x".into());
    let panel = bus.subscribe(bus::SubKind::Panel).unwrap();
    let module = bus.subscribe(bus::SubKind::Module).unwrap();
    // Поток каждого — до конца подписки, как SSE `/api/events` и `/events` на core.sock.
    let sse = |s: bus::Sub| {
        struct Frames(bus::Sub);
        impl futures_core::Stream for Frames {
            type Item = Result<axum::response::sse::Event, std::convert::Infallible>;
            fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
                std::pin::Pin::new(&mut self.0).poll_next(cx).map(|e| e.map(|_| Ok(axum::response::sse::Event::default().data("x"))))
            }
        }
        let s = Arc::new(std::sync::Mutex::new(Some(s)));
        axum::Router::new().route("/e", axum::routing::get(move || {
            let f = Frames(s.lock().unwrap().take().unwrap());
            async move { axum::response::sse::Sse::new(f) }
        }))
    };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let http = http_server(l, sse(panel));
    let run = t.join("run");
    let cl = coresock::bind(&run).unwrap();
    let path = run.join(CORE_SOCK_FILE);
    let cs = Server::spawn(|rx| coresock::serve(cl, sse(module), async move {
        let _ = rx.await;
    }));
    // Оба потока открыты: заголовки ответа получены.
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (mut tx1, c1) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tcp)).await.unwrap();
    tokio::spawn(c1);
    let unix = tokio::net::UnixStream::connect(&path).await.unwrap();
    let (mut tx2, c2) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(unix)).await.unwrap();
    tokio::spawn(c2);
    let req = || axum::http::Request::builder().uri("/e").header("host", "x").body(http_body_util::Empty::<axum::body::Bytes>::new()).unwrap();
    let r1 = tx1.send_request(req()).await.unwrap();
    let r2 = tx2.send_request(req()).await.unwrap();
    assert_eq!((r1.status().as_u16(), r2.status().as_u16()), (200, 200));
    let t0 = Instant::now();
    let r = tokio::time::timeout(HTTP_DRAIN_BOUND * 2, halt(&bus, (http, "HTTP"), Installer::idle(disk::empty_catalog()), Modules::fixed(Vec::new()), cs, &path)).await.unwrap();
    assert_eq!(r, Ok(()));
    assert!(t0.elapsed() < HTTP_DRAIN_BOUND, "{:?}", t0.elapsed());
    // Тела кончились штатно (конец потока), а не обрывом.
    r1.into_body().collect().await.unwrap();
    r2.into_body().collect().await.unwrap();
}

// Остановка, пока канал ждёт первый список: ждущий `/api/events` держит соединение, но не остановку, и
// получает поток, а не отказ. Мутации: без `close` в остановке сервера → `HTTP_DRAIN_BOUND` и обрыв; 503
// вместо пустого потока → красный.
#[tokio::test(start_paused = true)]
async fn serve_stop_releases_held_events() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let t = TmpDir::new("serve-held");
    let root = t.join("root");
    std::fs::create_dir_all(root.join("sys/class/net")).unwrap();
    // Соединения принимает ядро ОС, отвечать некому.
    let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = ndms_config(&root, Some(mute.local_addr().unwrap()), None, Arc::new(SpoolLock::take(t.join("spool")).unwrap()));
    let l = listen::First::any();
    let addr = l.addr();
    let (stop, stopped) = oneshot::channel::<()>();
    let core = tokio::spawn(serve_with(l, cfg, test_env(&t), async move {
        let _ = stopped.await;
    }));
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    client.write_all(format!("GET /api/events HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut out = String::new();
    // Часы стоят, пока есть работа: за этот срок запрос дошёл бы и до ответа.
    assert!(tokio::time::timeout(Duration::from_secs(5), client.read_to_string(&mut out)).await.is_err(), "{out}");
    let begun = Instant::now();
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), core).await.expect("остановка зависла").unwrap().unwrap();
    assert!(begun.elapsed() < Duration::from_secs(1), "{:?}", begun.elapsed());
    client.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200") && out.contains("retry: 2000\n\n"), "{out}");
}
