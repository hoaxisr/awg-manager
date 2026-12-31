//! Один туннель у [`super::Runner`]: что о нём известно ядру и его процесс.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitStatus;

use awgm_proto::child::{Process, ProcessError};
use awgm_proto::exit::ended;
use awgm_proto::tunnel::Tunnel;
use tokio::task::{JoinHandle, spawn_blocking};

/// То из записи ядра, от чего зависят процесс и страница.
#[derive(PartialEq)]
pub struct Seen {
    name: String,
    server: String,
    pub enabled: bool,
    pub relay_port: Option<u16>,
    pub endpoint: Option<SocketAddr>,
    pub wan: Option<String>,
}

impl Seen {
    pub fn of(t: &Tunnel) -> Seen {
        Seen {
            name: t.name.clone(),
            server: t.peer.endpoint.clone(),
            enabled: t.enabled,
            relay_port: t.relay_port,
            endpoint: t.endpoint,
            wan: t.active_wan.clone(),
        }
    }
}

/// С чем запущен процесс: сменилось — нужен новый. Без `Debug`: в `conf` ключ.
#[derive(Clone, PartialEq)]
pub struct Spec {
    pub engine: PathBuf,
    pub conf: String,
    /// Сменился выход — нужны новые сокеты (B45).
    pub wan: Option<String>,
}

pub struct Running {
    pub process: Process,
    pub run: u32,
    /// Когда запущен, секунды Unix.
    pub since: u64,
}

#[derive(Default)]
pub struct Unit {
    pub seen: Option<Seen>,
    pub running: Option<Running>,
    /// Останавливаемый: остаётся здесь, пока не вышел, и когда ждавший его проход бросили.
    leaving: Option<JoinHandle<Result<ExitStatus, ProcessError>>>,
    /// С чем запускали последним — и у работающего, и у отказавшего.
    pub launched: Option<Spec>,
    /// Немедленный перезапуск уже был (B48).
    pub spent: bool,
}

impl Unit {
    pub fn runs(&self, run: u32) -> bool {
        self.running.as_ref().is_some_and(|r| r.run == run)
    }

    /// Начать остановку (B51); ждёт её [`Unit::stop`].
    pub fn leave(&mut self) {
        if let Some(Running { process, .. }) = self.running.take() {
            self.leaving = Some(spawn_blocking(move || process.shutdown()));
        }
    }

    /// Процесса нет и порт свободен; как он кончился, если был.
    pub async fn stop(&mut self) -> Option<String> {
        self.leave();
        let how = self.leaving.as_mut()?.await;
        self.leaving = None;
        Some(match how {
            Ok(Ok(status)) => format!("движок завершился ({})", ended(Some(status))),
            Ok(Err(e)) => e.to_string(),
            Err(_) => "движок завершился".to_owned(),
        })
    }
}
