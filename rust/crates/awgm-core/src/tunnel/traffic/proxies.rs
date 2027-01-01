//! Прокси модулей в опросе трафика (MODULES.md §6). Байты считает модуль, своего таймера у него нет: спрашивает ядро,
//! вместе с чтением счётчиков туннелей.

use std::collections::{BTreeMap, BTreeSet};

use awgm_proto::TRAFFIC_PATH;
use awgm_proto::events::ModuleState;
use awgm_proto::guest_tunnel::BODY_MAX;
use awgm_proto::name::ModuleName;
use awgm_proto::proxy_traffic::{ProxyLine, ProxyTraffic, Uplink};
use serde::Serialize;
use tokio::task::JoinSet;

use super::{Key, Read};
use crate::log;
use crate::module::{Modules, ask};
use crate::tunnel::guest::why;

/// Прокси для панели; ряд — под тем же ключом.
#[derive(Clone, Serialize)]
pub(super) struct Proxy {
    id: Key,
    name: String,
    href: String,
    /// Через кого прокси выходит сам: в счётчиках хозяина этот трафик уже есть.
    #[serde(skip_serializing_if = "Option::is_none")]
    through: Option<Key>,
}

pub(super) struct Proxies {
    modules: Modules,
    /// Последний принятый ответ каждого модуля.
    seen: BTreeMap<ModuleName, ProxyTraffic>,
    /// Последний отказ: опрос частый, та же причина в журнал второй раз не идёт.
    refused: BTreeMap<ModuleName, String>,
}

impl Proxies {
    pub fn new(modules: Modules) -> Proxies {
        Proxies { modules, seen: BTreeMap::new(), refused: BTreeMap::new() }
    }

    /// Спросить работающие модули, всех сразу: молчащий держит чтение не дольше `ask::read`. Строки неответивших — без
    /// счётчиков, удалённых — забыты.
    pub async fn read(&mut self) -> Vec<Read> {
        // Манифеста не прочитать — модуль есть, строки прежние.
        let gone = |m: &Modules, n: &ModuleName| !m.has(n) || m.manifest(n.as_str()).is_some_and(|m| !m.traffic);
        self.seen.retain(|n, _| !gone(&self.modules, n));
        self.refused.retain(|n, _| !gone(&self.modules, n));
        let mut asks = JoinSet::new();
        for i in self.modules.list().into_iter().filter(|i| i.state == ModuleState::Running) {
            let Some(manifest) = i.manifest.filter(|m| m.traffic) else { continue };
            let modules = self.modules.clone();
            asks.spawn(async move {
                let body = ask::read(&modules, i.name.as_str(), TRAFFIC_PATH, BODY_MAX).await;
                (i.name, body.and_then(|b| ProxyTraffic::parse(&b, &manifest)))
            });
        }
        let mut fresh = BTreeSet::new();
        for (name, got) in asks.join_all().await {
            match got {
                Ok(t) => {
                    self.refused.remove(&name);
                    self.seen.insert(name.clone(), t);
                    fresh.insert(name);
                }
                Err(e) if self.refused.get(&name) != Some(&e) => {
                    log::warn(format_args!("компонент {name}: трафик прокси не принят: {}", why(&e)));
                    self.refused.insert(name, e);
                }
                Err(_) => {}
            }
        }
        let bytes = |name, l: &ProxyLine| fresh.contains(name).then_some([l.rx, l.tx]);
        self.lines().map(|(name, _, l)| (key(name, l), bytes(name, l))).collect()
    }

    fn lines(&self) -> impl Iterator<Item = (&ModuleName, &ProxyTraffic, &ProxyLine)> {
        self.seen.iter().flat_map(|(name, t)| t.lines.iter().map(move |l| (name, t, l)))
    }

    /// Список панели; `devices` — чьё устройство ядра.
    pub fn list(&self, devices: &BTreeMap<String, Key>) -> Vec<Proxy> {
        let one = |(name, t, l): (&ModuleName, &ProxyTraffic, &ProxyLine)| Proxy { id: key(name, l), name: l.name.clone(), href: t.href.clone(), through: through(name, l, devices) };
        self.lines().map(one).collect()
    }
}

fn key(name: &ModuleName, l: &ProxyLine) -> Key {
    Key::Proxy(name.clone(), l.id.clone())
}

/// Непосредственный хозяин строки; по цепочке ходит панель. Строка `uplink.line` в списке есть всегда — это правило ответа.
fn through(name: &ModuleName, l: &ProxyLine, devices: &BTreeMap<String, Key>) -> Option<Key> {
    match l.uplink.as_ref()? {
        Uplink::Line(to) => Some(Key::Proxy(name.clone(), to.clone())),
        Uplink::Device(dev) => devices.get(dev).cloned(),
    }
}

#[cfg(test)]
mod tests;
