//! `/backup/slot`: занятие, освобождение и конец процесса компонента.

use super::*;
use crate::grant::{Backup, manifest};
use crate::module::install::{Refused, Reserved};
use crate::module::test_module;
use crate::testutil::{access, app, installer, lines, modules_on};
use awgm_proto::backup::BackupKind;

const PATH: &str = "/backup/slot";

/// Компонент `backup` с настоящим установщиком; `zz` — с тем же правом.
async fn cx_backup() -> Cx {
    let mods = [("backup", &["backup"][..]), ("aa", &[]), ("bb", &["policies"]), ("zz", &["backup"])];
    let mods = mods.map(|(n, caps)| (installed(n, caps, &[], &[]), me())).into();
    cx_app(FakeNdms::start(KN1810).await, None, mods, |a, w, d| App { installer: installer(&a, w, d, |_| None), ..a }).await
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
        for (method, body) in [("POST", restore()), ("DELETE", Value::Null)] {
            let (s, v) = c.call(method, PATH, who, body).await;
            assert_eq!((s, err(&v), &v["details"]["capability"]), (403, "capability_missing", &json!("backup")), "{who} {method}");
        }
    }
    let mut m = manifest(&["backup"]);
    assert!(Granted::<Backup>::from_manifest(&m).is_some());
    m.name = "x-foo".parse().unwrap();
    assert!(Granted::<Backup>::from_manifest(&m).is_none());
}

/// Ядро с живым процессом `backup`, занявшим слот.
struct Live {
    a: App,
    who: Caller,
    _d: TmpDir,
    _hooks: mpsc::Sender<Hook>,
    _f: FakeNdms,
}

impl Live {
    async fn up(kind: BackupKind) -> Live {
        let (f, d) = (FakeNdms::start(KN1810).await, TmpDir::new("cslive"));
        let (w, hooks, t) = tunnels_on(&f, &d, None).await;
        let mut tap = w.bus.tap();
        let i = test_module(&d.join("mods"), "backup", "exec sleep 1000");
        let modules = modules_on(w.bus.clone(), &d, vec![i.clone()]);
        let starting = |e: &Event| matches!(e, Event::Core(CoreEvent::ModuleChanged { state: ModuleState::Starting, .. }));
        within(async { while !starting(&tap.recv().await.unwrap()) {} }).await;
        let a = app(&w, &d, t, modules, access(&w, &d));
        let a = App { installer: installer(&a, &w, &d, |_| None), ..a };
        let who = Caller { name: i.manifest.name.clone(), pid: a.modules.pid("backup").unwrap(), manifest: i.manifest };
        let x = Live { a, who, _d: d, _hooks: hooks, _f: f };
        assert_eq!(x.a.backup.slot().hold(&x.a, &x.who, kind), Ok(Vec::new()));
        cut();
        x
    }

    /// Человек нажал «Остановить»; возврат — процесс подобран.
    async fn stop(&self) {
        self.a.modules.stop("backup").await.unwrap();
    }
}

// Мутации: `reap` не забирает привязанное; конец процесса без строки → красный.
#[tokio::test]
async fn slot_freed_by_exit() {
    for (kind, what) in [(BackupKind::Restore, "восстановление из копии"), (BackupKind::Backup, "создание копии")] {
        let x = Live::up(kind).await;
        assert!(matches!(reserve(&x.a), Err(Refused::Busy)));
        x.stop().await;
        drop(reserve(&x.a).unwrap());
        assert_eq!(cut(), [format!("E {what} прервано: компонент backup завершился")]);
        x.a.modules.clone().shutdown().await;
    }
    let x = Live::up(BackupKind::Restore).await;
    x.a.backup.slot().free(&x.who);
    x.stop().await;
    assert_eq!(cut(), Vec::<String>::new());
}

// Мутация: `reap` не забирает привязанное → `held` есть и после конца процесса, красный.
#[tokio::test]
async fn slot_outlives_exit_while_a_part_runs() {
    let x = Live::up(BackupKind::Restore).await;
    let part = x.a.backup.slot().held(&x.who).unwrap();
    x.stop().await;
    assert!(x.a.backup.slot().held(&x.who).is_none());
    assert!(matches!(reserve(&x.a), Err(Refused::Busy)));
    drop(part);
    drop(reserve(&x.a).unwrap());
}

// Запрос прежнего процесса дошёл после его конца. Мутации: `until_exit` не сверяет pid; `by` его не сверяет → красный.
#[tokio::test]
async fn slot_is_not_for_a_gone_process() {
    let x = Live::up(BackupKind::Restore).await;
    let gone = Caller { name: x.who.name.clone(), pid: x.who.pid + 1, manifest: x.who.manifest.clone() };
    x.a.backup.slot().free(&gone);
    assert!(x.a.backup.slot().held(&x.who).is_some() && x.a.backup.slot().held(&gone).is_none());
    x.a.backup.slot().free(&x.who);
    assert!(matches!(x.a.backup.slot().hold(&x.a, &gone, BackupKind::Restore), Err(Refused::Conflict(_))));
    drop(reserve(&x.a).unwrap());
    x.a.modules.clone().shutdown().await;
}
