//! Резервная копия: выгрузка, проверка, восстановление и их отказы.

mod modules;

use super::*;
use crate::backup::ARCHIVE_MAX;
use crate::module::disk::empty_catalog;
use crate::testutil::Reply;
use awgm_devkit::soon;

/// Годный ключ с меткой.
const MARK: &str = "S3CRETMARK";

fn marked() -> String {
    format!("{MARK}{}=", "A".repeat(33))
}

/// Ядро с настоящим установщиком: слот операций — у него.
struct Bx {
    x: Hx,
    a: App,
    tap: mpsc::UnboundedReceiver<Arc<Event>>,
}

async fn bx_of(x: Hx, mods: Vec<Found>) -> Bx {
    let a = x.core(Registry::new(mods).unwrap());
    let cfg = install::Cfg { modules: x.d.join("mods"), ndm: x.d.join("ndm"), data: x.d.join("data"), catalog: Arc::new(empty_catalog()), fetch: x.d.join("awgm-fetch"), space: |_| None };
    let ctx = install::Ctx { cfg, modules: a.modules.clone(), exclusive: a.exclusive.clone(), ports: a.ports.clone(), publications: a.publications.clone(), guests: a.guests.clone(), unrestored: a.backup.unrestored().clone(), ndms: x.w.ndms.clone(), bus: x.w.bus.clone(), via: Some(crate::update::Via(x.t.clone())) };
    let a = App { installer: install::spawn(ctx, x.t.wan_ups()), ..a };
    let tap = x.w.bus.tap();
    Bx { x: Hx { app: router(a.clone()), ..x }, a, tap }
}

async fn bx() -> Bx {
    bx_of(hx().await, Vec::new()).await
}

/// С работающим туннелем `UP`, который роутер удалять отказывается.
async fn stuck() -> Bx {
    let p = Arc::new(FakeProbe::default());
    bx_of(hx_prep(Some(&p), |f, _| f.rule("\"no\":true", Reply::Status("interface is busy"))).await, Vec::new()).await
}

fn told(e: &Event) -> Option<(String, String)> {
    match e {
        Event::Invalidated { resource, reason } => Some((resource.as_str().to_owned(), reason.clone())),
        Event::Core(CoreEvent::ModuleChanged { name, state }) => Some((name.to_string(), format!("{state:?}"))),
        _ => None,
    }
}

impl Bx {
    /// Копия нынешнего с правкой.
    async fn archive(&self, f: impl FnOnce(&mut Value)) -> Value {
        let (s, mut v) = self.x.call("POST", "/api/backup/export", None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        f(&mut v);
        v
    }

    async fn restore(&self, v: &Value, deletes: &str) -> (StatusCode, Value) {
        self.x.call("POST", &format!("/api/backup/restore{deletes}"), Some(v.clone())).await
    }

    async fn view(&self) -> Value {
        self.x.call("GET", "/api/backup", None).await.1
    }

    /// События до конца операции.
    async fn finished(&mut self) -> Vec<(String, String)> {
        let mut seen = Vec::new();
        soon(async {
            while seen.last() != Some(&("backup".to_owned(), "finished".to_owned())) {
                seen.extend(told(&self.tap.recv().await.unwrap()));
            }
        })
        .await;
        seen
    }

    fn slot(&self) -> (bool, u64) {
        let v = self.a.installer.view();
        (v.operation.is_some(), v.id)
    }

    fn drain(&mut self) {
        while self.tap.try_recv().is_ok() {}
    }
}

/// Компонент, которого на роутере нет.
fn absent() -> Value {
    json!({"ff": {"version": "9", "schema": 1, "title": {"ru": "Ф", "en": "F"}}})
}

fn refused(r: (StatusCode, Value), status: StatusCode, code: &str) -> String {
    assert_eq!((r.0, &r.1["code"]), (status, &json!(code)), "{}", r.1);
    r.1["message"].as_str().unwrap().to_owned()
}

// B1, B2. Мутация: выгружать `core.json` целиком → `owned`, `apiKeyHash` в архиве, красный.
#[tokio::test]
async fn export_is_a_download_without_core_state() {
    let b = bx().await;
    let id = b.x.create("Финляндия", json!("auto")).await;
    b.x.access.issue_key().await.unwrap();
    let req = Request::builder().method("POST").uri("/api/backup/export").extension(Entry::Public).body(Body::empty()).unwrap();
    let r = b.x.app.clone().oneshot(req).await.unwrap();
    let head = |n: &str| r.headers()[n].to_str().unwrap().to_owned();
    let (kind, name, cache) = (head("content-type"), head("content-disposition"), head("cache-control"));
    let (s, text) = status_text(r).await;
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!((s, &*kind, &*cache), (StatusCode::OK, "application/json", "no-store"));
    assert_eq!(name, format!("attachment; filename=\"awgm-backup-{}.json\"", v["exportedAt"]));
    assert_eq!((&v["type"], &v["version"], &v["coreVersion"], &v["modules"]), (&json!("awgm-backup"), &json!(1), &json!(crate::VERSION), &json!({})));
    let t = &v["core"]["tunnels"][&id];
    assert_eq!((&t["name"], &t["interface"]["privateKey"]), (&json!("Финляндия"), &json!(PRIV)));
    assert!(!text.contains("owned") && !text.contains("apiKeyHash") && !text.contains("listen"), "{text}");
    assert!(!b.slot().0);
    assert_eq!(b.view().await, json!({"operation": null, "last": null}));
}

// Мутация: `export` или `restore` без слота → красный.
#[tokio::test]
async fn backup_needs_the_slot() {
    let b = bx().await;
    let v = b.archive(|v| v["core"]["settings"]["auth"]["sessionTtlHours"] = json!(48)).await;
    let before = b.x.w.store.get();
    let slot = b.a.installer.reserve("install").unwrap();
    for path in ["export", "restore"] {
        let r = b.x.call("POST", &format!("/api/backup/{path}"), Some(v.clone())).await;
        assert_eq!(refused(r, StatusCode::CONFLICT, "conflict"), "идёт другая операция");
    }
    // Проверке слот не нужен.
    assert_eq!(b.x.call("POST", "/api/backup/check", Some(v.clone())).await.0, StatusCode::OK);
    drop(slot);
    assert_eq!(b.x.w.store.get(), before);
    b.archive(|_| {}).await;

    b.a.installer.clone().shutdown().await;
    for path in ["export", "restore"] {
        let r = b.x.call("POST", &format!("/api/backup/{path}"), Some(v.clone())).await;
        assert_eq!(refused(r, StatusCode::SERVICE_UNAVAILABLE, "unavailable"), "ядро останавливается");
    }
}

// B12. Мутации: `check` пишет → красный; слот занят до проверки архива → `id` вырос, красный.
#[tokio::test]
async fn check_and_refusals_change_nothing() {
    let b = bx().await;
    let id = b.x.create("Финляндия", json!("auto")).await;
    let v = b.archive(|v| {
        let mut t = v["core"]["tunnels"][&id].clone();
        t["name"] = json!("Новый");
        v["core"]["tunnels"] = json!({"t-aaaaaa": t});
        v["exportedAt"] = json!(5);
    })
    .await;
    let (before, slot) = (b.x.disk(), b.slot());
    let deletes = json!([{"id": id, "name": "Финляндия"}]);
    let want = json!({"exportedAt": 5, "coreVersion": crate::VERSION, "tunnels": 1, "deletes": deletes, "restarts": [], "modules": []});
    assert_eq!(b.x.call("POST", "/api/backup/check", Some(v.clone())).await, (StatusCode::OK, want));

    // Удалить пришлось бы не то, с чем согласились; нынешний список — в ответе.
    for q in ["", "?deletes=", "?deletes=t-bbbbbb"] {
        let r = b.restore(&v, q).await;
        assert_eq!(r.1["details"], json!({"deletes": deletes}));
        refused(r, StatusCode::CONFLICT, "conflict");
    }
    refused(b.restore(&v, "?deletes=x").await, StatusCode::BAD_REQUEST, "invalid_body");
    let long = " ".repeat(ARCHIVE_MAX + 1);
    for path in ["check", "restore"] {
        for (body, status, code) in [("{}", StatusCode::BAD_REQUEST, "invalid_body"), (&long, StatusCode::PAYLOAD_TOO_LARGE, "body_too_large")] {
            refused(b.x.call_raw(path, body).await, status, code);
        }
    }
    assert_eq!((b.x.disk(), b.slot()), (before, slot));
    assert_eq!(b.view().await, json!({"operation": null, "last": null}));
}

impl Hx {
    async fn call_raw(&self, path: &str, body: &str) -> (StatusCode, Value) {
        let (s, text) = self.raw("POST", &format!("/api/backup/{path}"), body).await;
        (s, serde_json::from_str(&text).unwrap())
    }
}

// Мутации: `last` не пишется; нет инвалидаций; срок сессии не применён → красный.
#[tokio::test]
async fn restore_applies_and_reports() {
    let mut b = bx().await;
    b.x.create("Финляндия", json!("auto")).await;
    let v = b.archive(|v| {
        let t = v["core"]["tunnels"].as_object_mut().unwrap().values_mut().next().unwrap();
        t["name"] = json!("Новое");
        v["core"]["settings"] = json!({"auth": {"sessionTtlHours": 1}, "checks": {"url": "http://b/"}});
        v["exportedAt"] = json!(5);
    })
    .await;
    let session = b.x.access.auth.sessions.create(Who { login: "admin".into(), method: Method::Router }, None);
    b.drain();
    // Задача ещё не шла: видно начало. Второе восстановление — отказ.
    let body = v.to_string();
    assert!(b.a.backup.restore(b.a.clone(), body.as_bytes(), Default::default()).is_ok());
    let core = |state: &str| json!([{"id": "core", "state": state}]);
    assert_eq!(serde_json::to_value(b.a.backup.view()).unwrap(), json!({"operation": {"kind": "restore", "parts": core("pending")}, "last": null}));
    let op = b.a.installer.view().operation;
    assert_eq!(op, Some((None, "restore")));
    assert!(b.a.backup.restore(b.a.clone(), body.as_bytes(), Default::default()).is_err());

    let mut seen = b.finished().await;
    seen.retain(|(k, why)| k != "tunnels" || why == "restored");
    let e = |k: &str, why: &str| (k.to_owned(), why.to_owned());
    for want in [e("backup", "started"), e("backup", "step"), e("tunnels", "restored"), e("settings", "restored"), e("module-tunnels", "restored"), e("modules", "restore"), e("modules", "finished")] {
        assert!(seen.contains(&want), "{want:?}: {seen:?}");
    }
    let now = b.view().await;
    assert!(now["last"]["finishedAt"].as_u64().is_some_and(|t| t > 5), "{now}");
    assert_eq!((&now["operation"], &now["last"]["exportedAt"], &now["last"]["parts"]), (&Value::Null, &json!(5), &core("restored")));
    assert_eq!(serde_json::to_value(b.x.w.store.get().backup()).unwrap(), v["core"]);
    assert!(!b.slot().0 && b.x.access.auth.sessions.peek(&session).is_some());
    // Новый срок действует и на открытые сессии.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(2 * 3600)).await;
    assert!(b.x.access.auth.sessions.peek(&session).is_none());
}

// B7, B13. Мутация: запись архива — в тексте отказа → метка в ответе, красный.
#[tokio::test(start_paused = true)]
async fn refused_delete_is_reported_without_keys() {
    let mut b = stuck().await;
    let v = b.archive(|v| {
        let mut t = v["core"]["tunnels"][UP].clone();
        (t["interface"]["privateKey"], t["peer"]["presharedKey"]) = (json!(marked()), json!(marked()));
        v["core"]["tunnels"] = json!({"t-zzzzzz": t});
        v["core"]["settings"]["auth"]["sessionTtlHours"] = json!(48);
        v["modules"] = absent();
    })
    .await;
    crate::log::take_lines();
    b.drain();
    let before = b.x.w.store.get().backup();
    assert_eq!(b.restore(&v, &format!("?deletes={UP}")).await, (StatusCode::ACCEPTED, Value::Null));
    let seen = b.finished().await;
    let text = b.view().await;
    let part = &text["last"]["parts"][0];
    assert_eq!((&part["state"], &part["reason"]["code"]), (&json!("failed"), &json!("tunnels_failed")), "{text}");
    assert!(part["reason"]["message"].as_str().unwrap().starts_with("туннель «tun» не удалён: "), "{text}");
    // Без туннелей копии компоненты не начаты. Мутация: продолжать → `not_installed`, красный.
    let part = &text["last"]["parts"][1];
    assert_eq!((&part["id"], &part["state"], &part["reason"]["code"]), (&json!("ff"), &json!("skipped"), &json!("tunnels_failed")), "{text}");
    assert!(b.x.w.store.get().backup() == before && !b.slot().0);
    let log = crate::log::take_lines();
    assert!(log.iter().any(|l| l.starts_with("E ") && l.contains("«tun» не удалён")), "{log:?}");
    for out in [text.to_string(), log.concat(), format!("{seen:?}")] {
        assert!(!out.contains(MARK), "{out}");
    }
}

// Обрыв клиента: сборка доходит до конца и освобождает слот. Мутация: тело не в `detached` → готово сразу, красный.
#[tokio::test]
async fn dropped_export_frees_the_slot() {
    let mut b = bx().await;
    b.drain();
    {
        let mut export = Box::pin(b.a.backup.export(b.a.clone()));
        assert!(export.as_mut().poll(&mut Context::from_waker(std::task::Waker::noop())).is_pending());
    }
    let busy = json!({"operation": {"kind": "export", "parts": []}, "last": null});
    assert_eq!((b.slot().0, serde_json::to_value(b.a.backup.view()).unwrap()), (true, busy));
    b.finished().await;
    assert_eq!((b.slot().0, b.view().await["operation"].clone()), (false, Value::Null));
}

// Итог живёт до следующего восстановления; чужая операция и выгрузка его не трогают. Ядро останавливается — часть
// не начата. Мутации: `stopping` не проверяется; `last` снимает `Drop` → красный.
#[tokio::test]
async fn last_restore_stays_until_next() {
    let mut b = bx().await;
    let mut v = b.archive(|v| v["exportedAt"] = json!(5)).await;
    b.drain();
    assert_eq!(b.restore(&v, "").await.0, StatusCode::ACCEPTED);
    b.finished().await;
    drop(b.a.installer.reserve("install").unwrap());
    b.archive(|_| {}).await;
    assert_eq!(b.view().await["last"]["exportedAt"], 5);

    b.drain();
    v["exportedAt"] = json!(6);
    v["core"]["settings"]["auth"]["sessionTtlHours"] = json!(48);
    v["modules"] = absent();
    assert!(b.a.backup.restore(b.a.clone(), v.to_string().as_bytes(), Default::default()).is_ok());
    // Остановка запрошена раньше, чем задача дошла до части.
    let stop = b.a.installer.clone().shutdown();
    b.finished().await;
    soon(stop).await;
    let last = &b.view().await["last"];
    let why = json!({"code": "stopping", "message": "ядро останавливается"});
    let parts = json!([{"id": "core", "state": "skipped", "reason": why}, {"id": "ff", "title": {"ru": "Ф", "en": "F"}, "state": "skipped", "reason": why}]);
    assert_eq!((&last["exportedAt"], &last["parts"]), (&json!(6), &parts));
    assert_eq!(b.x.w.store.get().settings.auth.session_ttl_hours, 24);
}
