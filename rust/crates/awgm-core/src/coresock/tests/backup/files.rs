//! Внешние файлы компонентов (`backup` в манифесте) в резервной копии.

use super::modules::*;
use super::*;
use crate::backup::Backup as Parts;
use awgm_devkit::pipe_line;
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
        std::fs::create_dir_all(outer(&m.b.d, n)).unwrap();
        m.outer(n, "a", "старое");
        m.put(n, "{\"v\":1}");
        // Дальше в журнале — с файлами.
        std::fs::write(m.at(&format!("{n}.log")), "").unwrap();
    }
    m
}

impl Mx {
    fn at(&self, p: &str) -> PathBuf {
        self.b.d.join(p)
    }

    fn outer(&self, n: &str, f: &str, text: &str) {
        std::fs::write(outer(&self.b.d, n).join(f), text).unwrap();
    }

    fn external(&self, n: &str, f: &str) -> Option<String> {
        std::fs::read_to_string(outer(&self.b.d, n).join(f)).ok()
    }

    fn scope(&self, n: &str, sh: &str) {
        std::fs::write(self.at(&format!("{n}.scope")), sh).unwrap();
    }

    /// Чужой процесс держит замок `n`.
    fn busy(&self, n: &str) -> impl Drop + use<> {
        crate::module::exclusive::lock(&self.at(&format!("root/tmp/{n}.lock")), "").ok().unwrap()
    }

    fn restoring(&self) -> Vec<String> {
        self.b.w.store.get().restoring.iter().map(ToString::to_string).collect()
    }

    async fn row(&self, n: &str) -> Value {
        let req = Request::builder().uri("/api/modules");
        let v: Value = serde_json::from_str(&asked(crate::http::router(self.b.a.clone()), req, String::new()).await.1).unwrap();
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
        let v = m.archive(|_| {}).await;
        let files = |n: &str| json!([{"path": format!("/opt/etc/{n}/a"), "mode": 0o644, "data": "0YHRgtCw0YDQvtC1"}, {"path": format!("/opt/etc/{n}/b"), "absent": true}]);
        let mode = mode(&outer(&m.b.d, "aa").join("a"));
        assert_eq!(mode, 0o644, "umask теста");
        assert_eq!((&v["modules"]["aa"]["files"], &v["modules"]["aa"]["filesVersion"]), (&files("aa"), &json!("1.0-2")));
        assert_eq!((&v["modules"]["bb"]["files"], v["modules"]["bb"].get("filesVersion")), (&files("bb"), None));
        assert!(v["modules"]["plain"].get("files").is_none() && v["skipped"] == json!([]), "{v}");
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
    std::os::unix::fs::symlink(m.at("data/cc.json"), outer(&m.b.d, "cc").join("b")).unwrap();
    let v = m.archive(|_| {}).await;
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

// Мутации: пропуск вместо отказа, когда компонент не остановлен; каталог читается до предела и выдаётся за целый; файл
// данных и внешние порознь в пределах, вместе — нет, и часть отдана; после отказа компонент стоит → красный.
#[tokio::test]
async fn part_refused_as_a_whole() {
    let decl = |m: &mut Manifest| {
        let dir = awgm_proto::backup::BackupDir { path: "/opt/etc/zz/d".into(), max_files: 9, max_bytes: 1 << 20 };
        m.backup = Some(BackupDecl { dirs: vec![dir], ..BackupDecl::default() });
    };
    let m = mx(&["zz"], decl, Vec::new()).await;
    let refused = async || {
        let (s, v) = m.b.ask("GET", "/backup/modules/zz", &Value::Null).await;
        assert_eq!((s, err(&v)), (409, "conflict"));
        (v["message"].as_str().unwrap().to_owned(), v["details"].clone())
    };
    m.b.hold(BackupKind::Backup);
    let held = m.b.a.modules.claim("zz").await.unwrap();
    let (text, details) = refused().await;
    assert_eq!((&*text, details), ("компонент zz не остановился: компонент zz: действие не применимо в этом состоянии", json!({"module": "zz"})));
    drop(held);

    std::fs::create_dir_all(outer(&m.b.d, "zz").join("d")).unwrap();
    m.b.a.modules.start("zz").await.unwrap();
    for (files, data) in [(6, 0), (2, 3 << 20)] {
        m.started("zz").await;
        let text = json!({"a": "x".repeat(data)}).to_string();
        m.put("zz", &text);
        for i in 0..6 {
            let p = outer(&m.b.d, "zz").join(format!("d/{i}"));
            if i < files { std::fs::write(p, vec![0; 1 << 20]).unwrap() } else { std::fs::remove_file(p).unwrap() }
        }
        let (details, sum) = (refused().await.1, if data == 0 { 5 << 20 } else { data + 2 * (1usize << 20).div_ceil(3) * 4 });
        // Сверх содержимого — только имена полей.
        assert!(details["module"] == "zz" && (sum..sum + 400).contains(&(details["bytes"].as_u64().unwrap() as usize)), "{details}");
    }
    m.started("zz").await;
    m.fin().await;
}

// Порядок: остановка, `backup-scope` с версией из копии, файл данных и внешние, запуск. Мутации: писать до остановки;
// запускать до записи; терять версию; не снимать отметку → красный.
#[tokio::test]
async fn restore_replaces_files_of_a_stopped_module() {
    let mut m = fx(&["aa", "bb"]).await;
    m.outer("aa", "b", "лишний");
    let v = m.archive(|v| v["modules"] = json!({"aa": new_part("aa"), "bb": part(1, json!({"v": 2}))})).await;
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
    assert_eq!((mode(&outer(&m.b.d, "aa").join("a")), m.external("aa", "b"), m.restoring()), (0o640, None, vec![]));
    m.fin().await;
}

// До первой замены всё цело, компонент снова работает. Мутации: писать вопреки `backup-scope` или без замка; ставить
// отметку раньше проверок; оставлять её; писать файл данных до внешних; файлы компоненту без `backup` → красный.
#[tokio::test]
async fn restore_refusal_changes_nothing() {
    let mut m = fx(&["aa", "bb", "cc", "dd", "plain"]).await;
    let v = m.archive(|v| {
        let names = ["aa", "bb", "cc", "dd", "plain"];
        v["modules"] = names.into_iter().map(|n| (n.to_owned(), new_part(n))).collect::<serde_json::Map<_, _>>().into();
    })
    .await;
    for n in ["aa", "bb", "cc", "dd"] {
        m.started(n).await;
    }
    m.scope("aa", "echo 'E чужое' >&2; exit 1");
    let _held = m.busy("bb");
    let part_dir = outer(&m.b.d, "cc").join("a.awgm-part");
    std::fs::create_dir(&part_dir).unwrap();
    // Файл данных не записать: отметка уже стояла и снята.
    std::fs::create_dir(m.at("data/dd.json.part")).unwrap();
    let (parts, _) = m.restored(&v).await;
    let text = |i: usize| parts[i]["reason"]["message"].as_str().unwrap().to_owned();
    assert!(text(2).contains("a.awgm-part") && text(3).contains("dd.json.part"), "{parts:?}");
    let mut plain = why("plain", "skipped", "unlisted_path", &text(4));
    plain["reason"]["details"] = json!({"path": "/opt/etc/plain/a"});
    // Путь проверяет и `PUT`, а не только `check`. Мутация: `PUT` без `verdict` → красный.
    let (_, mut shown) = m.b.ask("POST", "/backup/modules/plain/check", &v["modules"]["plain"]).await;
    shown["id"] = json!("plain");
    assert_eq!((&shown, outer(&m.b.d, "plain").join("b").exists(), m.external("plain", "a").as_deref()), (&plain, false, Some("старое")));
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
    assert!(m.restoring().is_empty() && !outer(&m.b.d, "dd").join("a.awgm-part").exists());
    m.fin().await;
}

// B18. Мутации: запускать после обрыва; не ставить отметку; снимать её при новом отказе; повтор без запуска; повтор
// без файлов — успех; выгружать смесь → красный.
#[tokio::test]
async fn interrupted_restore_keeps_the_module_down() {
    // `b` — в каталоге, из которого ничего не удалить.
    let decl = |m: &mut Manifest| m.backup = Some(BackupDecl { files: vec!["/opt/etc/aa/a".into(), "/opt/etc/lock/b".into()], ..BackupDecl::default() });
    let mut m = mx(&["aa"], decl, Vec::new()).await;
    let shut = outer(&m.b.d, "lock");
    for d in [&outer(&m.b.d, "aa"), &shut] {
        std::fs::create_dir_all(d).unwrap();
    }
    m.outer("aa", "a", "старое");
    m.outer("lock", "b", "старое");
    let v = m.archive(|v| {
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
    assert!(m.b.a.modules.start("aa").await.is_err());
    // Смесь в копию не идёт.
    let mixed = m.archive(|_| {}).await;
    assert_eq!(mixed["skipped"][0]["reason"]["code"], "interrupted");
    // Повторы: снова обрыв; отказ до записи; копия без файлов.
    failed(&m.restored(&v).await.0);
    std::fs::create_dir(m.at("data/aa.json.part")).unwrap();
    assert_eq!(m.restored(&v).await.0[0]["reason"]["code"], "write_failed");
    std::fs::remove_dir(m.at("data/aa.json.part")).unwrap();
    let mut bare = v.clone();
    bare["modules"]["aa"].as_object_mut().unwrap().remove("files");
    let no_files = why("aa", "skipped", "interrupted", "внешних файлов компонента в этой копии нет: нужна копия с ними");
    // `check` обещает то же, что сделает работа.
    let (_, mut shown) = m.b.ask("POST", "/backup/modules/aa/check", &bare["modules"]["aa"]).await;
    shown["id"] = json!("aa");
    assert_eq!((&shown, &m.restored(&bare).await.0[..]), (&no_files, &[no_files.clone()][..]));
    assert_eq!((m.restoring().len(), m.pid("aa"), m.log("aa").iter().filter(|l| l.starts_with("UP")).count()), (1, None, 2));

    lock(0o700);
    assert_eq!(m.restored(&v).await.0, [done("aa", "restored")]);
    m.started("aa").await;
    assert_eq!((m.restoring(), m.external("lock", "b")), (vec![], None));
    m.fin().await;
}

// Установленная версия внешних файлов не называет: снять отметку нечем. Мутация: смотреть только часть → красный.
#[tokio::test]
async fn mark_of_a_module_without_files_stays() {
    let m = fx(&["plain"]).await;
    m.b.a.backup.unrestored().set(&"plain".parse().unwrap()).await.unwrap();
    m.b.hold(BackupKind::Restore);
    let mut p = part(1, json!({"v": 2}));
    p["files"] = json!([]);
    for (method, path) in [("POST", "/backup/modules/plain/check"), ("PUT", "/backup/modules/plain")] {
        let (s, v) = m.b.ask(method, path, &p).await;
        assert_eq!((s, &v["state"], &v["reason"]["code"]), (200, &json!("skipped"), &json!("interrupted")), "{method}");
    }
    assert_eq!((m.data("plain"), m.restoring()), (json!({"v": 1}), vec!["plain".to_owned()]));
    m.fin().await;
}

// Процесс компонента кончился посреди ручки, соединение с ним — тоже: часть доделана, слот свободен после неё. Мутации:
// тело `PUT` или `GET` не в своей задаче; часть не держит слот; `reap` не забирает привязанное → красный.
#[tokio::test]
async fn part_outlives_its_caller() {
    for (method, kind, data, file) in [("PUT", BackupKind::Restore, 2, "новое"), ("GET", BackupKind::Backup, 1, "старое")] {
        let mut m = fx(&["aa"]).await;
        let (ask, go) = (m.b.d.pipe("ask").1, m.b.d.pipe("go").1);
        m.scope("aa", &format!("echo ask > '{0}/ask'; read x < '{0}/go'", m.b.d.display()));
        m.b.hold(kind);
        let part = tokio::spawn(m.b.ask(method, "/backup/modules/aa", &new_part("aa")));
        assert_eq!(pipe_line(ask).await, "ask");
        m.b.stop().await;
        part.abort();
        assert!(part.await.unwrap_err().is_cancelled());
        assert!(m.b.a.backup.slot().held(&m.b.who).is_none());
        assert!(matches!(reserve(&m.b.a), Err(Refused::Busy)), "{method}");
        assert_eq!(m.data("aa"), json!({"v": 1}));
        m.b.drain();
        std::io::Write::write_all(&mut &go, b"go\n").unwrap();
        m.started("aa").await;
        m.b.released().await;
        assert_eq!((m.data("aa"), m.external("aa", "a").as_deref(), m.restoring()), (json!({"v": data}), Some(file), vec![]));
        m.fin().await;
    }
}

// Мутации: не читать `core.json` на старте; проверять только в `begin` или только в `start` → красный.
#[tokio::test]
async fn marked_module_does_not_start_with_the_core() {
    let b = bx(Some(json!({"schema": 1, "restoring": ["aa"]})), |d| vec![Found::Ok(test_module(&d.join("mods"), "aa", "exit 0"))]).await;
    b.a.modules.sync().await;
    let info = b.a.modules.list().into_iter().find(|i| i.name.as_str() == "aa").unwrap();
    assert_eq!((info.state, info.reason.unwrap().code.as_str(), info.startable), (ModuleState::Failed, "restore_incomplete", false));
    assert!(b.a.modules.start("aa").await.is_err());
    b.a.backup.unrestored().clear(&"aa".parse().unwrap()).await.unwrap();
    b.a.modules.start("aa").await.unwrap();
    b.a.modules.clone().shutdown().await;
}

// Мутации: без уборки; отметка неустановленного остаётся или снимается, когда каталог модулей не прочитан → красный.
#[tokio::test]
async fn core_start_sweeps_after_a_cut_restore() {
    let (f, d) = (FakeNdms::start(KN1810).await, TmpDir::new("sweep"));
    let (w, _hooks, _t) = tunnels_on(&f, &d, Some(json!({"schema": 1, "restoring": ["aa", "gone"]}))).await;
    let mut i = test_module(&d.join("mods"), "aa", "exit 0");
    declared(Arc::make_mut(&mut i.manifest));
    let dir = outer(&d, "aa");
    std::fs::create_dir_all(&dir).unwrap();
    for (read, left) in [(false, 2), (true, 1)] {
        std::fs::write(dir.join("a.awgm-part"), "").unwrap();
        let reg = Registry::new(vec![Found::Ok(i.clone())]).unwrap();
        let b = Parts::start(w.store.clone(), reg, d.join("root"), read).await;
        assert_eq!((dir.join("a.awgm-part").exists(), w.store.get().restoring.len()), (false, left));
        assert!(b.unrestored().has(&"aa".parse().unwrap()));
    }
}
