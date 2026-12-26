use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::{HTTP_DRAIN_BOUND, log};

/// Сервер в своей задаче: HTTP отвечает и во время старта канала (R001), `core.sock` — пока
/// останавливаются модули.
pub(crate) struct Server {
    task: JoinHandle<std::io::Result<()>>,
    stop: oneshot::Sender<()>,
}

impl Server {
    pub fn spawn<F>(run: impl FnOnce(oneshot::Receiver<()>) -> F) -> Server
    where
        F: Future<Output = std::io::Result<()>> + Send + 'static,
    {
        let (stop, rx) = oneshot::channel();
        Server { task: tokio::spawn(run(rx)), stop }
    }

    /// Плавная остановка: новых соединений нет, простаивающие закрываются, идущие
    /// дожидаются — до `deadline`; не успели — их больше не ждут, доживают до выхода
    /// процесса. `None` — граница вышла.
    pub async fn stop(self, deadline: Instant) -> Option<std::io::Result<()>> {
        let _ = self.stop.send(());
        let abort = self.task.abort_handle();
        match tokio::time::timeout_at(deadline, self.task).await {
            Ok(r) => Some(r.unwrap_or_else(|e| Err(std::io::Error::other(e)))),
            Err(_) => {
                abort.abort();
                None
            }
        }
    }

    /// `stop` с итогом для кода выхода: граница вышла — предупреждение, не отказ.
    pub async fn stop_logged(self, deadline: Instant, what: &str) -> Result<(), String> {
        match self.stop(deadline).await {
            Some(r) => r.map_err(|e| format!("{what}: {e}")),
            None => {
                log::warn(format_args!("остановка: соединения {what} не закрылись за {HTTP_DRAIN_BOUND:?} — их не ждём"));
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Границы `Server::stop`: зависший сервер снимается ровно по сроку; успевший — его итог.
    #[tokio::test(start_paused = true)]
    async fn server_stop_bounded_or_result() {
        let hung = Server::spawn(|_rx| std::future::pending());
        let t0 = Instant::now();
        assert!(hung.stop(t0 + HTTP_DRAIN_BOUND).await.is_none());
        assert_eq!(t0.elapsed(), HTTP_DRAIN_BOUND);
        let quick = Server::spawn(|rx| async move {
            let _ = rx.await;
            tokio::time::sleep(HTTP_DRAIN_BOUND / 2).await;
            Err(std::io::Error::other("x"))
        });
        let t0 = Instant::now();
        let r = quick.stop(t0 + HTTP_DRAIN_BOUND).await.unwrap();
        assert_eq!(r.unwrap_err().to_string(), "x");
        assert_eq!(t0.elapsed(), HTTP_DRAIN_BOUND / 2);
    }
}
