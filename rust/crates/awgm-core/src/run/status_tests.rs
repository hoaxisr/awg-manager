//! Ответ `status` на держателях замков-заглушках.

use std::future::Future;
use std::task::Poll;
use std::time::Duration;

use awgm_devkit::{TmpDir, soon};
use tokio::time::Instant;

use super::*;
use crate::run::stub::Stub;

fn listen(run: &Path, addrs: &[&str]) {
    std::fs::write(run.join(LISTEN_FILE), serde_json::to_vec(addrs).unwrap()).unwrap();
}

/// Один опрос: ответ ещё не готов.
async fn waits(f: std::pin::Pin<&mut impl Future>) -> bool {
    let mut f = f;
    std::future::poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx).is_pending())).await
}

// Адреса — после готовности. Мутации: без ожидания; адреса прочитаны до него → красный.
#[tokio::test]
async fn status_waits_for_ready() {
    let d = TmpDir::new("status-wait");
    let run = under(&d, RUN_DIR);
    let core = Stub::new(&run, &[CORE_LOCK], ":");
    let mut starting = Stub::new(&run, &[STARTING_LOCK], ":");
    listen(&run, &["127.0.0.1:7"]);
    let mut report = std::pin::pin!(report(&d));
    assert!(waits(report.as_mut()).await);
    listen(&run, &["127.0.0.1:7", "192.168.1.1:7"]);
    starting.kill();
    let want = format!("AWG Manager работает, pid {}\n  http://127.0.0.1:7\n  http://192.168.1.1:7", core.pid());
    assert_eq!(soon(report).await, Ok((true, want)));
}

// Дольше `START_BOUND` не ждёт и говорит, что ядро не готово. Мутации: без срока; без пометки → красный.
#[tokio::test(start_paused = true)]
async fn status_waits_no_longer_than_start_bound() {
    let d = TmpDir::new("status-bound");
    let run = under(&d, RUN_DIR);
    let core = Stub::new(&run, &[STARTING_LOCK, CORE_LOCK], ":");
    listen(&run, &["127.0.0.1:7"]);
    let start = Instant::now();
    let got = tokio::time::timeout(START_BOUND * 2, report(&d)).await.unwrap();
    assert!(start.elapsed() < START_BOUND + Duration::from_secs(1), "{:?}", start.elapsed());
    let want = format!(
        "AWG Manager работает, pid {}\n  http://127.0.0.1:7\nЯдро ещё запускается: адреса в домашней сети появятся, когда оно будет готово",
        core.pid()
    );
    assert_eq!(got, Ok((true, want)));
}

// Мутация: замок ядра прочитан до ожидания → «работает», красный.
#[tokio::test]
async fn status_sees_core_die_while_starting() {
    let d = TmpDir::new("status-died");
    let run = under(&d, RUN_DIR);
    let mut core = Stub::new(&run, &[STARTING_LOCK, CORE_LOCK], ":");
    let mut report = std::pin::pin!(report(&d));
    assert!(waits(report.as_mut()).await);
    core.kill();
    assert_eq!(soon(report).await, Ok((false, "AWG Manager не работает".to_owned())));
}

// B6 `listen.md`: кроме 127.0.0.1 адресов нет — сказано прямо. Мутации: без этой строки; отказ чтения — пустой
// список → красный.
#[tokio::test]
async fn status_says_no_home_addresses() {
    let d = TmpDir::new("status-lo");
    let run = under(&d, RUN_DIR);
    let core = Stub::new(&run, &[CORE_LOCK], ":");
    let head = format!("AWG Manager работает, pid {}", core.pid());
    let (running, text) = soon(report(&d)).await.unwrap();
    assert!(running && text.starts_with(&format!("{head}\nАдреса неизвестны: ")), "{text}");
    listen(&run, &["127.0.0.1:7"]);
    let want = format!("{head}\n  http://127.0.0.1:7\nАдресов в домашней сети нет: панель открывается только с самого роутера");
    assert_eq!(soon(report(&d)).await, Ok((true, want)));
}

// Причина — по-человечески. Мутации: авария не названа; сигнал и код перепутаны; `restarted` не учтён → красный.
#[test]
fn status_names_last_crash() {
    let c = |signal, code, restarted| Crash { at: 1000, signal, code, restarted };
    let say = |c: Crash, ago: u64| last_crash(&c, 1000 + ago, 7200);
    let tail = "; подробности — в журнале роутера";
    assert_eq!(say(c(Some(6), None, false), 59), format!("Последняя авария только что: паника ядра (сигнал 6), ядро автоматически не перезапускалось{tail}"));
    assert_eq!(say(c(Some(9), None, true), 60), format!("Последняя авария 1 мин назад: ядро убито сигналом 9, ядро перезапускалось автоматически{tail}"));
    assert_eq!(say(c(None, Some(1), false), 7200), format!("Последняя авария 2 ч назад: ядро вышло с кодом 1, ядро автоматически не перезапускалось{tail}"));
}

// Авария до сверки часов и часы, переведённые назад: возраста не узнать. Мутации: без сравнения с загрузкой →
// «495833 ч назад»; вычитание с насыщением → «только что» — красный.
#[test]
fn status_hides_meaningless_crash_age() {
    let c = Crash { at: 40, signal: Some(9), code: None, restarted: true };
    let want = "Последняя авария: ядро убито сигналом 9, ядро перезапускалось автоматически; подробности — в журнале роутера";
    assert_eq!(last_crash(&c, 1_785_000_000, 7200), want);
    assert_eq!(last_crash(&c, 39, 7200), want);
}

// Авария — сейчас: машина, где идут тесты, могла загрузиться минуту назад. Мутация: запись об аварии не читается →
// красный.
#[tokio::test]
async fn status_reports_crash_of_stopped_core() {
    let d = TmpDir::new("status-crash");
    let run = under(&d, RUN_DIR);
    crash::write(&run, &Crash { at: unix_now(), signal: Some(6), code: None, restarted: false }).unwrap();
    let want = "AWG Manager не работает\nПоследняя авария только что: паника ядра (сигнал 6), ядро автоматически не перезапускалось; подробности — в журнале роутера";
    assert_eq!(soon(report(&d)).await, Ok((false, want.to_owned())));
}
