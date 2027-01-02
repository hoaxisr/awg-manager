//! Держатель снимка: один на процесс, одно чтение таблицы за раз.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use awgm_proto::core::Core;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;

use crate::classify::Devices;
use crate::snapshot::{Snapshot, Summary};
use crate::sources::{self, Sources};

/// Строка таблицы — 200–400 байт: одно обращение к ядру Linux на сотню записей.
const READ_BUF: usize = 32 * 1024;

/// Роутер, каким его видит модуль помимо ядра панели; в тестах — свой.
pub struct System {
    pub conntrack: PathBuf,
    /// `/sys/class/net`.
    pub sysfs: PathBuf,
    pub addrs: fn() -> io::Result<Vec<(String, IpAddr)>>,
    /// DNS роутера.
    pub dns: SocketAddr,
    pub kill: Box<dyn Fn(u8, SocketAddr, SocketAddr) -> io::Result<()> + Send + Sync>,
}

impl System {
    pub fn router() -> System {
        System {
            conntrack: "/proc/net/nf_conntrack".into(),
            sysfs: "/sys/class/net".into(),
            addrs: awgm_net::device_addrs,
            dns: (Ipv4Addr::LOCALHOST, 53).into(),
            kill: Box::new(awgm_net::ctnl::delete),
        }
    }
}

#[derive(Default)]
struct Held {
    snap: Option<Snapshot>,
    /// Сколько раз панель закрывали: снимок, начатый до этого, уже не нужен.
    closed: u64,
}

pub struct Keeper {
    core: Core,
    pub system: System,
    held: Mutex<Held>,
    /// Занят, пока снимок строится; внутри — итог последнего построения для тех, кто его дождался.
    building: tokio::sync::Mutex<Option<Result<Summary, Fail>>>,
}

impl Keeper {
    pub fn new(core: Core, system: System) -> Arc<Keeper> {
        Arc::new(Keeper { core, system, held: Mutex::default(), building: Default::default() })
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        // Под замком только чтение готового и замена: отравить его нечем.
        self.held.lock().expect("снимок цел")
    }

    /// Новый снимок вместо прежнего; отказ прежний не трогает. Кто пришёл во время чтения, получает его итог.
    pub async fn take(self: Arc<Self>) -> Result<Summary, Fail> {
        let (mut last, waited) = match self.building.try_lock() {
            Ok(free) => (free, false),
            Err(_) => (self.building.lock().await, true),
        };
        // Оборванное чтение итога не оставляет — тогда читает дождавшийся.
        if waited && let Some(ready) = &*last {
            return ready.clone();
        }
        *last = None;
        let built = self.clone().build().await;
        *last = Some(built.clone());
        built
    }

    async fn build(self: Arc<Self>) -> Result<Summary, Fail> {
        let closed = self.held().closed;
        let known = sources::read(&self.core).await;
        let keeper = self.clone();
        let read = tokio::task::spawn_blocking(move || keeper.system.snapshot(known)).await;
        let snap = read.map_err(|e| Fail::common(Code::Internal, format!("чтение соединений оборвалось: {e}")))?.map_err(|e| {
            log::error(format_args!("{}: {e}", self.system.conntrack.display()));
            Fail::module(503, "connections.conntrack_unavailable", format!("список соединений роутера не читается: {e}"))
        })?;
        let sum = snap.summary();
        let mut held = self.held();
        if held.closed == closed {
            held.snap = Some(snap);
        }
        Ok(sum)
    }

    /// `f` — со снимком `id`.
    pub fn with<T>(&self, id: &str, f: impl FnOnce(&Snapshot) -> T) -> Result<T, Fail> {
        match &self.held().snap {
            Some(snap) if snap.id == id => Ok(f(snap)),
            _ => Err(Fail::module(404, "connections.snapshot_gone", "этого списка соединений уже нет: обновите его")),
        }
    }

    /// Правка снимка, какой бы он ни был.
    pub fn edit(&self, f: impl FnOnce(&mut Snapshot)) {
        if let Some(snap) = &mut self.held().snap {
            f(snap);
        }
    }

    /// Страница ушла от снимка `id`; другого это не касается.
    pub fn release(&self, id: &str) {
        self.held().snap.take_if(|s| s.id == id);
    }

    /// Панель закрыта у всех: снимок не нужен никому, и тот, что ещё строится.
    pub fn closed(&self) {
        let mut held = self.held();
        held.snap = None;
        held.closed += 1;
    }
}

impl System {
    fn snapshot(&self, mut known: Sources) -> io::Result<Snapshot> {
        let table = File::open(&self.conntrack)?;
        let names = ifindexes(&self.sysfs);
        let addrs = (self.addrs)();
        if let Some(e) = names.as_ref().err().or(addrs.as_ref().err()) {
            log::warn(format_args!("устройства роутера: {e}"));
            known.lacks_routes();
        }
        let devices = Devices { names: names.unwrap_or_default(), addrs: addrs.unwrap_or_default() };
        Snapshot::read(BufReader::with_capacity(READ_BUF, table), devices, known)
    }
}

fn ifindexes(sysfs: &Path) -> io::Result<HashMap<u32, String>> {
    let mut out = HashMap::new();
    for entry in std::fs::read_dir(sysfs)? {
        let entry = entry?;
        // Устройство могло пропасть между чтениями; рядом лежит и файл `bonding_masters`.
        let index = std::fs::read_to_string(entry.path().join("ifindex")).ok().and_then(|s| s.trim().parse().ok());
        if let (Some(index), Ok(name)) = (index, entry.file_name().into_string()) {
            out.insert(index, name);
        }
    }
    Ok(out)
}
