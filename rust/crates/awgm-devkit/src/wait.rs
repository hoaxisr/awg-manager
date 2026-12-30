//! Ожидания со сроком по настоящим часам.

use std::future::Future;
use std::panic::Location;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tokio::sync::oneshot;

/// Срок [`within`]: с запасом больше всего, что модуль делает в тестах.
pub const LIMIT: Duration = Duration::from_secs(30);

/// Сломанный модуль кончается провалом теста, а не зависшим прогоном. Срок — по настоящим часам:
/// при `tokio::time::pause()` ожидание само сдвинуло бы стоячие.
pub async fn within<T>(what: &str, f: impl Future<Output = T>) -> T {
    let (_done, waiting) = mpsc::channel::<()>();
    let (tx, late) = oneshot::channel();
    thread::spawn(move || {
        if waiting.recv_timeout(LIMIT) == Err(mpsc::RecvTimeoutError::Timeout) {
            let _ = tx.send(());
        }
    });
    tokio::select! {
        v = f => v,
        Ok(()) = late => panic!("{what} — дольше {LIMIT:?}"),
    }
}

/// [`within`], когда сказать о ждущем нечего: в провале — место вызова.
#[track_caller]
pub fn soon<F: Future>(f: F) -> impl Future<Output = F::Output> {
    let at = Location::caller();
    async move { within(&at.to_string(), f).await }
}

/// Выход процесса не дольше `bound`: `wait` в своём потоке, без опроса. Не вышел — SIGKILL и
/// провал (процесс ещё не подобран, pid его). Для тестов, запускающих бинари.
pub fn exit_within(mut child: Child, bound: Duration) -> ExitStatus {
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    match rx.recv_timeout(bound) {
        Ok(s) => s.unwrap(),
        Err(_) => {
            let _ = Command::new("kill").args(["-KILL", &pid.to_string()]).status();
            panic!("процесс {pid} не вышел за {bound:?}");
        }
    }
}

/// Ждёт того, что наступит само. Копию слушателя, уже закрытого тестом, держит процесс, который запускает
/// параллельный тест, — до своего `exec`. Ожидание занимает поток: задачи теста за это время не идут.
/// Попыток меньше, чем мест в очереди `listen`.
#[track_caller]
pub fn by_itself(mut ok: impl FnMut() -> bool) {
    assert!((0..100).any(|_| ok() || { thread::sleep(Duration::from_millis(50)); false }), "само не наступило");
}

/// Процесс `pid` подобран: и зомби от него не осталось.
pub fn assert_reaped(pid: u32) {
    assert!(!Path::new(&format!("/proc/{pid}")).exists(), "процесс {pid} не подобран");
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутация: проверка всегда проходит → красный.
    #[test]
    fn unreaped_process_is_noticed() {
        let mut child = Command::new("true").spawn().unwrap();
        let pid = child.id();
        // Работает он ещё или уже зомби — не подобран.
        assert!(std::panic::catch_unwind(|| assert_reaped(pid)).is_err());
        child.wait().unwrap();
        assert_reaped(pid);
    }
}
