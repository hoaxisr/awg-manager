//! `/api/listen` через допуск и полный API; слушатели — настоящие, карта — от фейка RCI. «Интерфейсы» —
//! `127.0.0.2` (старый адрес) и порт, который меняют.

use std::net::SocketAddrV4;
use std::os::unix::fs::PermissionsExt;

use axum::http::HeaderMap;
use awgm_devkit::{Reply, free_port};
use tokio::net::TcpStream;
use tokio::time::advance;

use super::*;
use crate::conn::tests::{client, closed, reads, settle, until};
use crate::conn::{Conns, Limits};
use crate::listen::change::tests::{open_port, publish};
use crate::listen::tests::{Panel, lo, unattached};
use crate::sys::accept::Acceptor;

const OLD: u8 = 2;

struct Api {
    x: Hx,
    p: Panel,
    stack: Router,
}

/// `Bridge0` = `127.0.0.2` с названием; `Bridge1` — выход в интернет, `Bridge2` — без адреса, `Wireguard7` — без уровня.
async fn api_on(fixed: bool) -> Api {
    let port = free_port();
    let p = unattached("127.0.0.2", fixed.then(|| lo(OLD, port)), port).await;
    p.f.set_iface("Bridge0", json!({"description": "Домашняя сеть"}));
    p.f.set_iface("Bridge1", json!({"address": "127.0.0.5", "global": true}));
    p.f.set_iface("Bridge2", json!({"address": ""}));
    p.f.set_iface("Wireguard7", json!({"address": "127.0.0.6"}));
    p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    p.listen.attach(p.ifaces.clone()).await;
    let mut x = hx().await;
    let app = test_app(&x.w, &x.d, x.t.clone(), Modules::fixed(Vec::new()), x.access.clone());
    x.app = router(App { listen: p.listen.clone(), ..app });
    let stack = guarded(x.app.clone(), x.access.auth.clone(), Modules::fixed(Vec::new()));
    Api { x, p, stack }
}

async fn api() -> Api {
    api_on(false).await
}

impl Api {
    /// Запрос браузера, открывшего панель по `local`; `extra` — заголовки сверх `Host`.
    async fn send(&self, method: &str, path: &str, local: SocketAddrV4, extra: &[(&str, String)], body: &str) -> (u16, HeaderMap, Value) {
        let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: local.into() };
        let mut r = Request::builder().method(method).uri(path).header("host", local.to_string()).extension(ConnectInfo(peer));
        for (name, v) in extra {
            r = r.header(*name, v);
        }
        let res = self.stack.clone().oneshot(r.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
        let (status, head) = (res.status().as_u16(), res.headers().clone());
        let b = res.into_body().collect().await.unwrap().to_bytes();
        (status, head, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).unwrap() })
    }

    /// Вошедший: `GET`/`PUT` со своей страницы.
    async fn call(&self, method: &str, local: SocketAddrV4, body: Value) -> (u16, HeaderMap, Value) {
        let extra = [("cookie", self.x.login()), ("origin", format!("http://{local}"))];
        self.send(method, "/api/listen", local, &extra, &if body.is_null() { String::new() } else { body.to_string() }).await
    }

    async fn get(&self) -> Value {
        let (s, _, v) = self.call("GET", self.p.at(OLD), Value::Null).await;
        assert_eq!(s, 200, "{v}");
        v
    }

    async fn put(&self, port: impl Into<Value>, interfaces: &[&str]) -> (u16, HeaderMap, Value) {
        self.call("PUT", self.p.at(1), json!({"port": port.into(), "interfaces": interfaces})).await
    }

    /// Начинает смену порта; второе — токен.
    async fn changing(&self) -> (u16, String) {
        let port = free_port();
        let (s, _, v) = self.put(port, &["Bridge0"]).await;
        assert_eq!(s, 202, "{v}");
        (port, v["token"].as_str().unwrap().to_owned())
    }

    /// Подтверждение со страницы `page`, соединением на `local`.
    async fn confirm(&self, page: SocketAddrV4, local: SocketAddrV4, origin: Option<String>, token: &str) -> (u16, Value) {
        let mut extra = vec![("host", page.to_string())];
        extra.extend(origin.map(|o| ("origin", o)));
        let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: local.into() };
        let mut r = Request::builder().method("POST").uri("/api/listen/confirm").extension(ConnectInfo(peer));
        for (name, v) in &extra {
            r = r.header(*name, v);
        }
        let res = self.stack.clone().oneshot(r.body(Body::from(json!({ "token": token }).to_string())).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        let b = res.into_body().collect().await.unwrap().to_bytes();
        (status, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).unwrap() })
    }

    /// Подтверждение со страницы нового адреса.
    async fn confirm_at(&self, at: SocketAddrV4, token: &str) -> (u16, Value) {
        self.confirm(at, at, Some(format!("http://{at}")), token).await
    }
}

/// Отказ в форме контракта: статус, код, причина.
fn why(s: u16, v: &Value) -> (u16, &str, &str) {
    (s, v["code"].as_str().unwrap_or_default(), v["details"]["reason"].as_str().unwrap_or_default())
}

// Мутации: `until` вместо `leftSec`; секунды с округлением вниз; выход в интернет в выборе → красный.
#[tokio::test]
async fn http_listen_get_shape() {
    let a = api().await;
    let (port, lo1, old) = (a.p.port, a.p.at(1), a.p.at(OLD));
    let mut got = a.get().await;
    let choices = got["choices"].take();
    let home = json!({"id": "Bridge0", "label": "Домашняя сеть", "address": "127.0.0.2"});
    assert!(choices.as_array().unwrap().contains(&home), "{choices}");
    // Сеть, у которой сейчас нет адреса, показана без него.
    let bare = choices.as_array().unwrap().iter().find(|c| c["id"] == "Bridge2").unwrap();
    assert_eq!(bare.get("address"), Some(&Value::Null));
    for c in choices.as_array().unwrap() {
        assert!(c["address"] != "127.0.0.1" && c["id"] != "Bridge1" && c["label"] != "", "{c}");
    }
    let want = json!({"port": port, "interfaces": ["Bridge0"], "addresses": [lo1, old], "pending": null, "choices": null, "fixed": false});
    assert_eq!(got, want);
    let (new, _) = a.changing().await;
    let got = a.get().await;
    assert_eq!(got["pending"], json!({"leftSec": 60}));
    let both = std::collections::BTreeSet::from([lo1, old, lo(1, new), lo(2, new)]);
    assert_eq!((&got["port"], &got["addresses"]), (&json!(port), &json!(both)));
}

// Сеть включили после прошлого списка: выбрать её можно, не дожидаясь следующего. Мутации: показ по карте, какая есть;
// отказ вместо известного, когда роутер не ответил → красный.
#[tokio::test]
async fn http_listen_get_reads_fresh_list() {
    let a = api().await;
    let address = |v: &Value| v["choices"].as_array().unwrap().iter().find(|c| c["id"] == "Bridge2").unwrap()["address"].clone();
    a.p.f.set_iface("Bridge2", json!({"address": "127.0.0.7", "security-level": "private"}));
    assert_eq!(address(&a.get().await), "127.0.0.7");
    // Выбранная сеть сменила адрес молча: ответ — по одной карте и об адресах.
    a.p.f.set_iface("Bridge0", json!({"address": "127.0.0.3"}));
    assert_eq!(a.get().await["addresses"], json!([a.p.at(1), a.p.at(3)]));
    a.p.f.get_rule("/rci/show/interface/", Reply::Http { status: 500, detail: "" });
    assert_eq!(address(&a.get().await), "127.0.0.7");
}

// Мутация: ждать роутер без срока → красный.
#[tokio::test(start_paused = true)]
async fn http_listen_get_bounded_with_silent_router() {
    let a = api().await;
    a.p.f.get_rule("/rci/show/interface/", Reply::Delay(Duration::from_secs(20), Box::new(Reply::Ok)));
    let t = tokio::time::Instant::now();
    assert_eq!(a.get().await["port"], a.p.port);
    assert_eq!(t.elapsed(), Duration::from_secs(5));
}

// Мутации: все отказы одним кодом; причина не своя; `urls` с `127.0.0.1`; без `no-store`; 202 на тот же набор → красный.
#[tokio::test]
async fn http_listen_put_statuses() {
    let a = api().await;
    let port = a.p.port;
    let busy = std::net::TcpListener::bind("127.0.0.2:0").unwrap();
    let taken = busy.local_addr().unwrap().port();
    let (claimed, opened) = (free_port(), free_port());
    a.p.store
        .update(move |c| {
            publish(c, claimed);
            open_port(c, "tcp", opened);
            Ok::<(), ()>(())
        })
        .await
        .unwrap();
    for bad in [0, 65536, -1, 70000] {
        let (s, _, v) = a.put(bad, &["Bridge0"]).await;
        assert_eq!(why(s, &v), (400, "invalid_body", "port"), "{bad}");
    }
    for body in [json!({"port": port, "interfaces": ["Bridge0"], "x": 1}), json!({"port": port}), json!({"interfaces": ["Bridge0"]})] {
        let (s, _, v) = a.call("PUT", a.p.at(1), body.clone()).await;
        assert_eq!(why(s, &v), (400, "invalid_body", ""), "{body}");
    }
    let home = &["Bridge0"][..];
    for (port, interfaces, want) in [
        (port, &[][..], (400, "invalid_body", "interfaces_empty")),
        (port, &["Nope0"][..], (400, "invalid_body", "interface_unknown")),
        (port, &["Bridge1"][..], (400, "invalid_body", "interface_external")),
        (port, &["Bridge2"][..], (400, "invalid_body", "interface_no_address")),
        (port, &["Wireguard7"][..], (409, "conflict", "interface_unread")),
        (taken, home, (409, "conflict", "port_busy")),
        (claimed, home, (409, "conflict", "publication_target")),
        (opened, home, (409, "conflict", "module_port")),
        (crate::ingress::ADDR.port(), home, (409, "conflict", "ingress_port")),
        // Порт ниже 1024 без root не занять: причина — не «занят».
        (1, home, (500, "internal", "bind")),
    ] {
        let (s, _, v) = a.put(port, interfaces).await;
        assert_eq!(why(s, &v), want, "{port} {interfaces:?} {v}");
    }
    let (s, _, v) = a.put(port, home).await;
    assert_eq!((s, &v["port"], &v["pending"]), (200, &json!(port), &Value::Null), "{v}");

    let new = free_port();
    let (s, head, v) = a.put(new, home).await;
    assert_eq!((s, head["cache-control"].to_str().unwrap()), (202, "no-store"), "{v}");
    let token = v["token"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    assert_eq!(v, json!({"token": token, "leftSec": 60, "urls": [format!("http://127.0.0.2:{new}")], "stays": false}));
    let (s, _, v) = a.put(new, home).await;
    assert_eq!(why(s, &v), (409, "conflict", "pending"));

    let fixed = api_on(true).await;
    let (s, _, v) = fixed.put(free_port(), home).await;
    assert_eq!(why(s, &v), (409, "conflict", "fixed"));

    let mute = api().await;
    mute.p.f.get_rule("/rci/show/interface/", Reply::Http { status: 500, detail: "" });
    let (s, _, v) = mute.put(free_port(), home).await;
    assert_eq!(why(s, &v), (503, "unavailable", "router"));
}

// Адрес, с которого просят, есть в новом наборе. Мутация: `local` — не адрес соединения → красный.
#[tokio::test]
async fn http_listen_put_stays_by_connection() {
    let a = api().await;
    let (s, _, v) = a.call("PUT", a.p.at(1), json!({"port": a.p.port, "interfaces": ["Bridge3"]})).await;
    assert_eq!(why(s, &v), (400, "invalid_body", "interface_unknown"));
    a.p.f.set_iface("Bridge3", json!({"address": "127.0.0.3", "security-level": "private"}));
    a.p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    let (s, _, v) = a.call("PUT", a.p.at(1), json!({"port": a.p.port, "interfaces": ["Bridge0", "Bridge3"]})).await;
    assert_eq!((s, &v["stays"]), (202, &json!(true)), "{v}");
}

// Ядро останавливается: задачи слушателей нет. Мутация: пустой ответ вместо отказа → красный.
#[tokio::test]
async fn http_listen_stopped_is_500() {
    let a = api().await;
    a.p.listen.clone().shutdown().await;
    for (method, body) in [("GET", Value::Null), ("PUT", json!({"port": 2000, "interfaces": ["Bridge0"]}))] {
        let (s, _, v) = a.call(method, a.p.at(1), body).await;
        assert_eq!((s, &v["code"]), (500, &json!("internal")), "{method} {v}");
    }
}

// Мутация: `GET`/`PUT` в открытых → красный.
#[tokio::test]
async fn http_listen_needs_session() {
    let a = api().await;
    let at = a.p.at(1);
    for method in ["GET", "PUT"] {
        let body = json!({"port": free_port(), "interfaces": ["Bridge0"]}).to_string();
        let (s, _, v) = a.send(method, "/api/listen", at, &[("origin", format!("http://{at}"))], &body).await;
        assert_eq!((s, &v["code"]), (401, &json!("auth_required")), "{method}");
    }
    assert_eq!(a.get().await["pending"], Value::Null);
}

// Мутации: без `known` (без `Origin` — 204); разные причины у неверного токена, повтора и пустого ожидания → красный.
#[tokio::test]
async fn http_listen_confirm_open() {
    let a = api().await;
    let (s, v) = a.confirm_at(a.p.at(OLD), "0".repeat(64).as_str()).await;
    assert_eq!(why(s, &v), (403, "forbidden", "confirm"), "нет ожидания");
    let (port, token) = a.changing().await;
    let new = lo(OLD, port);
    let (s, v) = a.confirm(new, new, None, &token).await;
    assert_eq!(why(s, &v), (403, "forbidden", "no_origin"));
    let (s, v) = a.confirm(new, new, Some("http://evil.example".to_owned()), &token).await;
    assert_eq!(why(s, &v), (403, "forbidden", "cross_site"));
    let mut wrong = token.clone();
    wrong.replace_range(63.., if token.ends_with('0') { "1" } else { "0" });
    let (s, v) = a.confirm_at(new, &wrong).await;
    assert_eq!(why(s, &v), (403, "forbidden", "confirm"), "не тот токен");
    assert_eq!(a.confirm_at(new, &token).await, (204, Value::Null));
    let (s, v) = a.confirm_at(new, &token).await;
    assert_eq!(why(s, &v), (403, "forbidden", "confirm"), "повтор");
}

// B10. Мутация: сверять `Host` вместо местного адреса соединения → красный.
#[tokio::test]
async fn http_listen_confirm_by_connection_address() {
    let a = api().await;
    let (port, token) = a.changing().await;
    let new = lo(OLD, port);
    let origin = Some(format!("http://{new}"));
    let (s, v) = a.confirm(new, a.p.at(OLD), origin, &token).await;
    assert_eq!(why(s, &v), (403, "forbidden", "confirm"));
    assert_eq!(a.confirm_at(new, &token).await.0, 204);
}

// Отказ записи — 500, смена ждёт дальше. Мутация: отказ записи — как «подтверждать нечего» → красный.
#[tokio::test]
async fn http_listen_confirm_store_failure_is_500() {
    let a = api().await;
    let (port, token) = a.changing().await;
    let dir: &std::path::Path = &a.p.d;
    let mode = |m| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    let (s, v) = a.confirm_at(lo(OLD, port), &token).await;
    mode(0o700);
    assert_eq!(why(s, &v), (500, "internal", "store"), "{v}");
    assert_eq!(a.confirm_at(lo(OLD, port), &token).await.0, 204);
}

// B15. Мутации: без срока; без предела длины; читать тело у всех до допуска → красный.
#[tokio::test(start_paused = true)]
async fn http_open_post_body_deadline() {
    let x = hx().await;
    let l = Acceptor::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = l.local_addr().unwrap();
    Conns::new(guarded(x.app.clone(), x.access.auth.clone(), Modules::fixed(Vec::new())), Limits::PANEL).accept(l);
    let post = |path: &str, length: usize, body: &str| {
        let head = format!("POST {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Length: {length}\r\n\r\n");
        client(addr, &(head + body)).unwrap()
    };
    let refused = async |c: &TcpStream, status: &str, code: &str| {
        let got = reads(c, "}").await;
        assert!(got.starts_with(&format!("HTTP/1.1 {status}")) && got.contains(code), "{got}");
    };
    for path in ["/api/auth/login", "/api/listen/confirm"] {
        let c = post(path, 10, "{\"a\":");
        settle().await;
        advance(Duration::from_millis(4900)).await;
        settle().await;
        assert_eq!(c.try_read(&mut [0; 16]).map_err(|e| e.kind()), Err(std::io::ErrorKind::WouldBlock), "{path}: ответ раньше срока");
        advance(Duration::from_millis(200)).await;
        refused(&c, "400", "invalid_body").await;
        until(|| closed(&c).then_some(())).await;
    }
    // У защищённой ручки тело без входа не ждут.
    let c = post("/api/tunnels", 10, "{\"a\":");
    refused(&c, "401", "auth_required").await;
    // Годное тело длиннее предела: без него ответом был бы отказ подтверждения.
    let long = json!({ "token": "a".repeat(5 * 1024) }).to_string();
    let c = post("/api/listen/confirm", long.len(), &long);
    refused(&c, "400", "invalid_body").await;
}

// Имя панели в KeenDNS: ручки и новый порт после подтверждения. Мутации: `PUT` мимо таблицы; подтверждение записи не
// трогает → красный.
#[tokio::test]
async fn http_listen_confirm_moves_panel_name() {
    let a = api().await;
    let extra = [("cookie", a.x.login()), ("origin", format!("http://{}", a.p.at(1)))];
    let call = async |method: &str, path: &str| a.send(method, path, a.p.at(1), &extra, "").await;
    a.x._f.ndns(Some(("h", "keenetic.pro")));
    for name in ["apply", "awgm"] {
        assert_eq!(call("PUT", &format!("/api/publications/{name}")).await.0, 204, "{name}");
        let (_, _, v) = call("GET", "/api/publications").await;
        assert_eq!(v["panel"], json!({"name": name, "state": "applied", "fqdn": format!("{name}.h.keenetic.pro")}));
        assert_eq!(v["items"], json!([]));
        if name == "apply" {
            let (s, _, v) = call("PUT", "/api/publications/awgm").await;
            assert_eq!(why(s, &v), (409, "conflict", "panel"));
            assert_eq!(call("DELETE", "/api/publications/apply").await.0, 204);
        }
    }
    assert_eq!(call("PUT", "/api/publications/admin").await.0, 400);
    let (new, token) = a.changing().await;
    // Хранилища у слушателей и публикаций этой обвязки разные.
    a.x.w.store.update(move |c| { c.listen.port = std::num::NonZeroU16::new(new).unwrap(); Ok::<(), ()>(()) }).await.unwrap();
    let port = || a.x._f.proxies(|p| p["awgm"]["upstream"]["port"].clone());
    assert_eq!(port(), "2222");
    assert_eq!(a.confirm_at(lo(OLD, new), &token).await.0, 204);
    until(|| (port() == new.to_string().as_str()).then_some(())).await;
}
