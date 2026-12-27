//! Тесты ручек модулей и каталога.

use super::*;

// В9 + F3. Мутация: `reason`/`stderrTail` без проверки состояния или `start` у ждущего
// `requires.modules` → красный.
#[tokio::test]
async fn http_modules_list_shape() {
    let mut x = hx().await;
    let mut tap = x.w.bus.tap();
    let d = x.d.join("mods");
    let bad = test_module(&d, "aa", "echo 'E boom' >&2; exit 1");
    let waits = test_module(&d, "bb", "exit 0");
    let mut wm = Manifest::clone(&waits.manifest);
    wm.requires.modules = vec!["aa".parse().unwrap()];
    let waits = Installed { manifest: Arc::new(wm), ..waits };
    let cc = test_module(&d, "cc", "exec sleep 1000");
    let mut cm = Manifest::clone(&cc.manifest);
    cm.exclusive = Some(awgm_proto::manifest::Exclusive { group: "routing".into(), locks: vec![] });
    let cc = Installed { manifest: Arc::new(cm), ..cc };
    x.w.store.update(|c| {
        c.exclusive.insert("routing".into(), "cc".parse().unwrap());
        Ok::<(), ()>(())
    }).await.unwrap();
    let m = x.modules(vec![bad, waits, cc, test_module(&d, "dd", "exec sleep 1000")]);
    m.ready(&"cc".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    until(&mut tap, &m, "aa", ModuleState::Failed).await;
    let (s, v) = x.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::OK);
    let names: Vec<&str> = v.as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["aa", "bb", "cc", "dd"], "{v}");
    let (aa, bb, cc) = (&v[0], &v[1], &v[2]);
    assert_eq!((aa["state"].as_str(), aa["reason"].as_str()), (Some("failed"), Some("код 1")), "{aa}");
    assert_eq!(aa["stderrTail"], json!(["E boom"]), "{aa}");
    assert_eq!(aa["actions"], json!(["start", "reset", "uninstall"]));
    assert!(aa.get("waitingFor").is_none(), "{aa}");
    assert_eq!(bb["state"], "waiting", "{bb}");
    assert_eq!(bb["waitingFor"], json!({"kind": "module", "id": "aa"}));
    assert_eq!(bb["actions"], json!(["stop", "reset", "uninstall"]));
    assert_eq!(cc["state"], "running", "{cc}");
    assert_eq!(cc["actions"], json!(["stop", "uninstall"]));
    assert_eq!((&v[3]["state"], &v[3]["actions"]), (&json!("starting"), &json!(["stop", "uninstall"])));
    assert_eq!(cc["exclusive"], json!({"group": "routing", "holder": "cc"}));
    assert!(bb.get("exclusive").is_none(), "{bb}");
    for i in [bb, cc] {
        assert!(i.get("reason").is_none() && i.get("stderrTail").is_none(), "{i}");
    }
    assert!(cc.get("waitingFor").is_none(), "{cc}");
    for k in ["version", "title", "description", "menu", "ui"] {
        assert!(cc.get(k).is_some(), "{k}: {cc}");
    }
    assert_eq!((cc["version"].as_str(), &cc["title"], &cc["ui"]), (Some(crate::VERSION), &json!({"ru": "П", "en": "H"}), &json!({"routes": []})));
    m.shutdown().await;
}

// B14, В1. Мутация: `reset` у повреждённого (ручка ответила бы 409); `version` пустой строкой
// → красный.
#[tokio::test]
async fn http_modules_broken_row() {
    let mut x = hx().await;
    let cc = test_module(&x.d.join("mods"), "cc", "exec sleep 1000");
    let aa = Broken { name: "aa".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() };
    let m = x.registry(Registry::new(vec![Found::Ok(cc), Found::Broken(aa)]).unwrap());
    let (s, v) = x.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::OK);
    let none = json!({"ru": "", "en": ""});
    let want = json!({
        "name": "aa", "source": "catalog", "title": {"ru": "aa", "en": "aa"}, "description": none, "state": "failed",
        "reason": "файлы компонента повреждены: x", "stderrTail": [], "actions": ["uninstall"], "hookless": true, "menu": [], "ui": {"routes": []}
    });
    assert_eq!((&v[0], v[1].get("hookless")), (&want, None));
    assert_eq!((v[1]["name"].as_str(), v[1]["source"].as_str(), v[1]["version"].as_str()), (Some("cc"), Some("catalog"), Some(crate::VERSION)));
    let (s, v) = x.call("GET", "/api/m/aa/x", None).await;
    assert_eq!((s, v["details"]["state"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("failed")), "{v}");
    m.shutdown().await;
}

// Экран зовёт их компонентами. Мутация: «модуль» в любом из текстов → красный.
#[test]
fn module_refusals_say_component() {
    let n = || "aa".parse::<ModuleName>().unwrap();
    let of = |e| refused("aa", e).message;
    let (state, by) = (ModuleState::Running, "bb".parse().unwrap());
    for (got, want) in [
        (of(Refused::NotFound), "компонента aa нет"),
        (of(Refused::Busy), "идёт другая операция над компонентами"),
        (of(Refused::Installed(n())), "компонент aa уже установлен"),
        (of(Refused::Needed { name: n(), by }), "компонент aa нужен компоненту bb: снять его нельзя"),
        (of(Refused::Dependents(vec![n()])), "компонент aa нужен компонентам: aa"),
        (of(Refused::Closed), "компоненты остановлены"),
        (action_error("aa", ActionError::Conflict(state)).message, "компонент aa: действие не применимо в этом состоянии"),
    ] {
        assert_eq!(got, want);
    }
}

// B29. Мутации: архив не под `ARCH` не отсеян; `url` чужой архитектуры; `installed` всегда
// false или true → красный.
#[tokio::test]
async fn modules_catalog_lists_external_b29() {
    let mut x = hx().await;
    let other = if ARCH == "mipsel" { "mips" } else { "mipsel" };
    let ext = |name: &str, archs: Value| {
        json!({"name": name, "title": {"ru": "Т", "en": "T"}, "description": {"ru": "р", "en": "d"}, "group": "servers", "author": "Автор", "archives": archs})
    };
    let c = json!({"version": crate::VERSION, "modules": [], "external": [
        ext("x-aa", json!({ARCH: "https://h/aa?v=1", other: "https://h/other"})),
        ext("x-bb", json!({ARCH: "https://h/bb"})),
        ext("x-cc", json!({other: "https://h/cc"})),
    ]});
    x.catalog = Catalog::parse(c.to_string().as_bytes()).unwrap();
    let broken = Found::Broken(Broken { name: "x-aa".parse().unwrap(), version: None, reason: "x".into() });
    let m = x.registry(Registry::new(vec![broken]).unwrap());
    let (s, v) = x.call("GET", "/api/modules/catalog", None).await;
    assert_eq!(s, StatusCode::OK);
    let row = |name: &str, url: &str, installed: bool| {
        json!({"name": name, "title": {"ru": "Т", "en": "T"}, "description": {"ru": "р", "en": "d"}, "group": "servers", "author": "Автор", "url": url, "installed": installed})
    };
    assert_eq!(v["external"], json!([row("x-aa", "https://h/aa?v=1", true), row("x-bb", "https://h/bb", false)]));
    m.shutdown().await;
}

#[tokio::test]
async fn http_module_actions_status_codes() {
    let mut x = hx().await;
    let mut tap = x.w.bus.tap();
    let d = x.d.join("mods");
    let m = x.modules(vec![test_module(&d, "aa", "exit 1"), test_module(&d, "cc", "exec sleep 1000")]);
    m.ready(&"cc".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    until(&mut tap, &m, "aa", ModuleState::Failed).await;
    let data = x.d.join("data/aa.json");
    std::fs::write(&data, "{}").unwrap();
    let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    assert!(!data.exists());
    let (s, v) = x.call("POST", "/api/modules/aa/start", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (s, v) = x.call("POST", "/api/modules/cc/start", None).await;
    assert_eq!((s, v["code"].as_str(), v["details"]["state"].as_str()), (StatusCode::CONFLICT, Some("conflict"), Some("running")), "{v}");
    let (s, v) = x.call("POST", "/api/modules/cc/stop", None).await;
    assert_eq!((s, m.state("cc")), (StatusCode::NO_CONTENT, Some(ModuleState::Stopped)), "{v}");
    let (s, v) = x.call("POST", "/api/modules/cc/stop", None).await;
    assert_eq!((s, v["details"]["state"].as_str()), (StatusCode::CONFLICT, Some("stopped")), "{v}");
    let (s, v) = x.call("POST", "/api/modules/zz/reset", None).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{v}");
    m.shutdown().await;
}

// Мутации: сброс не снимает порты; снимает и у работающего; отказ роутера не останавливает → красный.
#[tokio::test]
async fn http_module_reset_closes_ports() {
    use crate::module::ports::{PortClaim, PortKey};
    let mut x = hx().await;
    let mut tap = x.w.bus.tap();
    let m = x.modules(vec![test_module(&x.d.join("mods"), "aa", "exec sleep 1000")]);
    let aa: ModuleName = "aa".parse().unwrap();
    m.ready(&aa, crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    until(&mut tap, &m, "aa", ModuleState::Running).await;
    let key: PortKey = "tcp/2053".parse().unwrap();
    let claim = PortClaim { module: aa.clone(), on: ["PPPoE0".to_owned()].into(), closed: Default::default(), off: false };
    x.w.store.update(move |c| { c.ports.insert(key, claim); Ok::<(), ()>(()) }).await.unwrap();
    x._f.acl(|l, _| l.push(awgm_devkit::port_line("USER", "aa", 2053)));
    let data = x.d.join("data/aa.json");
    std::fs::write(&data, "{}").unwrap();
    let left = |x: &Hx| (x._f.acl(|l, _| l.len()), x.w.store.get().ports.len(), data.exists());
    let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
    assert_eq!((s, v["details"]["state"].as_str(), left(&x)), (StatusCode::CONFLICT, Some("running"), (1, 1, true)), "{v}");
    m.stop("aa").await.unwrap();
    x._f.rule("access-list", crate::testutil::Reply::Status("boom"));
    let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
    assert_eq!((s, v["code"].as_str(), left(&x)), (StatusCode::BAD_GATEWAY, Some("ndms_rejected"), (1, 1, true)), "{v}");
    x._f.clear_rules();
    let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
    assert_eq!((s, left(&x)), (StatusCode::NO_CONTENT, (0, 0, false)), "{v}");
    m.shutdown().await;
}

// B9. Мутации: сброс не снимает публикации; снимает и у работающего; отказ роутера не останавливает → красный.
#[tokio::test]
async fn http_module_reset_removes_publications() {
    let mut x = hx().await;
    let mut tap = x.w.bus.tap();
    let m = x.modules(vec![test_module(&x.d.join("mods"), "aa", "exec sleep 1000")]);
    let aa: ModuleName = "aa".parse().unwrap();
    m.ready(&aa, crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    until(&mut tap, &m, "aa", ModuleState::Running).await;
    let p = json!({"owned": ["cloud"], "claims": {"cloud": {"aa": [{"pathPrefix": "/", "target": {"port": 8080}}]}}});
    let p: crate::module::publications::Published = serde_json::from_value(p).unwrap();
    x.w.store.update(move |c| { c.publications = p; Ok::<(), ()>(()) }).await.unwrap();
    x._f.proxies(|p| drop(p.insert("cloud".into(), json!({}))));
    let data = x.d.join("data/aa.json");
    std::fs::write(&data, "{}").unwrap();
    let left = |x: &Hx| (x._f.proxies(|p| p.len()), x.w.store.get().publications.claims.len(), data.exists());
    let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
    assert_eq!((s, v["details"]["state"].as_str(), left(&x)), (StatusCode::CONFLICT, Some("running"), (1, 1, true)), "{v}");
    m.stop("aa").await.unwrap();
    x._f.rule("proxy", crate::testutil::Reply::Status("boom"));
    let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
    assert_eq!((s, v["code"].as_str(), left(&x)), (StatusCode::BAD_GATEWAY, Some("ndms_rejected"), (1, 1, true)), "{v}");
    x._f.clear_rules();
    let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
    assert_eq!((s, left(&x)), (StatusCode::NO_CONTENT, (0, 0, false)), "{v}");
    m.shutdown().await;
}

#[tokio::test]
async fn http_module_action_closed_503() {
    let mut x = hx().await;
    let d = x.d.join("mods");
    let m = x.modules(vec![test_module(&d, "aa", "exit 0")]);
    m.shutdown().await;
    let (s, v) = x.call("POST", "/api/modules/aa/start", None).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("unavailable")), "{v}");
}
