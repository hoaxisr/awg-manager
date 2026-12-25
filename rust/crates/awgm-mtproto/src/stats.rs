//! Локальный Unix-сокет статистики `0600` (`mtproto-stats.sock`, `B41`).
//!
//! Отдаёт живой счётчик активных соединений `{"connectedCount":<u64>}\n` по
//! запросу без фонового опроса и таймеров. Секреты и id пользователей в ответ
//! не попадают.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio_util::sync::CancellationToken;

use crate::guard::ServerClientGuard;

/// Имя файла сокета статистики по умолчанию внутри `AWGM_RUN_DIR`.
pub const MTPROTO_STATS_SOCK: &str = "mtproto-stats.sock";

/// Запущенный сервер статистики на Unix-сокете `0600`.
pub struct StatsServer {
    cancel: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
    path: PathBuf,
}

impl StatsServer {
    /// Определяет целевой путь сокета (`explicit` или `$AWGM_RUN_DIR/mtproto-stats.sock`).
    pub fn resolve_path(explicit: Option<&Path>, run_dir: Option<&Path>) -> Option<PathBuf> {
        if let Some(path) = explicit {
            return Some(path.to_path_buf());
        }
        run_dir.map(|dir| dir.join(MTPROTO_STATS_SOCK))
    }

    /// Открывает Unix-сокет `0600` (отклоняя симлинки в родительском каталоге).
    pub fn start(path: PathBuf, guard: Arc<ServerClientGuard>) -> Result<Self, &'static str> {
        let Some(parent) = path.parent() else {
            return Err("start_failed");
        };
        let parent_meta = fs::symlink_metadata(parent).map_err(|_| "start_failed")?;
        if parent_meta.file_type().is_symlink() || !parent_meta.file_type().is_dir() {
            return Err("start_failed");
        }
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.file_type().is_dir() {
                return Err("start_failed");
            }
            fs::remove_file(&path).map_err(|_| "start_failed")?;
        }
        let listener = UnixListener::bind(&path).map_err(|_| "start_failed")?;
        if fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).is_err() {
            let _ = fs::remove_file(&path);
            return Err("start_failed");
        }
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = task_cancel.cancelled() => break,
                    res = listener.accept() => {
                        let Ok((mut stream, _)) = res else { break };
                        let connected_count = guard.active_connections_total();
                        let line = format!("{{\"connectedCount\":{connected_count}}}\n");
                        let _ = stream.write_all(line.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    }
                }
            }
        });
        Ok(Self {
            cancel,
            task: Some(task),
            path,
        })
    }

    /// Останавливает задачу приёма и удаляет файл сокета.
    pub async fn stop(mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_millis(500), task).await;
        }
        let _ = fs::remove_file(&self.path);
    }
}

impl Drop for StatsServer {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::io::AsyncReadExt;
    use tokio::net::UnixStream;

    use super::{MTPROTO_STATS_SOCK, StatsServer};
    use crate::guard::{ClientSpec, ConnKind, ServerClientGuard};

    fn unique_dir(tag: &str) -> std::path::PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("awgm-mtproto-stats-{}-{tag}-{id}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stats_socket_reports_live_connected_count_and_cleans_up() {
        let dir = unique_dir("live");
        let sock_path = dir.join(MTPROTO_STATS_SOCK);
        let guard = ServerClientGuard::new(Duration::from_secs(15));
        guard.sync_clients(&[ClientSpec {
            id: "u1".to_owned(),
            max_ips: 0,
        }]);

        let server = StatsServer::start(sock_path.clone(), std::sync::Arc::clone(&guard))
            .expect("stats socket starts");
        let mode = fs::symlink_metadata(&sock_path)
            .expect("sock meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let read_count = || async {
            let mut stream = UnixStream::connect(&sock_path).await.expect("connect");
            let mut out = String::new();
            stream.read_to_string(&mut out).await.expect("read");
            out
        };

        assert_eq!(read_count().await, "{\"connectedCount\":0}\n");
        let lease = guard.acquire("u1", "127.0.0.1", ConnKind::Direct).expect("lease");
        assert_eq!(read_count().await, "{\"connectedCount\":1}\n");
        drop(lease);
        assert_eq!(read_count().await, "{\"connectedCount\":0}\n");

        server.stop().await;
        assert!(!sock_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
