//! Тесты негодной записи и чужого живого процесса.

use super::*;

/// Процесс, глухой к SIGTERM, чей замок держит и потомок с общей таблицей дескрипторов вне
/// группы: SIGKILL его не снимает.
pub(super) fn unkillable() -> String {
    format!(
        r#"exec perl -e '
$SIG{{TERM}} = "IGNORE"; $| = 1; my $k = syscall({}, {}, 0, 0, 0, 0);
if (!$k) {{ setpgrp(0, 0); print "$$\n"; sleep 1000 while 1 }}
sleep 1000 while 1'"#,
        libc::SYS_clone,
        libc::CLONE_FILES | libc::SIGCHLD
    )
}

/// Сколько раз файл открыт этим процессом.
pub(super) fn opened(f: &Path) -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().filter(|e| std::fs::read_link(e.as_ref().unwrap().path()).is_ok_and(|l| l == f)).count()
}

pub(super) fn broken_hello() -> Found {
    Found::Broken(Broken { name: "hello".parse().unwrap(), version: None, reason: "r".into() })
}

// Файлы модуля повреждены, а процесс от прежнего ядра жив: снят на старте ядра, без
// просьбы. Мутации: `spawn` не заводит повреждённому владельца; владелец не снимает на
// старте → SIGTERM не приходит, `wait_dead` висит; без уборки → файл замка на месте.
#[tokio::test]
async fn broken_live_process_ousted_at_start() {
    let mut x = mx(|_| Vec::new()).await;
    let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
    std::fs::create_dir_all(x.d.join("run/mod-hello")).unwrap();
    let reg = Registry::new(vec![broken_hello()]).unwrap();
    let m = crate::module::spawn(reg, paths(&x.d), x.w.bus.clone(), Some(x.t.clone()), Boot::Run);
    wait_dead(old.id() as i32).await;
    assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGTERM));
    m.sync().await;
    assert!(!x.d.join("run/mod-hello.lock").exists() && !x.d.join("run/mod-hello").exists());
    let i = m.list().remove(0);
    assert_eq!((i.state, i.reason.as_deref()), (Failed, Some("r")));
    // Появился после старта — снимает занятие.
    let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
    let c = m.claim("hello").await.unwrap();
    assert!(!x.d.join("run/mod-hello.lock").exists());
    assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGTERM));
    drop(c);
    assert_eq!(changes(&mut x, "hello"), []);
    m.shutdown().await;
    x.fin().await;
}

// Процесс не снялся и SIGKILL: pid — в причине, занять нельзя; вышел (сам — до занятия или
// во время него) — занят, причина прежняя, следов нет. Ожидание конца процесса — одно на все
// попытки, и следующему процессу оно не мешает. Мутации: `claim` повреждённого без снятия →
// `Ok`; причина без pid; не возвращена; смена причины без события; ожидание на каждую
// попытку → второй дескриптор; конченое ожидание не сброшено → нового процесса не ждут;
// владелец не ждёт конца сам → причина не сменится — красный или висит.
#[tokio::test(start_paused = true)]
async fn claim_broken_ousts_live_process() {
    for during in [false, true] {
        let h = hold();
        let mut x = mx(|_| Vec::new()).await;
        let f = x.d.join("run/mod-hello.lock");
        let (mut old, kid) = stray(&x.d, &unkillable());
        let pid = old.id() as i32;
        x.m.adopt(broken_hello()).unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(STOP_BOUND).await;
        // SIGKILL отправлен — вторая граница уже взведена.
        wait_dead(pid).await;
        tokio::time::advance(STOP_BOUND).await;
        x.m.sync().await;
        let boot = (changes(&mut x, "hello"), x.reason("hello"));
        let m = x.m.clone();
        let claim = || {
            let m = m.clone();
            tokio::spawn(async move { m.claim("hello").await })
        };
        // Держатель — потомок: SIGTERM и SIGKILL уходят прежнему номеру, замок не отпущен.
        let asked = claim();
        for _ in 0..2 {
            // Просьба у владельца, затем граница взведена.
            tokio::task::yield_now().await;
        }
        tokio::time::advance(STOP_BOUND).await;
        for _ in 0..2 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(STOP_BOUND).await;
        let got = (asked.await.unwrap().map(drop), f.exists(), opened(&f));
        let t0 = Instant::now();
        let asked = during.then(claim);
        for _ in 0..2 {
            tokio::task::yield_now().await;
        }
        kill(kid, libc::SIGKILL);
        wait_dead(kid).await;
        old.wait().unwrap();
        let want = format!("r; прежний процесс компонента (pid {pid}) не завершился");
        assert_eq!(boot, (vec![Failed], want));
        assert_eq!(got, (Err(ActionError::Prior(Failed, survived(pid))), true, 1));
        // До занятия: о конце процесса владелец узнаёт сам.
        let own = !during && x.next("hello").await == Failed && x.reason("hello") == "r" && !f.exists();
        let c = asked.unwrap_or_else(claim).await.unwrap().unwrap();
        assert!(own != during && !f.exists());
        assert_eq!((x.m.state("hello"), x.reason("hello").as_str(), changes(&mut x, "hello").len()), (Some(Failed), "r", usize::from(during)));
        drop(c);
        // Новый процесс получает свой срок: выходит сам, когда ему разрешат.
        std::fs::create_dir_all(x.d.join("hello")).unwrap();
        fifo(&x.d.join("hello/cmd"));
        let (mut old, _) = stray(&x.d, r#"trap 'read x < "$AWGM_MODULE_DIR/cmd"; exit 7' TERM
echo 0; while :; do sleep 1000 & wait; done"#);
        let m = x.m.clone();
        let asked = tokio::spawn(async move { m.claim("hello").await.map(drop) });
        let p = x.d.join("hello/cmd");
        tokio::task::spawn_blocking(move || std::fs::write(p, "\n").unwrap()).await.unwrap();
        assert_eq!(asked.await.unwrap(), Ok(()));
        assert_eq!(old.wait().unwrap().code(), Some(7));
        assert_eq!(t0.elapsed(), Duration::ZERO);
        drop(h);
        x.fin().await;
    }
}

// Начатое снятие доводится до SIGKILL и без вызвавшего, и при остановке ядра, а `shutdown`
// его ждёт, как и владельцев. Мутации: снятие — в отдельной задаче, которой `shutdown` не
// ждёт → он кончается при живом процессе; повреждённый не в `hands` → то же — красный.
#[tokio::test(start_paused = true)]
async fn broken_oust_survives_cancel_and_holds_shutdown() {
    let h = hold();
    let x = mx(|_| Vec::new()).await;
    x.m.adopt(broken_hello()).unwrap();
    x.m.sync().await;
    std::fs::create_dir_all(x.d.join("hello")).unwrap();
    fifo(&x.d.join("hello/term"));
    let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
echo 0; while :; do sleep 1000 & wait; done"#;
    let (mut old, _) = stray(&x.d, body);
    let term = read_fifo(x.d.join("hello/term"));
    let m = x.m.clone();
    let asked = tokio::spawn(async move { m.claim("hello").await.map(drop) });
    assert_eq!(term.await, "t\n");
    asked.abort();
    assert!(asked.await.unwrap_err().is_cancelled());
    let down = tokio::spawn(x.m.clone().shutdown());
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    let early = down.is_finished();
    tokio::time::advance(STOP_BOUND).await;
    down.await.unwrap();
    // Файл замка снимается, только когда держателя нет.
    let left = x.d.join("run/mod-hello.lock").exists();
    old.kill().unwrap();
    old.wait().unwrap();
    assert_eq!((early, left), (false, false));
    drop(h);
}

// Остановка вызвана раньше, чем владелец начал: прежний процесс не трогаем, как и у
// исправного. Мутация: без проверки «закрыт» → SIGTERM, красный.
#[tokio::test]
async fn broken_shutdown_before_first_poll_ousts_nothing() {
    let x = mx(|_| Vec::new()).await;
    let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
    x.m.adopt(broken_hello()).unwrap();
    x.m.clone().shutdown().await;
    let alive = old.try_wait().unwrap().is_none();
    old.kill().unwrap();
    old.wait().unwrap();
    assert!(alive);
}

// Отказ до `exec` файлов не оставляет, на каком бы шаге ни случился: замок здесь — каталог.
// Мутация: уборка только на отказе `cmd.spawn` → рабочий каталог на месте, красный.
#[tokio::test]
async fn spawn_failure_leaves_no_run_dir() {
    let mut x = mx(|d| vec![module(d, "aa", "exit 0")]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    std::fs::create_dir(x.d.join("run/mod-aa.lock")).unwrap();
    let run_dir = x.d.join("run/mod-aa");
    x.m.start("aa").await.unwrap();
    x.expect("aa", Failed).await;
    assert!(x.reason("aa").contains("mod-aa.lock") && !run_dir.exists(), "{}", x.reason("aa"));
    let c = x.m.claim("aa").await.unwrap();
    assert!(matches!(c.hook().await, Err(HookError::Failed(w)) if w.contains("mod-aa.lock")));
    assert!(!run_dir.exists());
    assert_eq!(x.count("aa"), 1);
    drop(c);
    x.fin().await;
}
