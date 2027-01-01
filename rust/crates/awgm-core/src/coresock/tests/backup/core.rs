//! Часть ядра в резервной копии: выдача, проверка, восстановление и отказы; отказы разбора — и у частей компонентов.

use super::*;
use crate::auth::session::{Method, Who};
use awgm_proto::backup::ARCHIVE_MAX;

const CORE: &str = "/backup/core";
const CHECK: &str = "/backup/core/check";
const UP: &str = "t-aaaaaa";

/// Годный ключ с меткой.
fn marked() -> String {
    format!("{MARK}{}=", "A".repeat(33))
}

/// С работающим туннелем `UP`, который роутер удалять отказывается.
async fn stuck() -> Cx {
    let f = FakeNdms::start(KN1810).await;
    let seed = {
        let d = TmpDir::new("seed");
        let w = crate::tunnel::world::test_world(&f, &d).await.0;
        crate::tunnel::world::test_up(&w, &f, UP).await;
        serde_json::from_slice(&std::fs::read(d.join("core.json")).unwrap()).unwrap()
    };
    f.rule("\"no\":true", Reply::Status("interface is busy"));
    cx_seeded(f, Some(seed)).await
}

impl Cx {
    /// Слот занят; возврат — часть ядра с правкой.
    async fn core_part(&self, f: impl FnOnce(&mut Value)) -> Value {
        assert_eq!(self.call("POST", PATH, "backup", restore()).await.0, 200);
        let (s, mut v) = self.call("GET", CORE, "backup", Value::Null).await;
        assert_eq!(s, 200, "{v}");
        f(&mut v);
        v
    }

    async fn free(&self) {
        assert_eq!(self.call("DELETE", PATH, "backup", Value::Null).await.0, 204);
    }

    async fn tunnel(&self, name: &str) -> String {
        let (s, v) = self.api("POST", "/api/tunnels", create_body(name)).await;
        assert_eq!(s, 201, "{v}");
        serde_json::from_str::<Value>(&v).unwrap()["id"].as_str().unwrap().to_owned()
    }
}

/// Код отказа и текст.
fn refused((s, v): (u16, Value), want: (u16, &str)) -> String {
    assert_eq!((s, err(&v)), want, "{v}");
    v["message"].as_str().unwrap().to_owned()
}

// B1, B2. Мутация: выдавать `core.json` целиком → `owned`, `apiKeyHash` в части, красный.
#[tokio::test]
async fn core_part_is_without_core_state() {
    let c = cx_backup().await;
    let id = c.tunnel("Финляндия").await;
    c.app.access.issue_key().await.unwrap();
    let v = c.core_part(|_| {}).await;
    let (t, text) = (&v["tunnels"][&id], v.to_string());
    assert_eq!((&v["schema"], &t["name"], &t["interface"]["privateKey"]), (&json!(1), &json!("Финляндия"), &json!(PRIV)));
    assert!(!text.contains("owned") && !text.contains("apiKeyHash") && !text.contains("listen"), "{text}");
}

// Мутации: ручка не смотрит слот; берёт чужой; `stopping` не проверяется → красный.
#[tokio::test]
async fn core_put_needs_slot() {
    let c = cx_backup().await;
    let v = c.core_part(|v| v["settings"]["auth"]["sessionTtlHours"] = json!(48)).await;
    c.free().await;
    let before = c.w.store.get();
    let all = async |who: &str, want: (u16, &str), why: &str| {
        for (method, path) in [("GET", CORE), ("PUT", CORE), ("GET", "/backup/modules/aa"), ("PUT", "/backup/modules/aa")] {
            let text = refused(c.call(method, path, who, v.clone()).await, want);
            assert!(text.contains(why), "{method} {path}: {text}");
        }
        assert!(c.w.store.get() == before);
    };
    all("backup", (409, "conflict"), "слот не занят").await;
    // Проверке слот не нужен.
    assert_eq!(c.call("POST", CHECK, "backup", v.clone()).await.0, 200);
    c.core_part(|_| {}).await;
    all("zz", (409, "conflict"), "слот не занят").await;
    let _stop = c.app.installer.clone().shutdown();
    all("backup", (503, "unavailable"), "ядро останавливается").await;
}

// B12. Мутации: `check` пишет; `PUT` не сверяет `deletes`; негодная запись — 500 → красный.
#[tokio::test]
async fn core_check_and_refusals_change_nothing() {
    let c = cx_backup().await;
    let id = c.tunnel("Финляндия").await;
    let v = c.core_part(|v| {
        let mut t = v["tunnels"][&id].clone();
        t["name"] = json!("Новый");
        v["tunnels"] = json!({"t-bbbbbb": t});
    })
    .await;
    let before = c.disk();
    let deletes = json!([{"id": id, "name": "Финляндия"}]);
    assert_eq!(c.call("POST", CHECK, "backup", v.clone()).await, (200, json!({"tunnels": 1, "deletes": deletes, "restarts": []})));

    // Удалить пришлось бы не то, с чем согласились; нынешний список — в ответе.
    for q in ["", "?deletes=", "?deletes=t-cccccc"] {
        let r = c.call("PUT", &format!("{CORE}{q}"), "backup", v.clone()).await;
        assert_eq!(r.1["details"], json!({"deletes": deletes}));
        refused(r, (409, "conflict"));
    }
    refused(c.call("PUT", &format!("{CORE}?deletes=x"), "backup", v.clone()).await, (400, "invalid_body"));
    let mut odd = v;
    odd["tunnels"]["t-bbbbbb"]["interface"]["mtu"] = json!(9000);
    for (method, path) in [("POST", CHECK.to_owned()), ("PUT", format!("{CORE}?deletes={id}"))] {
        let text = refused(c.call(method, &path, "backup", odd.clone()).await, (400, "invalid_body"));
        assert!(text.contains("«Новый»: mtu"), "{text}");
    }
    assert_eq!(c.disk(), before);
}

/// Все ручки, которым шлют часть.
const BODIES: [(&str, &str); 4] = [("POST", CHECK), ("PUT", CORE), ("POST", "/backup/modules/aa/check"), ("PUT", "/backup/modules/aa")];

// Мутация: предел тела — общий для `core.sock` → 3 МиБ дают 413, красный.
#[tokio::test]
async fn body_over_4mib_is_413() {
    let c = cx_backup().await;
    c.core_part(|_| {}).await;
    for (method, path) in BODIES {
        for (pad, want) in [(3 << 20, (400, "invalid_body")), (ARCHIVE_MAX, (413, "body_too_large"))] {
            let (s, text) = c.raw(method, path, Some("backup"), &format!("{}[]", " ".repeat(pad))).await;
            refused((s, serde_json::from_str(&text).unwrap()), want);
        }
    }
}

// B7. Мутации: в ответе — текст serde; место или поле теряются → красный.
#[tokio::test]
async fn part_refusal_names_place() {
    let c = cx_backup().await;
    c.core_part(|_| {}).await;
    for (method, path) in BODIES {
        let core = path.starts_with(CORE);
        let (head, column) = if core { ("\"schema\":1,", 24) } else { ("", 13) };
        let (s, text) = c.raw(method, path, Some("backup"), &format!("{{{head}\"bogusField\":\"{MARK}\"}}")).await;
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["details"], json!({"at": {"line": 1, "column": column}, "field": "bogusField"}), "{path}");
        assert_eq!(refused((s, v), (400, "invalid_body")), format!("копия не читается: строка 1, столбец {column}, незнакомое поле «bogusField»"));
        let (_, text) = c.raw(method, path, Some("backup"), &format!("{{\"schema\":\"{MARK}\",\"version\":\"\"}}")).await;
        let v: Value = serde_json::from_str(&text).unwrap();
        assert!(v["details"]["at"]["line"] == 1 && v["details"].get("field").is_none() && !text.contains(MARK), "{text}");
    }
    // Дело не в разборе — места нет.
    for (body, why) in [(json!({"schema": 2}), "копия из более новой версии AWG Manager"), (json!({"schema": 0}), "копия из версии, которую это ядро не читает")] {
        let r = c.call("PUT", CORE, "backup", body).await;
        assert!(r.1.get("details").is_none(), "{}", r.1);
        assert_eq!(refused(r, (400, "invalid_body")), why);
    }
}

// Мутации: нет инвалидаций; срок сессии не применён → красный.
#[tokio::test]
async fn core_put_applies_and_tells() {
    let c = cx_backup().await;
    let id = c.tunnel("Финляндия").await;
    let v = c.core_part(|v| {
        v["tunnels"][&id]["name"] = json!("Новое");
        v["settings"] = json!({"auth": {"sessionTtlHours": 1}, "checks": {"url": "http://b/"}});
    })
    .await;
    let sessions = &c.app.access.auth.sessions;
    let session = sessions.create(Who { login: "admin".into(), method: Method::Router }, None);
    let mut tap = c.w.bus.tap();
    assert_eq!(c.call("PUT", CORE, "backup", v.clone()).await, (204, Value::Null));
    let restored: Vec<_> = std::iter::from_fn(|| tap.try_recv().ok())
        .filter_map(|e| if let Event::Invalidated { resource, reason } = &*e { (reason == "restored").then(|| resource.as_str().to_owned()) } else { None })
        .collect();
    assert_eq!(restored, ["tunnels", "settings", "module-tunnels"]);
    assert_eq!(serde_json::to_value(c.w.store.get().backup()).unwrap(), v);
    // Новый срок действует и на открытые сессии.
    assert!(sessions.peek(&session).is_some());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(2 * 3600)).await;
    assert!(sessions.peek(&session).is_none());
}

// Соединение оборвано сразу: восстановление идёт до конца и держит слот. Мутация: тело не в своей задаче → красный.
#[tokio::test]
async fn core_put_outlives_its_caller() {
    let mut x = holding(BackupKind::Restore).await;
    let mut v = serde_json::to_value(x.w.store.get().backup()).unwrap();
    v["settings"]["auth"]["sessionTtlHours"] = json!(48);
    {
        let mut put = Box::pin(x.ask("PUT", CORE, &v));
        assert!(put.as_mut().poll(&mut Context::from_waker(std::task::Waker::noop())).is_pending());
    }
    x.free();
    assert!(matches!(reserve(&x.a), Err(Refused::Busy)));
    x.drain();
    x.released().await;
    assert_eq!(x.w.store.get().settings.auth.session_ttl_hours, 48);
    x.a.modules.clone().shutdown().await;
}

// B7, B13. Мутации: отказ — с записью из копии → метка в ответе; без строки в журнале → красный.
#[tokio::test(start_paused = true)]
async fn refused_delete_is_reported_without_keys() {
    let c = stuck().await;
    let v = c.core_part(|v| {
        let mut t = v["tunnels"][UP].clone();
        (t["interface"]["privateKey"], t["peer"]["presharedKey"]) = (json!(marked()), json!(marked()));
        v["tunnels"] = json!({"t-zzzzzz": t});
        v["settings"]["auth"]["sessionTtlHours"] = json!(48);
    })
    .await;
    crate::log::take_lines();
    let before = c.w.store.get().backup();
    let r = c.call("PUT", &format!("{CORE}?deletes={UP}"), "backup", v).await;
    let log = crate::log::take_lines();
    assert!(log.iter().any(|l| l.starts_with("E ") && l.contains("«tun» не удалён")), "{log:?}");
    for out in [r.1.to_string(), log.concat()] {
        assert!(!out.contains(MARK), "{out}");
    }
    assert!(refused(r, (500, "internal")).starts_with("туннель «tun» не удалён: "));
    assert!(c.w.store.get().backup() == before);
}
