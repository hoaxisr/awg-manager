//! Туннели модулей на странице «Туннели» (MODULES.md §6): поднимает и держит их модуль, ядро показывает их рядом со
//! своими, снимает счётчики и передаёт переключатель. Список ядро читает, когда модуль заработал и когда он сообщил о
//! перемене; таймера нет.

mod check;
mod read;
mod reads;
pub mod record;
mod view;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use awgm_proto::TUNNELS_PATH;
use awgm_proto::card::cut;
use awgm_proto::error::Code;
use awgm_proto::events::{CoreEvent, HookName, ModuleState};
use awgm_proto::guest_tunnel::{GuestTunnel, GuestTunnelId, SetEnabled};
use awgm_proto::name::ModuleName;
use awgm_proto::tunnel::AnyTunnelId;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use super::wan::Wans;
use super::world::World;
use crate::bus::{Event, Key, Resource};
use crate::data::CoreData;
use crate::http::ApiError;
use crate::log;
use crate::module::{Modules, ask};
use crate::ndms::ifaces::Map;
use crate::ndms::write::escape;
use crate::sys::sync::lock;
use awgm_net::wgnl::iface_bytes;
use reads::Reads;
use record::GuestRecord;
pub use view::View;

/// Причина отказа в журнале, символов: в ней бывает и тело ответа модуля.
const WHY_MAX: usize = 300;

/// Причина отказа модуля — для журнала.
pub(super) fn why(e: &str) -> String {
    escape(&cut(e, WHY_MAX))
}

#[derive(Clone)]
pub struct Guests(Arc<Inner>);

struct Inner {
    w: World,
    modules: Modules,
    /// Последний принятый список каждого модуля.
    seen: Mutex<BTreeMap<ModuleName, Listed>>,
    /// Проверки связи — по записям. Замок берут последним.
    runs: Mutex<BTreeMap<GuestTunnelId, check::Run>>,
    /// Цикл проверок сверяет цели и сроки.
    wake: Notify,
}

struct Listed {
    /// Дал его нынешний процесс модуля.
    fresh: bool,
    tunnels: Vec<Guest>,
}

#[derive(Clone)]
struct Guest {
    t: GuestTunnel,
    /// Интерфейс — с меткой модуля; `None` — не выяснено.
    own: Option<bool>,
}

impl Guest {
    fn interface(&self) -> Option<&str> {
        self.t.interface.as_deref().filter(|_| self.own == Some(true))
    }
}

/// Запись и то, что о туннеле известно сверх неё; второе — `fresh`.
type Row = (GuestTunnelId, GuestRecord, Option<(Guest, bool)>);

impl Guests {
    pub fn new(w: World, modules: Modules) -> Guests {
        Guests(Arc::new(Inner { w, modules, seen: Mutex::default(), runs: Mutex::default(), wake: Notify::new() }))
    }

    /// Задача чтения списков — сразу у работающих, дальше по шине — и проверок связи. `wans` — выходы роутера в
    /// интернет: без них провал туннеля не засчитывается.
    pub fn start(&self, wans: watch::Receiver<Wans>) -> JoinHandle<()> {
        // Подписка — до списка модулей: заработавший между ними не потерян.
        let (g, mut tap) = (self.clone(), self.0.w.bus.tap());
        let checks = self.clone().check_loop(wans);
        let lists = async move {
            let mut reads = Reads::new(g.clone());
            for m in g.0.modules.list() {
                g.want(&mut reads, &m.name);
            }
            loop {
                tokio::select! {
                    e = tap.recv() => match e {
                        Some(e) => g.heard(&e, &mut reads),
                        None => return,
                    },
                    () = reads.landed() => {}
                }
            }
        };
        tokio::spawn(async { tokio::join!(lists, checks); })
    }

    pub(super) fn modules(&self) -> &Modules {
        &self.0.modules
    }

    fn want(&self, reads: &mut Reads, name: &ModuleName) {
        if self.declares(name) && self.0.modules.state(name.as_str()) == Some(ModuleState::Running) {
            reads.want(name);
        }
    }

    fn declares(&self, name: &ModuleName) -> bool {
        self.0.modules.manifest(name.as_str()).is_some_and(|m| m.tunnels)
    }

    fn heard(&self, e: &Event, reads: &mut Reads) {
        match e {
            Event::Core(CoreEvent::ModuleChanged { name, state }) if self.declares(name) => {
                if *state == ModuleState::Running {
                    reads.want(name);
                } else {
                    reads.forget(name);
                    if let Some(l) = lock(&self.0.seen).get_mut(name) {
                        l.fresh = false;
                    }
                }
                self.changed("module");
            }
            Event::Invalidated { resource: k @ Key::Module(_), .. } => {
                if let Some(Ok(name)) = k.as_str().strip_suffix(".tunnels").map(str::parse) {
                    self.want(reads, &name);
                }
            }
            Event::Core(CoreEvent::IfaceChanged { id, hook }) => {
                let mut seen = lock(&self.0.seen);
                let mut of = seen.values_mut().flat_map(|l| &mut l.tunnels).filter(|g| g.t.interface.as_ref() == Some(id)).peekable();
                // Устройство ядра могло появиться только сейчас.
                if of.peek().is_some() {
                    self.0.wake.notify_one();
                }
                let gone = *hook == HookName::IfDestroyed && of.filter_map(|g| g.own.take()).count() > 0;
                drop(seen);
                if gone {
                    self.changed("interface");
                }
            }
            _ => {}
        }
    }

    /// Перемена видна панели и, может быть, меняет то, что проверяется.
    fn changed(&self, reason: &str) {
        self.0.wake.notify_one();
        self.0.w.bus.publish(Event::Invalidated { resource: Resource::ModuleTunnels.into(), reason: reason.to_owned() });
    }

    /// Прочитать список модуля и принять его. Отказ оставляет прежний.
    async fn read(&self, name: ModuleName) {
        let Some(m) = self.0.modules.manifest(name.as_str()) else { return };
        let list = match read::list(&self.0.modules, &m).await {
            Ok(l) => l.tunnels,
            Err(e) => return log::warn(format_args!("компонент {name}: список туннелей не принят: {}", why(&e))),
        };
        let (n, listed) = (name.clone(), list.clone());
        if let Err(e) = self.update(move |d| record::sync(d, &n, &listed)).await {
            return log::error(format_args!("компонент {name}: список туннелей не сохранён: {e}"));
        }
        self.accept(name, list).await;
        self.changed("listed");
    }

    /// Метку спрашивают о тех интерфейсах, о которых прошлый список её не выяснил; у роутера — одно чтение на все.
    async fn accept(&self, name: ModuleName, list: Vec<GuestTunnel>) {
        let known = |old: Option<&Listed>, t: &GuestTunnel| old?.tunnels.iter().find(|g| g.t.id == t.id && g.t.interface == t.interface)?.own;
        let asked = {
            let seen = lock(&self.0.seen);
            list.iter().any(|t| t.interface.is_some() && known(seen.get(&name), t).is_none())
        };
        let map = if asked { self.0.w.ndms.ifaces().confirm_all().await.map_err(|e| e.to_string()) } else { Ok(Map::default()) };
        if let Err(e) = &map {
            log::warn(format_args!("компонент {name}: интерфейсы туннелей не проверены: {}", escape(e)));
        }
        let judge = |t: &GuestTunnel| {
            let (i, map) = (t.interface.as_ref()?, map.as_ref().ok()?);
            let (own, why) = match read::proven(&self.0.w.ndms, map, &name, i) {
                Ok(()) => return Some(true),
                Err((foreign, why)) => (foreign.then_some(false), why),
            };
            log::warn(format_args!("компонент {name}: туннель {}: интерфейс {} не принят: {}", t.id, escape(i), escape(&why)));
            own
        };
        let mut seen = lock(&self.0.seen);
        let old = seen.get(&name);
        let tunnels = list.into_iter().map(|t| Guest { own: known(old, &t).or_else(|| judge(&t)), t }).collect();
        seen.insert(name.clone(), Listed { fresh: true, tunnels });
    }

    async fn update(&self, f: impl FnOnce(&mut CoreData) + Send + 'static) -> Result<(), String> {
        let done = self.0.w.store.update(move |d| {
            f(d);
            Ok::<_, Infallible>(())
        });
        done.await.map(drop).map_err(|e| e.to_string())
    }

    /// Туннели установленных модулей: по записям, чтобы строка была и у остановленного.
    fn rows(&self) -> Vec<Row> {
        let (snap, seen) = (self.0.w.store.get(), lock(&self.0.seen));
        let of = |id: &GuestTunnelId| {
            let l = seen.get(&id.module)?;
            let running = self.0.modules.state(id.module.as_str()) == Some(ModuleState::Running);
            Some((l.tunnels.iter().find(|g| g.t.id == id.own)?.clone(), l.fresh && running))
        };
        snap.guest_tunnels.iter().filter(|(id, _)| self.shows(&id.module)).map(|(id, r)| (id.clone(), r.clone(), of(id))).collect()
    }

    /// Установлен и туннели показывает. Манифеста не прочитать — строки прежние.
    fn shows(&self, name: &ModuleName) -> bool {
        self.0.modules.has(name) && self.0.modules.manifest(name.as_str()).is_none_or(|m| m.tunnels)
    }

    /// Устройство ядра туннеля работающего модуля; `map` — карта как есть: её ведут хуки.
    fn dev(&self, map: &Map, known: Option<&(Guest, bool)>) -> Option<String> {
        let (g, _) = known.filter(|(_, fresh)| *fresh)?;
        self.0.w.ndms.ifaces().kernel_name(map.get(g.interface()?)?)
    }

    fn bytes(&self, map: &Map, known: Option<&(Guest, bool)>) -> Option<[u64; 2]> {
        iface_bytes(&self.0.w.sysfs, &self.dev(map, known)?).map(|(rx, tx)| [rx, tx])
    }

    async fn map(&self) -> Map {
        // Карту держит задача канала: нет её — ядро останавливается.
        self.0.w.ndms.ifaces().current().await.unwrap_or_default()
    }

    pub async fn views(&self) -> Vec<View> {
        let map = self.map().await;
        let common = self.common();
        let view = |(id, r, known): Row| {
            let bytes = self.bytes(&map, known.as_ref());
            let module_state = self.0.modules.state(id.module.as_str())?;
            let told = known.as_ref().filter(|(_, fresh)| *fresh).map(|(g, _)| &g.t);
            let last = known.as_ref().map(|(g, _)| g);
            Some(View {
                check: self.check_of(&id, &r.check, &common),
                module: id.module.clone(),
                id,
                module_state,
                name: r.name,
                kind: r.kind,
                enabled: last.map(|g| g.t.enabled),
                state: told.map(|t| t.state),
                note: told.and_then(|t| t.note.clone()),
                interface: last.and_then(Guest::interface).map(str::to_owned),
                href: last.and_then(|g| g.t.href.clone()),
                rx: bytes.map(|b| b[0]),
                tx: bytes.map(|b| b[1]),
            })
        };
        self.rows().into_iter().filter_map(view).collect()
    }

    /// Для опроса трафика: устройство ядра и счётчики. Туннель без них стоит, а не удалён.
    pub async fn counters(&self) -> Vec<(AnyTunnelId, Option<String>, Option<[u64; 2]>)> {
        let map = self.map().await;
        let one = |(id, _, known): Row| (id.into(), self.dev(&map, known.as_ref()), self.bytes(&map, known.as_ref()));
        self.rows().into_iter().map(one).collect()
    }

    fn known(&self, id: &GuestTunnelId) -> Result<(), ApiError> {
        let is = self.shows(&id.module) && self.0.w.store.get().guest_tunnels.contains_key(id);
        is.then_some(()).ok_or_else(|| ApiError::new(Code::NotFound, format!("туннеля {id} нет")))
    }

    /// Передать переключатель модулю. Своей памяти ядро по ответу не меняет: новое положение придёт списком.
    pub async fn set_enabled(&self, id: &GuestTunnelId, enabled: bool) -> Response {
        if let Err(e) = self.known(id) {
            return e.into_response();
        }
        let path = format!("{TUNNELS_PATH}/{}/enabled", id.own);
        let r = ask::post(&self.0.modules, id.module.as_str(), &path, &SetEnabled { enabled }).await;
        if r.status().is_success() { StatusCode::NO_CONTENT.into_response() } else { r }
    }

    /// Модуль удаляют: забыть его список, с `settings` — и записи.
    pub async fn forget(&self, module: &ModuleName, settings: bool) -> Result<(), String> {
        lock(&self.0.seen).remove(module);
        if settings {
            let m = module.clone();
            self.update(move |d| record::forget_module(d, &m)).await?;
        }
        self.changed("removed");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
