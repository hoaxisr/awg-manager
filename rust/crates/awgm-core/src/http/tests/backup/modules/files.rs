//! Внешние файлы компонентов (`backup` в манифесте) в резервной копии.

use super::*;
use crate::backup::Backup;
use awgm_proto::backup::BackupDecl;
use std::path::PathBuf;

/// Файлы `a` и `b` в `/opt/etc/<имя>`, замок `/tmp/<имя>.lock`; у `plain` внешних файлов нет.
fn declared(m: &mut Manifest) {
    if m.name.as_str() != "plain" {
        let at = |f: &str| format!("/opt/etc/{}/{f}", m.name);
        m.backup = Some(BackupDecl { files: vec![at("a"), at("b")], dirs: Vec::new(), lock: Some(format!("/tmp/{}.lock", m.name)) });
    }
}

/// Компоненты с внешними файлами: `a` — «старое», `b` нет, файл данных — `{"v":1}`.
async fn fx(names: &[&'static str]) -> Mx {
    let m = mx(names, declared, Vec::new()).await;
    for n in names {
        std::fs::create_dir_all(outer(&m.b.x.d, n)).unwrap();
        m.outer(n, "a", "старое");
        m.put(n, "{\"v\":1}");
        // Дальше в журнале — с файлами.
        std::fs::write(m.at(&format!("{n}.log")), "").unwrap();
    }
    m
}

impl Mx {
    fn at(&self, p: &str) -> PathBuf {
        self.b.x.d.join(p)
    }

    fn outer(&self, n: &str, f: &str, text: &str) {
        std::fs::write(outer(&self.b.x.d, n).join(f), text).unwrap();
    }

    fn external(&self, n: &str, f: &str) -> Option<String> {
        std::fs::read_to_string(outer(&self.b.x.d, n).join(f)).ok()
    }

    fn scope(&self, n: &str, sh: &str) {
        std::fs::write(self.at(&format!("{n}.scope")), sh).unwrap();
    }

    /// Чужой процесс держит замок `n`.
    fn busy(&self, n: &str) -> impl Drop + use<> {
        crate::module::exclusive::lock(&self.at(&format!("root/tmp/{n}.lock")), "").ok().unwrap()
    }

    fn restoring(&self) -> Vec<String> {
        self.b.x.w.store.get().restoring.iter().map(ToString::to_string).collect()
    }

    async fn row(&self, n: &str) -> Value {
        let (_, v) = self.b.x.call("GET", "/api/modules", None).await;
        v.as_array().unwrap().iter().find(|r| r["name"] == *n).unwrap().clone()
    }
}

/// Часть `n` с файлами `a` (новое, 0640) и `b` (нет).
fn new_part(n: &str) -> Value {
    let mut p = part(1, json!({"v": 2}));
    p["files"] = json!([{"path": format!("/opt/etc/{n}/a"), "mode": 0o640, "data": "0L3QvtCy0L7QtQ=="}, {"path": format!("/opt/etc/{n}/b"), "absent": true}]);
    p["filesVersion"] = json!("1.0-2");
    p
}

const OLD: &str = "UP {\"v\":1} старое";
const TERM: &str = "TERM {\"v\":1} старое";

// B17. Мутации: читать без `claim` или без `scope`; не запускать обратно; запускать остановленный; останавливать и
// `plain`; терять версию файлов; не отпускать замок → красный.
#[tokio::test]
async fn export_takes_files_of_a_stopped_module() {
    let m = fx(&["aa", "bb", "plain"]).await;
    m.b.a.modules.stop("bb").await.unwrap();
    m.scope("aa", "echo 1.0-2");
    let (old, plain) = (m.pid("aa"), m.pid("plain"));
    // Панель предупреждает, кто остановится. Мутация: ключ у всех или ни у кого → красный.
    assert_eq!((&m.row("aa").await["backupStops"], m.row("plain").await.get("backupStops")), (&json!(true), None));
    for _ in 0..2 {
        let v = m.b.archive(|_| {}).await;
        let files = |n: &str| json!([{"path": format!("/opt/etc/{n}/a"), "mode": 0o644, "data": "0YHRgtCw0YDQvtC1"}, {"path": format!("/opt/etc/{n}/b"), "absent": true}]);
        let mode = mode(&outer(&m.b.x.d, "aa").join("a"));
        assert_eq!(mode, 0o644, "umask теста");
        assert_eq!((&v["modules"]["aa"]["files"], &v["modules"]["aa"]["filesVersion"]), (&files("aa"), &json!("1.0-2")));
        assert_eq!((&v["modules"]["bb"]["files"], v["modules"]["bb"].get("filesVersion")), (&files("bb"), None));
        assert!(v["modules"]["plain"].get("files").is_none() && v.get("skipped").is_none(), "{v}");
        m.started("aa").await;
    }
    assert_ne!(m.pid("aa"), old);
    assert_eq!(m.log("aa"), [TERM, "SCOPE", OLD, TERM, "SCOPE", OLD]);
    assert_eq!((m.log("bb"), m.b.a.modules.state("bb")), (vec![TERM.into(), "SCOPE".into(), "SCOPE".into()], Some(ModuleState::Stopped)));
    assert_eq!((m.log("plain").len(), m.pid("plain")), (0, plain));
    m.fin().await;
}

// Мутации: брать замок или файлы вопреки `backup-scope`; занятый замок — отказ всей выгрузки; файлы читаются по
// симлинку → красный.
#[tokio::test]
async fn export_leaves_out_what_is_not_ours() {
    let m = fx(&["aa", "bb", "cc"]).await;
    m.scope("aa", "echo 'E чужое' >&2; exit 1");
    let _held = m.busy("bb");
    std::os::unix::fs::symlink(m.at("data/cc.json"), outer(&m.b.x.d, "cc").join("b")).unwrap();
    let v = m.b.archive(|_| {}).await;
    assert_eq!(v["skipped"], json!([{"module": "aa", "reason": {"code": "out_of_scope", "message": "чужое"}}]));
    assert!(v["modules"].get("aa").is_none() && !m.at("root/tmp/aa.lock").exists());
    let (bb, cc) = (&v["modules"]["bb"], &v["modules"]["cc"]);
    assert_eq!((&bb["data"], bb.get("files"), &bb["filesSkipped"]), (&json!({"v": 1}), None, &json!({"code": "lock_busy", "message": "/tmp/bb.lock занят другим процессом"})));
    assert_eq!((cc.get("files"), &cc["filesSkipped"]["code"], &cc["filesSkipped"]["details"]), (None, &json!("not_regular_file"), &json!({"path": "/opt/etc/cc/b"})));
    for n in ["aa", "bb", "cc"] {
        m.started(n).await;
    }
    m.fin().await;
}

// Мутации: выгрузка без неостановленного; остановленный раньше остаётся стоять; размер без внешних файлов → красный.
#[tokio::test]
async fn export_is_refused_as_a_whole() {
    let m = fx(&["aa", "bb"]).await;
    let refused = async || {
        let (s, v) = m.b.x.call("POST", "/api/backup/export", None).await;
        assert_eq!((s, m.b.slot().0), (StatusCode::CONFLICT, false));
        (v["message"].as_str().unwrap().to_owned(), v["details"].clone())
    };
    let held = m.b.a.modules.claim("bb").await.unwrap();
    let (text, details) = refused().await;
    assert_eq!((&*text, details), ("компонент bb не остановился: компонент bb: действие не применимо в этом состоянии", json!({"module": "bb"})));
    m.started("aa").await;
    drop(held);
    // Порознь файлы в пределах, вместе — больше копии.
    let decl = |m: &mut Manifest| {
        let dir = awgm_proto::backup::BackupDir { path: "/opt/etc/zz/d".into(), max_files: 9, max_bytes: 1 << 20 };
        m.backup = Some(BackupDecl { dirs: vec![dir], ..BackupDecl::default() });
    };
    m.fin().await;
    let m = mx(&["zz"], decl, Vec::new()).await;
    std::fs::create_dir_all(outer(&m.b.x.d, "zz").join("d")).unwrap();
    for i in 0..6 {
        std::fs::write(outer(&m.b.x.d, "zz").join(format!("d/{i}")), vec![0; 1 << 20]).unwrap();
    }
    let (s, v) = m.b.x.call("POST", "/api/backup/export", None).await;
    assert_eq!((s, &v["details"]), (StatusCode::CONFLICT, &json!({"module": "zz", "bytes": 5 << 20})), "{v}");
    m.started("zz").await;
    m.fin().await;
}

// Порядок: остановка, `backup-scope` с версией из копии, файл данных и внешние, запуск. Мутации: писать до остановки;
// запускать до записи; терять версию; не снимать отметку → красный.
#[tokio::test]
async fn restore_replaces_files_of_a_stopped_module() {
    let mut m = fx(&["aa", "bb"]).await;
    m.outer("aa", "b", "лишний");
    let v = m.b.archive(|v| v["modules"] = json!({"aa": new_part("aa"), "bb": part(1, json!({"v": 2}))})).await;
    for n in ["aa", "bb"] {
        m.started(n).await;
        std::fs::write(m.at(&format!("{n}.log")), "").unwrap();
    }
    // Файлов в части `bb` нет: замок ей не нужен.
    let _held = m.busy("bb");
    assert_eq!(m.restored(&v).await.0, [done("aa", "restored"), done("bb", "restored")]);
    for n in ["aa", "bb"] {
        m.started(n).await;
    }
    assert_eq!(m.log("aa"), [TERM, "SCOPE 1.0-2", "UP {\"v\":2} новое"]);
    assert_eq!(m.log("bb"), [TERM, "SCOPE", "UP {\"v\":2} старое"]);
    assert_eq!((mode(&outer(&m.b.x.d, "aa").join("a")), m.external("aa", "b"), m.restoring()), (0o640, None, vec![]));
    m.fin().await;
}

// До первой замены всё цело, компонент снова работает. Мутации: писать вопреки `backup-scope` или без замка; ставить
// отметку раньше проверок; оставлять её; писать файл данных до внешних; файлы компоненту без `backup` → красный.
#[tokio::test]
async fn restore_refusal_changes_nothing() {
    let mut m = fx(&["aa", "bb", "cc", "dd", "plain"]).await;
    let v = m.b.archive(|v| {
        let names = ["aa", "bb", "cc", "dd", "plain"];
        v["modules"] = names.into_iter().map(|n| (n.to_owned(), new_part(n))).collect::<serde_json::Map<_, _>>().into();
    })
    .await;
    for n in ["aa", "bb", "cc", "dd"] {
        m.started(n).await;
    }
    m.scope("aa", "echo 'E чужое' >&2; exit 1");
    let _held = m.busy("bb");
    let part_dir = outer(&m.b.x.d, "cc").join("a.awgm-part");
    std::fs::create_dir(&part_dir).unwrap();
    // Файл данных не записать: отметка уже стояла и снята.
    std::fs::create_dir(m.at("data/dd.json.part")).unwrap();
    let (parts, _) = m.restored(&v).await;
    let text = |i: usize| parts[i]["reason"]["message"].as_str().unwrap().to_owned();
    assert!(text(2).contains("a.awgm-part") && text(3).contains("dd.json.part"), "{parts:?}");
    let mut plain = why("plain", "skipped", "unlisted_path", &text(4));
    plain["reason"]["details"] = json!({"path": "/opt/etc/plain/a"});
    let want = [
        why("aa", "skipped", "out_of_scope", "чужое"),
        why("bb", "failed", "lock_busy", "/tmp/bb.lock занят другим процессом"),
        why("cc", "failed", "write_failed", &text(2)),
        why("dd", "failed", "write_failed", &text(3)),
        plain,
    ];
    assert_eq!(parts, want);
    for n in ["aa", "bb", "cc", "dd"] {
        m.started(n).await;
        assert_eq!((m.data(n), m.external(n, "a").as_deref()), (json!({"v": 1}), Some("старое")), "{n}");
    }
    assert!(m.restoring().is_empty() && !outer(&m.b.x.d, "dd").join("a.awgm-part").exists());
    m.fin().await;
}

// B18. Мутации: запускать после обрыва; не ставить отметку; снимать её при новом отказе; повтор без запуска; повтор
// без файлов — успех; выгружать смесь → красный.
#[tokio::test]
async fn interrupted_restore_keeps_the_module_down() {
    // `b` — в каталоге, из которого ничего не удалить.
    let decl = |m: &mut Manifest| m.backup = Some(BackupDecl { files: vec!["/opt/etc/aa/a".into(), "/opt/etc/lock/b".into()], ..BackupDecl::default() });
    let mut m = mx(&["aa"], decl, Vec::new()).await;
    let shut = outer(&m.b.x.d, "lock");
    for d in [&outer(&m.b.x.d, "aa"), &shut] {
        std::fs::create_dir_all(d).unwrap();
    }
    m.outer("aa", "a", "старое");
    m.outer("lock", "b", "старое");
    let v = m.b.archive(|v| {
        v["modules"] = json!({"aa": new_part("aa")});
        v["modules"]["aa"]["files"][1]["path"] = json!("/opt/etc/lock/b");
    })
    .await;
    m.started("aa").await;
    let lock = |mode| std::fs::set_permissions(&shut, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    lock(0o500);
    let failed = |parts: &[Value]| {
        assert_eq!((&parts[0]["state"], &parts[0]["reason"]["code"]), (&json!("failed"), &json!("interrupted")), "{parts:?}");
    };
    failed(&m.restored(&v).await.0);
    let row = m.row("aa").await;
    assert_eq!((&row["state"], &row["reason"]["code"], &row["actions"]), (&json!("failed"), &json!("restore_incomplete"), &json!(["reset", "uninstall"])));
    assert_eq!((m.pid("aa"), m.restoring(), m.external("aa", "a").as_deref()), (None, vec!["aa".to_owned()], Some("новое")));
    assert_eq!(m.b.x.call("POST", "/api/modules/aa/start", None).await.0, StatusCode::CONFLICT);
    // Смесь в копию не идёт.
    let mixed = m.b.archive(|_| {}).await;
    assert_eq!(mixed["skipped"][0]["reason"]["code"], "interrupted");
    // Повторы: снова обрыв; отказ до записи; копия без файлов.
    failed(&m.restored(&v).await.0);
    std::fs::create_dir(m.at("data/aa.json.part")).unwrap();
    assert_eq!(m.restored(&v).await.0[0]["reason"]["code"], "write_failed");
    std::fs::remove_dir(m.at("data/aa.json.part")).unwrap();
    let mut bare = v.clone();
    bare["modules"]["aa"].as_object_mut().unwrap().remove("files");
    failed(&m.restored(&bare).await.0);
    assert_eq!((m.restoring().len(), m.pid("aa"), m.log("aa").iter().filter(|l| l.starts_with("UP")).count()), (1, None, 2));

    lock(0o700);
    assert_eq!(m.restored(&v).await.0, [done("aa", "restored")]);
    m.started("aa").await;
    assert_eq!((m.restoring(), m.external("lock", "b")), (vec![], None));
    m.fin().await;
}

// Мутации: не читать `core.json` на старте; проверять только в `begin` или только в `start` → красный.
#[tokio::test]
async fn marked_module_does_not_start_with_the_core() {
    let x = hx().await;
    x.w.store.update(|c| { c.restoring.insert("aa".parse().unwrap()); Ok::<(), ()>(()) }).await.unwrap();
    let i = test_module(&x.d.join("mods"), "aa", "exit 0");
    let b = bx_of(x, vec![Found::Ok(i)]).await;
    b.a.modules.sync().await;
    let info = b.a.modules.list().remove(0);
    assert_eq!((info.state, info.reason.unwrap().code.as_str(), info.startable), (ModuleState::Failed, "restore_incomplete", false));
    assert!(b.a.modules.start("aa").await.is_err());
    b.a.backup.unrestored().clear(&"aa".parse().unwrap()).await.unwrap();
    b.a.modules.start("aa").await.unwrap();
    b.a.modules.clone().shutdown().await;
}

// Мутации: без уборки; отметка неустановленного остаётся или снимается, когда каталог модулей не прочитан → красный.
#[tokio::test]
async fn core_start_sweeps_after_a_cut_restore() {
    let x = hx().await;
    let mut i = test_module(&x.d.join("mods"), "aa", "exit 0");
    declared(Arc::make_mut(&mut i.manifest));
    let dir = outer(&x.d, "aa");
    std::fs::create_dir_all(&dir).unwrap();
    x.w.store.update(|c| { c.restoring.extend(["aa", "gone"].map(|n| n.parse().unwrap())); Ok::<(), ()>(()) }).await.unwrap();
    for (read, left) in [(false, 2), (true, 1)] {
        std::fs::write(dir.join("a.awgm-part"), "").unwrap();
        let reg = Registry::new(vec![Found::Ok(i.clone())]).unwrap();
        let b = Backup::start(x.w.store.clone(), reg, x.d.join("root"), read).await;
        assert_eq!((dir.join("a.awgm-part").exists(), x.w.store.get().restoring.len()), (false, left));
        assert!(b.unrestored().has(&"aa".parse().unwrap()));
    }
}
