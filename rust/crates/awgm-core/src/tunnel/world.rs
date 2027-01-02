//! Окружение шагов туннеля: канал NDMS, `core.json`, команды ядра, резолвер, netlink — и
//! отчёт шага о том, что ушло в систему (задаче туннеля это нужно и при отказе).

use std::path::PathBuf;
use std::sync::Arc;

use super::checks::Checks;
use super::probe::{NetProbe, Probe};
use super::reason::Reason;
use super::route::{Resolve, SysResolve};
use super::speed::Speed;
use crate::bus::Bus;
use crate::data::CoreData;
use crate::ndms::facade::Ndms;
use crate::ndms::firmware::Release;
use crate::store::StoreHandle;
use crate::sys::exec::{EXEC_TIMEOUT, Runner, SysRunner};
use crate::sys::kmod::Kmod;
use awgm_net::wgnl::{Netlink, WgRead};

/// Что ушло в систему за шаг.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sent {
    /// Ушла хоть одна команда в NDMS или ядро.
    pub any: bool,
    /// Последняя `own.up` (`true`) / `own.down` (`false`), которая могла примениться:
    /// принята или без ответа (обрыв, таймаут). Отказ NDMS значение не меняет — команда не
    /// применена и «нашей последней» не становится (ревью T4).
    pub updown: Option<bool>,
    /// Команда `updown` осталась без ответа (обрыв, таймаут) и была последней командой
    /// шага: хук с её уровнем доказывает, что шаг применился целиком, и снимает причину
    /// `Ndms` (задача 13, ревью T7, I1). За ней шаг слал бы ещё (маршрут, серверы имён,
    /// снос) — `false`: причина остаётся, повтор — по таблице.
    pub lost: bool,
    /// Записи nativewg ушёл MTU, принят он или нет (`observe::router_mtu`).
    pub mtu: bool,
}

#[derive(Debug)]
pub struct Report<T> {
    pub result: Result<T, Reason>,
    pub sent: Sent,
}

#[derive(Clone)]
pub struct World {
    pub ndms: Ndms,
    pub store: StoreHandle<CoreData>,
    pub run: Arc<dyn Runner>,
    pub dns: Arc<dyn Resolve>,
    pub wg: Arc<dyn WgRead>,
    pub kmod: Arc<Kmod>,
    /// В проде — `/sys/class/net`.
    pub sysfs: PathBuf,
    /// В проде — `/proc`.
    pub proc: PathBuf,
    pub release: Option<Release>,
    /// Шина событий ядра: `tunnel.changed`, `iface.changed`.
    pub bus: Bus,
    pub probe: Arc<dyn Probe>,
    pub checks: Checks,
    pub speed: Speed,
    /// Очередь к политикам доступа: чтение, команды по нему и запись об удержании — одним куском.
    pub policy_lock: Arc<tokio::sync::Mutex<()>>,
}

impl World {
    /// Настоящая система; `sys` — sysfs и proc.
    pub fn system(ndms: Ndms, store: StoreHandle<CoreData>, kmod: Kmod, sys: (PathBuf, PathBuf), release: Option<Release>, bus: Bus, speed: Speed) -> World {
        World {
            ndms,
            store,
            run: Arc::new(SysRunner { timeout: EXEC_TIMEOUT }),
            dns: Arc::new(SysResolve),
            wg: Arc::new(Netlink),
            kmod: Arc::new(kmod),
            sysfs: sys.0,
            proc: sys.1,
            release,
            bus,
            probe: Arc::new(NetProbe::new(Arc::new(SysResolve))),
            checks: Checks::default(),
            speed,
            policy_lock: Arc::default(),
        }
    }
}

/// Мир на `FakeNdms`: канал с читателем spool в `<dir>/spool`, `core.json`, sysfs и proc —
/// в `dir`; модуль ядра загружен; проба туннеля висит. Запросы старта канала у фейка забыты.
#[cfg(test)]
pub(crate) async fn test_world(
    fake: &crate::testutil::FakeNdms,
    dir: &crate::testutil::TmpDir,
) -> (World, Arc<crate::sys::exec::Recorder>, Arc<super::route::FakeResolve>, Arc<awgm_net::wgnl::FakeWg>) {
    use crate::ndms::facade::{self, NdmsConfig};
    use crate::ndms::transport::RciConfig;

    let sysfs = dir.join("sysfs");
    let proc = dir.join("proc");
    let kmod = Kmod::new(dir.join("kmod"), dir.join("sys_module"), proc.clone(), Some("KN-1810".into()));
    for d in [&sysfs, &proc, &kmod.sys_module.join(crate::sys::kmod::MODULE)] {
        std::fs::create_dir_all(d).unwrap();
    }
    let cfg = NdmsConfig {
        rci: RciConfig { addr: fake.addr(), ..RciConfig::router() },
        bus_socket: dir.join("no-bus.sock"),
        spool: Arc::new(crate::ndms::hooks::SpoolLock::take(dir.join("spool")).unwrap()),
        ndm_dir: dir.join("ndm"),
        sysfs: sysfs.clone(),
        uptime: || Some(100.0),
    };
    let store = crate::store::load::<CoreData>(dir.join("core.json"), crate::data::CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
    let (running, hooks) = facade::start(cfg, store.clone()).await.unwrap();
    // Брошенный приёмник хуков насос пропускает — карта ведётся дальше.
    drop(hooks);
    let ndms = running.ndms.clone();
    // `Running` живёт до конца рантайма теста: брошенный остановил бы читателя spool.
    tokio::spawn(async move {
        let _running = running;
        std::future::pending::<()>().await
    });
    let rec = Arc::new(crate::sys::exec::Recorder::default().with_sysfs(&sysfs));
    let dns = Arc::new(super::route::FakeResolve::default());
    let wg = Arc::new(awgm_net::wgnl::FakeWg::default());
    fake.clear();
    let bus = Bus::new("test".into());
    let w = World {
        ndms,
        store,
        run: rec.clone(),
        dns: dns.clone(),
        wg: wg.clone(),
        kmod: Arc::new(kmod),
        sysfs,
        proc,
        release: None,
        bus: bus.clone(),
        probe: Arc::new(super::probe::FakeProbe::default()),
        checks: Checks::default(),
        speed: Speed::new(&dir.join("root"), bus),
        policy_lock: Arc::default(),
    };
    (w, rec, dns, wg)
}

/// Включённый nativewg-туннель `id` с проверкой по адресу `a.example`; его интерфейс поднят, карта это знает.
/// До запуска супервизора: связь с системой (`Link`) ставит только этот модуль.
#[cfg(test)]
pub(crate) async fn test_up(w: &World, fake: &crate::testutil::FakeNdms, id: &'static str) {
    use super::link::Link;
    use super::record::{self, Backend, TunnelCreate};
    use awgm_proto::check::CheckEdit;
    let iface = serde_json::json!({
        "description": format!("tun [awgm:{id}]"), "state": "up", "summary": {"layer": {"conf": "running"}}, "conf-layer": "running"
    });
    fake.set_iface("Wireguard2", iface);
    w.ndms.ifaces().mark_dirty();
    w.ndms.ifaces().snapshot(std::time::Duration::MAX).await.unwrap();
    let link = Link::from_system(Backend::NativeWg, "Wireguard2".into(), "nwg2".into());
    let check = CheckEdit { target: Some("a.example".into()), ..CheckEdit::default() };
    test_record(w, id, TunnelCreate { enabled: true, backend: Backend::NativeWg, check: Some(check), ..record::sample("tun") }, Some(link)).await;
}

/// Запись туннеля мимо супервизора.
#[cfg(test)]
pub(crate) async fn test_record(w: &World, id: &'static str, c: super::record::TunnelCreate, link: Option<super::link::Link>) {
    use super::record::{self, TunnelId};
    w.store
        .update(move |d| {
            let id: TunnelId = id.parse().unwrap();
            record::create(d, id.clone(), c, None, 1)?;
            record::set_link(d, &id, link)
        })
        .await
        .unwrap();
}

/// Туннель с интерфейсом `ndms`, удержанный в политиках: политика и место.
#[cfg(test)]
pub(crate) async fn test_held(w: &World, id: &'static str, ndms: &'static str, holds: &[(&'static str, u32)]) {
    use super::link::Link;
    use super::record::{self, Backend, PolicyHold, TunnelCreate};
    let link = Link::from_system(Backend::NativeWg, ndms.into(), ndms.to_lowercase());
    test_record(w, id, TunnelCreate { backend: Backend::NativeWg, ..record::sample("Германия") }, Some(link)).await;
    let holds = holds.iter().map(|(p, order)| PolicyHold { policy: (*p).into(), name: (*p).into(), order: *order }).collect();
    w.store.update(move |d| record::set_holds(d, &id.parse().unwrap(), holds)).await.unwrap();
}

/// Удержания туннеля: политика и место.
#[cfg(test)]
pub(crate) fn test_holds(w: &World, id: &str) -> Vec<(String, u32)> {
    w.store.get().tunnels.get(&id.parse().unwrap()).unwrap().holds().iter().map(|h| (h.policy.clone(), h.order)).collect()
}
