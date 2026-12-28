//! Надзор над ядром-заглушкой: `sh`, который говорит в stdout то же, что ядро.

use std::io::Write;
use std::os::unix::net::UnixDatagram;

use awgm_devkit::{TmpDir, soon};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::*;
use crate::sys::syslog::tests::{got, sink};

/// Сообщения ядра.
const SAY: &str = r#"locked() { echo '{"locked":{"port":7}}'; }
ready() { echo '"ready"'; }
stopping() { echo "{\"stopping\":{\"code\":$1}}"; }
"#;

struct X {
    d: TmpDir,
    log: Option<UnixDatagram>,
    task: JoinHandle<()>,
    stop: Option<oneshot::Sender<()>>,
    reply: oneshot::Receiver<Started>,
    /// `up1`…`up4`, открытые до конца теста: строка дождётся читателя.
    ups: Vec<std::fs::File>,
}

impl Drop for X {
    fn drop(&mut self) {
        // Упавший тест не оставляет заглушек: pid каждого запуска записан.
        for pid in std::fs::read_to_string(self.d.join("pids")).unwrap_or_default().lines() {
            kill(pid.parse().unwrap(), libc::SIGKILL);
        }
    }
}

/// `body` — тело заглушки: `$n` — номер запуска, `hang` — жить, пока не убьют.
fn supervised(body: &str, syslog: bool) -> X {
    let d = TmpDir::new("supervise");
    let at = d.display();
    let head = format!("cd '{at}'\necho $$ >> pids\nn=$(($(wc -l < pids)))\necho $$ > up$n\nhang() {{ exec sleep 1000; }}\n{SAY}");
    let exe = d.script("core", &format!("{head}{body}"));
    let ups = (1..=4).map(|n| awgm_devkit::pipe(&d.join(format!("up{n}")))).collect();
    let log = syslog.then(|| sink(&d.join("log")));
    let cfg = Cfg { exe, args: Vec::new(), run: d.join("run"), syslog: d.join("log") };
    let (stop, stopped) = oneshot::channel::<()>();
    let (tell, reply) = oneshot::channel();
    let task = tokio::spawn(supervise(
        cfg,
        async {
            if stopped.await.is_err() {
                std::future::pending().await
            }
        },
        |s| tell.send(s).unwrap(),
    ));
    X { d, log, task, stop: Some(stop), reply, ups }
}

impl X {
    /// Pid очередного запуска заглушки.
    async fn up(&mut self) -> i32 {
        awgm_devkit::pipe_line(self.ups.remove(0)).await.parse().unwrap()
    }

    async fn reply(&mut self) -> Started {
        soon(&mut self.reply).await.unwrap()
    }

    async fn end(&mut self) {
        soon(&mut self.task).await.unwrap();
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.d.join("pids")).unwrap().lines().count()
    }

    /// Запись об аварии без времени: сигнал, код, перезапуск.
    fn crash(&self) -> Option<(Option<i32>, Option<u8>, bool)> {
        crash::read(&self.d.join("run")).map(|c| {
            assert!(c.at.abs_diff(unix_now()) < 600, "{c:?}");
            (c.signal, c.code, c.restarted)
        })
    }

    /// Журнал роутера: `<приоритет>`, pid, текст.
    fn log(&self) -> Vec<(u8, i32, String)> {
        let line = |b: Vec<u8>| {
            let s = String::from_utf8(b).unwrap();
            let (pri, rest) = s.strip_prefix('<').unwrap().split_once(">awgm-core[").unwrap();
            let (pid, text) = rest.split_once("]: ").unwrap();
            (pri.parse().unwrap(), pid.parse().unwrap(), text.to_owned())
        };
        got(self.log.as_ref().unwrap()).into_iter().map(line).collect()
    }
}

fn me() -> i32 {
    std::process::id() as i32
}

// B10. Часы виртуальные, но сами не идут (`hold_clock`): смерть заглушки — настоящая. Мутации: без срока → нет
// ответа; ответ без SIGKILL → конец не наступил — красный.
#[tokio::test(start_paused = true)]
async fn start_bound_kills_both() {
    let clock = crate::module::hold_clock();
    let mut x = supervised("hang", true);
    let pid = x.up().await;
    tokio::time::advance(START_BOUND - Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(crate::module::alive(pid) && x.reply.try_recv().is_err());
    tokio::time::advance(Duration::from_secs(2)).await;
    let why = "ядро не запустилось: сигнал 9; подробности — в журнале роутера";
    assert_eq!(x.reply().await, Err(why.to_owned()));
    x.end().await;
    awgm_devkit::assert_reaped(pid as u32);
    assert_eq!((x.runs(), x.crash()), (1, Some((Some(9), None, false))));
    assert_eq!(x.log()[0], (27, me(), "ядро не взяло замки за 30 с, снято".to_owned()));
    drop(clock);
}

// Срок — только до замков: ядро, которое их взяло, дальше ждёт роутер. Мутация: срок до `Ready` → снято, красный.
#[tokio::test(start_paused = true)]
async fn start_bound_ends_with_locks() {
    let clock = crate::module::hold_clock();
    let mut x = supervised("locked; read c < go; ready; exit 0", true);
    let (_, mut go) = x.d.pipe("go");
    x.up().await;
    assert_eq!(x.reply().await, Ok(Up::New { port: 7 }));
    tokio::time::advance(START_BOUND * 4).await;
    writeln!(go).unwrap();
    x.end().await;
    assert_eq!((x.runs(), x.crash(), x.log()), (1, None, vec![]));
    drop(clock);
}

// Ядро зависло, останавливаясь: через `STOP_WAIT` снято, а кончилось тем, чем собиралось, — перезапуск из панели
// остаётся просьбой пользователя, SIGTERM — остановкой, отказ — аварией. Мутации: без срока → висит; срок
// `START_BOUND` → снято раньше; конец — по сигналу → авария и второй запуск после кода 0; `stopping` надзора не
// учтён → второй запуск — красный.
#[tokio::test(start_paused = true)]
async fn stop_wait_kills_core_hung_while_stopping() {
    let clock = crate::module::hold_clock();
    for (code, asked, runs, crash) in [
        (100, false, 2, None),
        (100, true, 1, None),
        (0, false, 1, None),
        (1, false, 2, Some((None, Some(1), true))),
    ] {
        let mut x = supervised(&format!("[ $n = 1 ] || exit 0; trap '' TERM; locked; ready; stopping {code}; echo 'W зависло' >&2; hang"), true);
        let pid = x.up().await;
        x.reply().await.unwrap();
        // Сообщения надзор читает раньше журнала ядра: строка дошла — срок уже идёт.
        let said = soon(async {
            loop {
                match x.log().pop() {
                    Some(l) => return l,
                    None => tokio::task::yield_now().await,
                }
            }
        });
        assert_eq!(said.await, (28, pid, "зависло".to_owned()));
        if asked {
            x.stop.take().unwrap().send(()).unwrap();
        }
        tokio::time::advance(STOP_WAIT - Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(x.log(), [], "снято раньше срока");
        tokio::time::advance(Duration::from_secs(2)).await;
        x.end().await;
        assert_eq!((x.runs(), x.crash()), (runs, crash), "{code}");
        assert_eq!(x.log()[0], (27, me(), "ядро не остановилось за 90 с, снято".to_owned()));
    }
    drop(clock);
}

// Q2, B17. Сигналы — без дампа памяти: обработчик дампов (apport на Ubuntu) держит убитый процесс до 30 с.
// Мутации: перезапуск без нового `Ready`; `phase` от прошлого запуска; авария не записана до него → красный.
#[tokio::test]
async fn supervise_restarts_once_after_ready() {
    let mut x = supervised(
        r#"case $n in
1) locked; ready; echo > said; hang;;
2) cat run/crash.json > seen; locked; ready; kill -KILL $$;;
*) locked; hang;;
esac"#,
        true,
    );
    let (_, said) = x.d.pipe("said");
    let first = x.up().await;
    assert_eq!(x.reply().await, Ok(Up::New { port: 7 }));
    // Ответ — на `locked`; `ready` заглушка пишет следом.
    awgm_devkit::pipe_line(said).await;
    kill(first, libc::SIGALRM);
    let second = x.up().await;
    assert_ne!(first, second);
    let third = x.up().await;
    let seen: Crash = serde_json::from_slice(&std::fs::read(x.d.join("seen")).unwrap()).unwrap();
    assert_eq!((seen.signal, seen.restarted), (Some(libc::SIGALRM), true), "второе ядро видит аварию первого");
    assert_eq!(x.crash(), Some((Some(libc::SIGKILL), None, true)));
    kill(third, libc::SIGTERM);
    x.end().await;
    assert_eq!((x.runs(), x.crash()), (3, Some((Some(libc::SIGTERM), None, false))));
    let said = |s: &str| (27, me(), s.to_owned());
    assert_eq!(x.log(), [said("ядро упало: сигнал 14; перезапуск"), said("ядро упало: сигнал 9; перезапуск"), said("ядро завершилось до готовности: сигнал 15; больше не запускается")]);
}

// Ядро сказало «готово» и тут же упало: надзор видит обе новости разом. Мутация: хвост сообщений не дочитан → второго
// запуска нет, красный.
#[tokio::test]
async fn supervise_reads_last_words_of_dead_core() {
    let mut x = supervised("locked; [ $n = 1 ] || exit 0; read c < go; ready; kill -KILL $$", true);
    let (_, mut go) = x.d.pipe("go");
    let first = x.up().await;
    x.reply().await.unwrap();
    // Поток один: пока он стоит здесь, стоит и надзор.
    writeln!(go).unwrap();
    crate::module::await_exit(first);
    x.up().await;
    x.end().await;
    assert_eq!(x.runs(), 2);
}

// Отказ с кодом после готовности: ядро поднимают один раз, и новый `Ready` второго раза не даёт. Мутации:
// `EXIT_RESTART` пишет аварию или тратит этот раз; `failed` не запомнен → красный.
#[tokio::test]
async fn supervise_exit_codes() {
    let mut x = supervised("[ $n -gt 3 ] && exit 0; locked; ready; [ $n = 1 ] && exit 100; [ $n = 2 ] && [ -e run/crash.json ] && exit 0; echo 'E читатель spool' >&2; exit 1", true);
    x.up().await;
    let (second, third) = (x.up().await, x.up().await);
    x.end().await;
    assert_eq!((x.runs(), x.crash()), (3, Some((None, Some(1), false))));
    let said = |pid, s: &str| (27, pid, s.to_owned());
    let want = [
        said(second, "читатель spool"),
        said(me(), "ядро упало: код 1; перезапуск"),
        said(third, "читатель spool"),
        said(me(), "ядро завершилось после готовности: код 1; больше не запускается"),
    ];
    assert_eq!(x.log(), want);

    let mut x = supervised("exit 0", true);
    assert_eq!(x.reply().await, Err("ядро остановлено раньше, чем запустилось".to_owned()));
    x.end().await;
    assert_eq!((x.runs(), x.crash(), x.log()), (1, None, vec![]));
}

// Мутации: SIGTERM ядру не передан; `stopping` не доходит до правила → красный.
#[tokio::test]
async fn supervise_stop_passes_term_and_does_not_restart() {
    let mut x = supervised("trap 'echo t > term; kill -KILL $$' TERM; locked; ready; while :; do sleep 0.1; done", true);
    let (_, term) = x.d.pipe("term");
    x.up().await;
    x.reply().await.unwrap();
    x.stop.take().unwrap().send(()).unwrap();
    assert_eq!(awgm_devkit::pipe_line(term).await, "t");
    x.end().await;
    assert_eq!((x.runs(), x.crash()), (1, None));
    assert_eq!(x.log(), [(28, me(), "ядро остановлено: сигнал 9".to_owned())]);
}

// B16. Мутации: `I` в журнал; строки без уровня мимо; pid надзора вместо pid ядра; без границы строки; причина —
// не последняя `E` → красный.
#[tokio::test]
async fn supervise_stderr_to_syslog() {
    let body = r#"{ echo 'I сведения'; echo 'W мало места'; echo 'E первая'
printf "\nthread 'main' panicked at src/x.rs:1:2:\nтекст\n"
head -c 8388608 /dev/zero | tr '\0' a; echo
printf 'E порт занят'; } >&2
exit 1"#;
    let mut x = supervised(body, true);
    let pid = x.up().await;
    assert_eq!(x.reply().await, Err("порт занят".to_owned()));
    x.end().await;
    let mut log = x.log();
    let long = log.remove(4);
    assert_eq!((long.0, long.1), (27, pid));
    assert!(long.2.len() < 1000 && long.2.bytes().all(|b| b == b'a'), "{}", long.2.len());
    let want = [
        (28, pid, "мало места"),
        (27, pid, "первая"),
        (27, pid, "thread 'main' panicked at src/x.rs:1:2:"),
        (27, pid, "текст"),
        (27, pid, "порт занят"),
        (27, me(), "ядро завершилось до готовности: код 1; больше не запускается"),
    ];
    assert_eq!(log, want.map(|(a, b, c)| (a, b, c.to_owned())));
    assert_eq!(std::fs::read_dir(x.d.join("run")).unwrap().count(), 2, "замок и crash.json");
}

// Сокета журнала нет — надзор работает; появился — строки идут. Мутации: отказ `open` кончает надзор; сокет
// открывается один раз → красный.
#[tokio::test]
async fn supervise_without_syslog() {
    let mut x = supervised("echo 'E в никуда' >&2; locked; read c < go; echo 'E слышно' >&2; exit 1", false);
    let (_, mut go) = x.d.pipe("go");
    x.up().await;
    assert_eq!(x.reply().await, Ok(Up::New { port: 7 }));
    x.log = Some(sink(&x.d.join("log")));
    writeln!(go).unwrap();
    x.end().await;
    assert_eq!(x.log()[0].2, "слышно");
    assert_eq!(x.crash(), Some((None, Some(1), false)));
}

// Второго ядра не будет, и запись об этом честная. Мутация: `restarted` не исправлен → красный.
#[tokio::test]
async fn supervise_failed_restart_is_recorded() {
    let mut x = supervised("locked; ready; rm core; kill -KILL $$", true);
    x.up().await;
    x.end().await;
    assert_eq!((x.runs(), x.crash()), (1, Some((Some(9), None, false))));
    let last = x.log().pop().unwrap().2;
    assert!(last.starts_with("ядро не запустилось: "), "{last}");
}
