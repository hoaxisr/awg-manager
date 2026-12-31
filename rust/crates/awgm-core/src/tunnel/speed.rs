//! Замер скорости туннеля (pingcheck B22): `iperf3`, привязанный к устройству туннеля. Один на ядро; ход и итог —
//! потоком панели `speedtest`, пока есть зритель. Процесс кончается не позже срока, отмены, остановки туннеля и ядра.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::watch;

use super::iperf::{self, Direction, Goal, Line};
use super::record::TunnelId;
use crate::bus::{Bus, Event};
use crate::sys::exec::{self, Cmd, ExecError};
use crate::sys::sync::lock;

/// Ставит пользователь: пакет Entware или компонент прошивки «iPerf3»; берётся первый, который есть.
const IPERF3: [&str; 2] = ["/opt/bin/iperf3", "/usr/bin/iperf3"];
/// Замер целиком, вместе с подключением к серверу.
const BOUND: Duration = Duration::from_secs(25);

/// Идущий замер — тело события `speedtest` на каждую секунду и `running` в ответе ручки.
#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    /// Туннель: свой или роутера.
    id: String,
    direction: Direction,
    /// Последняя секунда; до первой полей нет.
    #[serde(flatten)]
    last: Option<Second>,
}

#[derive(Debug, Clone, Serialize)]
struct Second {
    second: u32,
    mbps: f64,
}

/// Последнее событие замера.
#[derive(Serialize)]
struct Done {
    id: String,
    direction: Direction,
    done: bool,
    #[serde(flatten)]
    end: End,
    /// Только с `error`: сервер занят.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    busy: bool,
}

/// Одно поле итога.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum End {
    Mbps(f64),
    Error(String),
    Cancelled(bool),
}

/// Тело `GET /api/speedtest`.
#[derive(Serialize)]
pub struct View {
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    running: Option<Progress>,
}

/// Почему замер прерван.
#[derive(Clone, Copy)]
enum Stop {
    User,
    Tunnel,
}

/// Прервать замер; причина — та, что пришла первой.
fn interrupt(stop: &watch::Sender<Option<Stop>>, why: Stop) {
    stop.send_if_modified(|w| {
        let first = w.is_none();
        if first {
            *w = Some(why);
        }
        first
    });
}

struct Slot {
    run: Progress,
    stop: watch::Sender<Option<Stop>>,
}

#[derive(Clone)]
pub struct Speed {
    bins: [PathBuf; 2],
    bus: Bus,
    slot: Arc<Mutex<Option<Slot>>>,
}

impl Speed {
    /// `root` — `--sys-root`.
    pub fn new(root: &Path, bus: Bus) -> Speed {
        Speed { bins: IPERF3.map(|bin| crate::under(root, bin)), bus, slot: Arc::default() }
    }

    pub fn available(&self) -> bool {
        self.bin().is_some()
    }

    fn bin(&self) -> Option<&Path> {
        let runs = |bin: &&PathBuf| std::fs::metadata(bin).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        self.bins.iter().find(runs).map(PathBuf::as_path)
    }

    pub fn view(&self) -> View {
        View { available: self.available(), running: lock(&self.slot).as_ref().map(|s| s.run.clone()) }
    }

    /// Занять единственное место; `None` — замер уже идёт.
    pub fn claim(&self, id: String, direction: Direction) -> Option<Claim> {
        let mut slot = lock(&self.slot);
        if slot.is_some() {
            return None;
        }
        let (stop, stopped) = watch::channel(None);
        *slot = Some(Slot { run: Progress { id: id.clone(), direction, last: None }, stop });
        Some(Claim { id, direction, stopped, speed: self.clone() })
    }

    /// Отмена; возврат — когда процесса уже нет.
    pub async fn cancel(&self) {
        let stop = lock(&self.slot).as_ref().map(|s| s.stop.clone());
        if let Some(stop) = stop {
            interrupt(&stop, Stop::User);
            stop.closed().await;
        }
    }

    /// Туннель останавливается: его замер прерван. Конца процесса не ждёт.
    pub(super) fn halt(&self, id: &TunnelId) {
        if let Some(s) = lock(&self.slot).as_ref().filter(|s| s.run.id == id.to_string()) {
            interrupt(&s.stop, Stop::Tunnel);
        }
    }

    fn tell(&self, event: &impl Serialize) {
        if self.bus.viewers() {
            let data = serde_json::to_value(event).expect("числа и строки");
            self.bus.publish(Event::Stream { name: "speedtest".to_owned(), data });
        }
    }
}

/// Занятое место: брошено — свободно.
pub struct Claim {
    id: String,
    direction: Direction,
    /// Закрыт — места больше никто не держит (`Speed::cancel`).
    stopped: watch::Receiver<Option<Stop>>,
    speed: Speed,
}

impl Drop for Claim {
    fn drop(&mut self) {
        *lock(&self.speed.slot) = None;
    }
}

impl Claim {
    /// Запустить замер через устройство `dev`; конца не ждёт.
    pub fn start(self, goal: &Goal, dev: &str) {
        let cmd = Cmd { program: "iperf3", args: goal.args(dev), stdin: None };
        tokio::spawn(async move {
            let (end, busy) = self.measure(&cmd).await;
            let done = Done { id: self.id.clone(), direction: self.direction, done: true, end, busy };
            let speed = self.speed.clone();
            // Раньше итога: увидевший его вправе сразу начать следующий замер.
            drop(self);
            speed.tell(&done);
        });
    }

    /// Итог и занят ли сервер.
    async fn measure(&self, cmd: &Cmd) -> (End, bool) {
        let mut stopped = self.stopped.clone();
        let cut = async {
            tokio::select! {
                _ = stopped.wait_for(Option::is_some) => {}
                () = tokio::time::sleep(BOUND) => {}
            }
        };
        let (mut sent, mut received, mut error) = (None, None, None);
        // Был при запросе; удалили с тех пор — итогом станет отказ запуска.
        let bin = self.speed.bin().unwrap_or(&self.speed.bins[0]);
        let r = exec::stream(bin, cmd, cut, |l| match iperf::parse(l) {
            Some(Line::Second { second, mbps }) => self.second(Second { second, mbps }),
            Some(Line::Total { receiver: true, mbps }) => received = Some(mbps),
            Some(Line::Total { receiver: false, mbps }) => sent = Some(mbps),
            None => error = error.take().or_else(|| iperf::error(l).map(str::to_owned)),
        })
        .await;
        let failed = match r {
            Ok(()) => {
                let total = received.or(sent.filter(|_| self.direction == Direction::Upload));
                return (total.map_or_else(|| End::Error("iperf3 не сообщил итог замера".to_owned()), End::Mbps), false);
            }
            Err(e) => e,
        };
        let mut busy = false;
        let why = match (*self.stopped.borrow(), failed) {
            (Some(Stop::User), _) => return (End::Cancelled(true), false),
            (Some(Stop::Tunnel), _) => "Туннель остановлен во время замера".to_owned(),
            (None, ExecError::Timeout { .. }) => format!("Замер не закончился за {} секунд", BOUND.as_secs()),
            (None, ExecError::Failed { code, stderr, .. }) => {
                let said = error.as_deref().or(iperf::error(&stderr));
                busy = said.is_some_and(iperf::busy);
                said.map_or_else(|| format!("iperf3 завершился с ошибкой (код {code})"), iperf::words)
            }
            (None, ExecError::Spawn { .. } | ExecError::TooLong { .. }) => "iperf3 не запускается: установите его заново".to_owned(),
        };
        (End::Error(why), busy)
    }

    fn second(&self, last: Second) {
        let run = Progress { id: self.id.clone(), direction: self.direction, last: Some(last) };
        if let Some(s) = lock(&self.speed.slot).as_mut() {
            s.run = run.clone();
        }
        self.speed.tell(&run);
    }
}

#[cfg(test)]
pub(crate) mod kit;
