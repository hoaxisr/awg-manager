//! `/backup/*`. Здесь — слот: занятие, освобождение и конец процесса компонента; части — в своих файлах.

mod core;
mod files;
mod modules;

use super::*;
use crate::grant::{Backup, manifest};
use crate::module::install::{Refused, Reserved};
use crate::module::{Found, test_module};
use crate::testutil::{access, app_on, installer, lines};
use awgm_proto::backup::BackupKind;
use awgm_proto::manifest::Capability;

/// Метка секрета.
const MARK: &str = "S3CRETMARK";

const PATH: &str = "/backup/slot";

/// Компонент `backup` с настоящим установщиком; `zz` — с тем же правом.
async fn cx_backup() -> Cx {
    cx_seeded(FakeNdms::start(KN1810).await, None).await
}

async fn cx_seeded(f: FakeNdms, seed: Option<Value>) -> Cx {
    let mods = [("backup", &["backup"][..]), ("aa", &[]), ("bb", &["policies"]), ("zz", &["backup"])];
    let mods = mods.map(|(n, caps)| (installed(n, caps, &[], &[]), me())).into();
    cx_app(f, seed, mods, |a, w, d| App { installer: installer(&a, w, d, |_| None), ..a }).await
}

fn reserve(a: &App) -> Result<Reserved, Refused> {
    a.installer.reserve("core")
}

/// Строки об операции, прерванной концом процесса; прочие забыты.
fn cut() -> Vec<String> {
    lines("E ").into_iter().filter(|l| l.contains("прервано")).collect()
}

fn restore() -> Value {
    json!({"kind": "restore"})
}

// Мутация: вид операции не из запроса → красный.
#[tokio::test]
async fn slot_is_one_for_installer_and_backup() {
    let c = cx_backup().await;
    let (s, v) = c.call("POST", PATH, "backup", json!({"kind": "sync"})).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"));
    let core = reserve(&c.app).unwrap();
    let (s, v) = c.call("POST", PATH, "backup", restore()).await;
    assert_eq!((s, err(&v)), (409, "conflict"));
    drop(core);
    for kind in ["backup", "restore"] {
        c.call("DELETE", PATH, "backup", json!({})).await;
        assert_eq!(c.call("POST", PATH, "backup", json!({"kind": kind})).await.0, 200);
        assert_eq!(c.app.installer.view().operation, Some((None, kind)));
    }
    assert!(matches!(reserve(&c.app), Err(Refused::Busy)));
    for who in ["backup", "zz"] {
        let (s, v) = c.call("POST", PATH, who, json!({"kind": "backup"})).await;
        assert_eq!((s, err(&v)), (409, "conflict"), "{who}");
    }
}

// Мутация: вызвавший в списке → красный.
#[tokio::test]
async fn slot_lists_disk_modules_without_caller() {
    let c = cx_backup().await;
    assert_eq!(c.call("POST", PATH, "backup", restore()).await, (200, json!({"modules": ["aa", "bb", "zz"]})));
}

// Мутации: `free` не сверяет вызвавшего; вытесненная привязка снимает чужую запись → красный.
#[tokio::test]
async fn slot_freed_only_by_its_holder() {
    let c = cx_backup().await;
    let free = async |who: &str| assert_eq!(c.call("DELETE", PATH, who, Value::Null).await, (204, Value::Null), "{who}");
    free("backup").await;
    for _ in 0..2 {
        assert_eq!(c.call("POST", PATH, "backup", restore()).await.0, 200);
        free("zz").await;
        assert!(matches!(reserve(&c.app), Err(Refused::Busy)));
        free("backup").await;
        drop(reserve(&c.app).unwrap());
    }
    assert_eq!(cut(), Vec::<String>::new());
}

// Мутации: `catalog_only` всегда `false`; `from_manifest` его не смотрит; ручка без `Granted` → красный.
#[tokio::test]
async fn third_party_gets_no_backup_right() {
    let mods = vec![(installed("x-foo", &["backup"], &[], &[]), me()), (installed("aa", &["policies"], &[], &[]), me())];
    let c = cx_on(FakeNdms::start(KN1810).await, None, mods).await;
    for who in ["x-foo", "aa"] {
        let parts = ["core", "modules/bb"].into_iter().flat_map(|p| [("GET", p.to_owned()), ("PUT", p.to_owned()), ("POST", format!("{p}/check"))]);
        for (method, path) in [("POST", "slot".to_owned()), ("DELETE", "slot".to_owned())].into_iter().chain(parts) {
            let (s, v) = c.call(method, &format!("/backup/{path}"), who, restore()).await;
            assert_eq!((s, err(&v), &v["details"]["capability"]), (403, "capability_missing", &json!("backup")), "{who} {method} {path}");
        }
    }
    let mut m = manifest(&["backup"]);
    assert!(Granted::<Backup>::from_manifest(&m).is_some());
    m.name = "x-foo".parse().unwrap();
    assert!(Granted::<Backup>::from_manifest(&m).is_none());
}

/// Ядро с настоящим установщиком и живыми компонентами; запросы — от процесса `backup`.
struct Bx {
    a: App,
    who: Caller,
    r: Router,
    tap: mpsc::UnboundedReceiver<Arc<Event>>,
    w: World,
    d: TmpDir,
    _hooks: mpsc::Sender<Hook>,
    _f: FakeNdms,
}

/// `seed` — `core.json` до старта, `mods` — компоненты рядом с `backup`.
async fn bx(seed: Option<Value>, mods: impl FnOnce(&TmpDir) -> Vec<Found>) -> Bx {
    let (f, d) = (FakeNdms::start(KN1810).await, TmpDir::new("csbackup"));
    let (w, hooks, t) = tunnels_on(&f, &d, seed).await;
    let mut tap = w.bus.tap();
    let mut me = test_module(&d.join("mods"), "backup", "exec sleep 1000");
    Arc::make_mut(&mut me.manifest).capabilities = vec![Capability::Backup];
    let manifest = me.manifest.clone();
    let reg = Registry::new([Found::Ok(me)].into_iter().chain(mods(&d)).collect()).unwrap();
    let a = app_on(&w, &d, t, reg, access(&w, &d));
    let a = App { installer: installer(&a, &w, &d, |_| None), ..a };
    within(async { while a.modules.pid("backup").is_none() { tap.recv().await.unwrap(); } }).await;
    let who = Caller { name: manifest.name.clone(), pid: a.modules.pid("backup").unwrap(), manifest };
    Bx { r: router(served(&a, &w)), a, who, tap, w, d, _hooks: hooks, _f: f }
}

/// Слот занят, других компонентов нет.
async fn holding(kind: BackupKind) -> Bx {
    let x = bx(None, |_| Vec::new()).await;
    assert_eq!(x.hold(kind), Vec::new());
    cut();
    x
}

impl Bx {
    fn hold(&self, kind: BackupKind) -> Vec<ModuleName> {
        self.a.backup.slot().hold(&self.a, &self.who, kind).unwrap()
    }

    fn free(&self) {
        self.a.backup.slot().free(&self.who);
    }

    fn drain(&mut self) {
        while self.tap.try_recv().is_ok() {}
    }

    /// Работа кончилась, и слот отдан.
    async fn released(&mut self) {
        within(async { while !matches!(&*self.tap.recv().await.unwrap(), Event::Invalidated { reason, .. } if reason == "finished") {} }).await;
        drop(reserve(&self.a).unwrap());
    }

    /// Человек нажал «Остановить»; возврат — процесс подобран.
    async fn stop(&self) {
        self.a.modules.stop("backup").await.unwrap();
    }

    fn ask(&self, method: &str, path: &str, body: &Value) -> impl Future<Output = (u16, Value)> + Send + use<> {
        let req = Request::builder().method(method).uri(path).header(HEADER_MODULE, "backup").extension(ConnectInfo(Peer(Some(self.who.pid))));
        let asked = asked(self.r.clone(), req, if body.is_null() { String::new() } else { body.to_string() });
        async move {
            let (s, text) = asked.await;
            (s, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap() })
        }
    }
}

// Мутации: `reap` не забирает привязанное; конец процесса без строки → красный.
#[tokio::test]
async fn slot_freed_by_exit() {
    for (kind, what) in [(BackupKind::Restore, "восстановление из копии"), (BackupKind::Backup, "создание копии")] {
        let x = holding(kind).await;
        assert!(matches!(reserve(&x.a), Err(Refused::Busy)));
        x.stop().await;
        drop(reserve(&x.a).unwrap());
        assert_eq!(cut(), [format!("E {what} прервано: компонент backup завершился")]);
        x.a.modules.clone().shutdown().await;
    }
    let x = holding(BackupKind::Restore).await;
    x.free();
    x.stop().await;
    assert_eq!(cut(), Vec::<String>::new());
}

// Запрос прежнего процесса дошёл после его конца. Мутации: `until_exit` не сверяет pid; `by` его не сверяет → красный.
#[tokio::test]
async fn slot_is_not_for_a_gone_process() {
    let x = holding(BackupKind::Restore).await;
    let gone = Caller { name: x.who.name.clone(), pid: x.who.pid + 1, manifest: x.who.manifest.clone() };
    x.a.backup.slot().free(&gone);
    assert!(x.a.backup.slot().held(&x.who).is_some() && x.a.backup.slot().held(&gone).is_none());
    x.free();
    assert!(matches!(x.a.backup.slot().hold(&x.a, &gone, BackupKind::Restore), Err(Refused::Conflict(_))));
    drop(reserve(&x.a).unwrap());
    x.a.modules.clone().shutdown().await;
}
