//! Тесты сокета, личности вызывающего, прав и готовности.

use super::*;

// Отказ на тело туннеля значения не повторяет: модуль пишет ответ в свой журнал.
#[tokio::test]
async fn coresock_tunnel_refusal_carries_no_value() {
    let x = cx().await;
    let (s, v) = x.call("POST", "/tunnels", "hello", create_body("t")).await;
    assert_eq!(s, 201, "{v}");
    let path = format!("/tunnels/{}", v["id"].as_str().unwrap());
    let bad = json!({ "interface": format!("PrivateKey = {PRIV}") }).to_string();
    for (m, p) in [("POST", "/tunnels"), ("PUT", path.as_str())] {
        let (s, text) = x.raw(m, p, Some("hello"), &bad).await;
        assert_eq!(s, 400, "{text}");
        assert!(!text.contains(&PRIV[..20]), "{text}");
    }
}

// `awgm-core cleanup`: туннелей нет, остальное работает; право — раньше. Мутация: 404 или 200 на
// `None` → красный.
#[tokio::test]
async fn coresock_tunnels_unavailable_without_supervisor() {
    let mut x = cx().await;
    let l = bind(&x.d.join("run2")).unwrap();
    let cs = CoreSock { tunnels: None, guests: None, ndms: x.w.ndms.clone(), store: x.w.store.clone(), bus: x.w.bus.clone(), modules: Modules::fixed(mods()), exclusive: x.x.clone(), ports: crate::testutil::ports(&x.w, Modules::fixed(mods())), publications: crate::testutil::publications(&x.w, Modules::fixed(mods())) };
    tokio::spawn(serve(l, router(cs), std::future::pending()));
    x.sock = x.d.join("run2").join(CORE_SOCK_FILE);
    let mut edit = create_body("b");
    edit.as_object_mut().unwrap().remove("backend");
    for (method, path, body) in [
        ("GET", "/tunnels", Value::Null),
        ("GET", "/tunnels/t-aaaaaa", Value::Null),
        ("GET", "/tunnels/hello:de-1/check", Value::Null),
        ("POST", "/tunnels", create_body("a")),
        ("PUT", "/tunnels/t-aaaaaa", edit),
    ] {
        let (s, v) = x.call(method, path, "hello", body.clone()).await;
        assert_eq!((s, err(&v)), (503, "unavailable"), "{method} {path}: {v}");
        if method != "GET" {
            assert_eq!(x.call(method, path, "ro", body).await.0, 403);
        }
    }
    assert_eq!(x.call("GET", "/ndms/interfaces", "hello", Value::Null).await.0, 200);
}

// Мутация: не трогать существующий каталог → 0755 остаётся, красный.
#[tokio::test]
async fn coresock_socket_and_dir_modes() {
    use std::os::unix::fs::FileTypeExt;
    let t = TmpDir::new("csmodes");
    let run = t.join("run");
    let l = bind(&run).unwrap();
    let sock = run.join(CORE_SOCK_FILE);
    assert_eq!((mode(&run), mode(&sock)), (0o700, 0o600));
    assert!(std::fs::metadata(&sock).unwrap().file_type().is_socket());
    drop(l);
    // Файл сокета остался (как после SIGKILL): повторный bind его снимает.
    assert!(sock.exists());
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _l = bind(&run).unwrap();
    assert_eq!((mode(&run), mode(&sock)), (0o700, 0o600));
}

// Review Focus 2. Мутация: без проверки длины → отказ `bind` без пути и предела, красный.
#[tokio::test]
async fn coresock_long_path_refused_at_start() {
    let t = TmpDir::new("cslong");
    let base = t.as_os_str().len() + 1 + CORE_SOCK_FILE.len() + 1;
    let run = t.join("d".repeat(SUN_PATH_MAX - base));
    let path = run.join(CORE_SOCK_FILE);
    assert_eq!(path.as_os_str().len(), SUN_PATH_MAX);
    let e = bind(&run).unwrap_err();
    assert!(e.contains(&path.display().to_string()) && e.contains("108"), "{e}");
    // На байт короче — привязывается.
    let ok = t.join("d".repeat(SUN_PATH_MAX - base - 1));
    bind(&ok).unwrap();
}

// R015. Мутации: перепутать `details`; `Undeclared` не 403; `Internal` не 500 → красный.
#[tokio::test]
async fn coresock_exclusive() {
    use crate::module::exclusive::tests::{member, service};
    let mods = vec![(member("firc", false), me()), (member("shoes", true), me()), (installed("ro", &[], &[], &[]), me())];
    let c = cx_on(FakeNdms::start(KN1810).await, None, mods).await;
    let (firc, shoes) = (c.core("firc"), c.core("shoes"));
    let refused = |r: Result<(), CoreError>| match r {
        Err(CoreError::Api { status, body }) => (status, body.code, body.details.unwrap_or_default()),
        r => panic!("{r:?}"),
    };
    let s = service(&c.d.join("root")).unwrap();
    assert_eq!(refused(shoes.exclusive_take().await), (409, "conflict".into(), json!({"lock": "FIRC"})));
    drop(s);
    shoes.exclusive_take().await.unwrap();
    assert_eq!(refused(firc.exclusive_take().await), (409, "conflict".into(), json!({"holder": "shoes"})));
    assert_eq!(firc.exclusive().await.unwrap().holder, Some("shoes".parse().unwrap()));
    assert_eq!(c.disk_json()["exclusive"], json!({"routing": "shoes"}));
    shoes.exclusive_free().await.unwrap();
    assert_eq!(c.call("GET", "/exclusive", "firc", Value::Null).await, (200, json!({"group": "routing"})));
    assert_eq!(c.disk_json().get("exclusive"), None);
    assert_eq!(refused(c.core("ro").exclusive_take().await).0, 403);
    std::fs::remove_dir_all(c.d.join("root")).unwrap();
    std::fs::write(c.d.join("root"), "").unwrap();
    assert_eq!(refused(shoes.exclusive_take().await).0, 500);
}

// Мутация: не сравнивать pid → третий и четвёртый случаи 200, красный.
#[tokio::test]
async fn coresock_identity() {
    let pid = me().unwrap();
    let mods = vec![
        (installed("hello", &["tunnels.read"], &[], &[]), me()),
        (installed("other", &["tunnels.read"], &[], &[]), Some(pid + 1)),
        (installed("idle", &["tunnels.read"], &[], &[]), None),
    ];
    let c = cx_on(FakeNdms::start(KN1810).await, None, mods).await;
    for (module, want) in [(None, 403), (Some("nosuch"), 403), (Some("Bad!"), 403), (Some("other"), 403), (Some("idle"), 403), (Some("hello"), 200)] {
        let (s, b) = c.raw("GET", "/tunnels", module, "").await;
        assert_eq!(s, want, "{module:?}: {b}");
        if s == 403 {
            assert_eq!(err(&serde_json::from_str(&b).unwrap()), "forbidden", "{module:?}: {b}");
        }
    }
    // Без права ответ тот же: опознание раньше права.
    let (s, b) = c.raw("GET", "/ndms/interfaces", Some("other"), "").await;
    assert_eq!((s, err(&serde_json::from_str(&b).unwrap())), (403, "forbidden"));
}

// Мутация: `from_manifest` всегда `Some` → все случаи красные. Снять проверку с одной
// ручки нельзя: без `Granted` метод фасада не вызвать — не компилируется.
#[tokio::test]
async fn coresock_capabilities() {
    let c = cx().await;
    c.f.set_iface("Wireguard5", json!({"description": "[awgm:ro/x]"}));
    let write = json!({"cmds": [{"interface": {"Wireguard5": {"up": true}}}]});
    let create = json!({"class": "Wireguard", "ownId": "srv-1", "description": "d"});
    for (m, p, b, cap) in [
        ("GET", "/ndms/interfaces", Value::Null, "ndms.read"),
        ("GET", "/ndms/wireguard", Value::Null, "ndms.read"),
        ("GET", "/ndms/rci/show/version", Value::Null, "ndms.read"),
        ("POST", "/ndms/write", write, "ndms.write"),
        ("POST", "/ndms/interfaces", create, "ndms.write"),
        ("DELETE", "/ndms/interfaces/Wireguard5", Value::Null, "ndms.write"),
        ("PUT", "/ndms/interfaces/Wireguard5/acl", json!({"permit": []}), "ndms.write"),
        ("GET", "/ports", Value::Null, "ports"),
        ("PUT", "/ports/tcp/2053", Value::Null, "ports"),
        ("DELETE", "/ports/tcp/2053", Value::Null, "ports"),
    ] {
        let (s, v) = c.call(m, p, "ro", b).await;
        assert_eq!((s, err(&v), v["details"]["capability"].as_str()), (403, "capability_missing", Some(cap)), "{m} {p}: {v}");
    }
    assert_eq!(c.f.posts(), Vec::<Value>::new());
    let (s, v) = c.call("GET", "/tunnels", "ro", Value::Null).await;
    assert_eq!(s, 200, "{v}");
}

// Мутация: отдельная сборка ответа для модулей (без `out`) → байты разошлись, красный.
#[tokio::test]
async fn coresock_tunnels_same_bytes_as_public_api() {
    let c = cx().await;
    let (s, created) = c.api("POST", "/api/tunnels", create_body("tun")).await;
    assert_eq!(s, 201, "{created}");
    let id = serde_json::from_str::<Value>(&created).unwrap()["id"].as_str().unwrap().to_owned();
    let (_, public) = c.api("GET", "/api/tunnels", Value::Null).await;
    let (s, mine) = c.raw("GET", "/tunnels", Some("ro"), "").await;
    assert_eq!(s, 200);
    assert_eq!(mine, public);
    assert!(mine.contains(&id), "{mine}");
    assert!(!mine.contains("privateKey") && !mine.contains(PRIV), "{mine}");
    let (_, public) = c.api("GET", &format!("/api/tunnels/{id}"), Value::Null).await;
    assert_eq!(c.raw("GET", &format!("/tunnels/{id}"), Some("ro"), "").await, (200, public));
    let tid: TunnelId = id.parse().unwrap();
    assert_eq!(c.core("ro").tunnel(&tid).await.unwrap().id, tid);
    for p in ["/tunnels/../x", "/tunnels/t-zzzzzz", "/tunnels/BAD"] {
        let (s, v) = c.call("GET", p, "ro", Value::Null).await;
        assert_eq!((s, err(&v)), (404, "not_found"), "{p}: {v}");
    }
}

// Мутация: без `method_not_allowed_fallback` → пустое тело 405, красный.
#[tokio::test]
async fn coresock_unknown_path_and_method() {
    let c = cx().await;
    for (m, p, want, code) in [("GET", "/nope", 404, "not_found"), ("PUT", "/ready", 405, "method_not_allowed"), ("GET", "/settings", 404, "not_found")] {
        let (s, v) = c.call(m, p, "hello", Value::Null).await;
        assert_eq!((s, err(&v)), (want, code), "{m} {p}: {v}");
    }
}

// Мутация: `ready` без сверки версии → 204, красный.
#[tokio::test]
async fn coresock_ready_version_mismatch_409() {
    let c = cx().await;
    let (s, v) = c.call("POST", "/ready", "hello", json!({"version": "0.0.0", "contract": 1})).await;
    assert_eq!((s, err(&v)), (409, "version_mismatch"), "{v}");
    let (s, v) = c.call("POST", "/ready", "hello", json!({"version": crate::VERSION, "contract": 1, "x": 1})).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    c.core("hello").ready().await.unwrap();
    c.core("hello").blocked(awgm_proto::events::Dep { kind: awgm_proto::events::DepKind::Iface, id: "Wireguard9".into() }).await.unwrap();
}

// Q11. Мутация: сверять версию у всех → 409 на первом запросе, красный.
#[tokio::test]
async fn coresock_third_party_ready_by_contract() {
    let mut x = installed("x-foo", &[], &["x-foo.list"], &[]);
    let m = Arc::make_mut(&mut x.manifest);
    (m.version, m.contract, m.author) = ("0.4.1".into(), Some(1), Some("a".into()));
    let c = cx_on(FakeNdms::start(KN1810).await, None, vec![(x, me())]).await;
    assert_eq!(c.call("POST", "/ready", "x-foo", json!({"version": "0.0.0", "contract": 1})).await, (204, Value::Null));
    let (s, v) = c.call("POST", "/ready", "x-foo", json!({"version": "0.4.1", "contract": 2})).await;
    assert_eq!((s, err(&v), v["message"].as_str()), (409, "version_mismatch", Some("контракт модуля 2, ядра 1")), "{v}");
    assert_eq!(c.call("POST", "/events", "x-foo", json!({"resource": "x-foo.list", "reason": "r"})).await.0, 204);
}

// Ручка чтения у соседа подключена. Мутация: маршрут не подключён.
#[tokio::test]
async fn coresock_shared_read_needs_reads() {
    let x = cx().await;
    let e = x.core("hello").shared::<Value>("other.x").await.unwrap_err();
    assert!(matches!(&e, CoreError::Api { status, body } if *status == 403 && body.code == "capability_missing"), "{e:?}");
    assert_eq!(x.call("POST", "/shared/other.x", "hello", Value::Null).await.0, 405);
}
