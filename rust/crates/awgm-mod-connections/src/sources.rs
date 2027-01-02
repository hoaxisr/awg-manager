//! Что снимок знает кроме самой таблицы conntrack. Каждый источник необязателен: отказ — его имя в `missing`.

use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::net::IpAddr;
use std::time::Duration;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::hotspot::{self, Mac};
use awgm_proto::log;
use awgm_proto::ndms::IfaceOut;
use awgm_proto::tunnel::Tunnel;
use tokio::time::timeout;

use crate::flows::{self, Flows};
use crate::rules::{self, Hit};
use crate::{groups, names};

/// Срок одного источника: человек ждёт снимок.
const BOUND: Duration = Duration::from_secs(10);

/// Маршруты названы не все: туннелей или интерфейсов роутер не отдал.
const ROUTES: &str = "routes";

#[derive(Default)]
pub struct Sources {
    pub tunnels: Vec<Tunnel>,
    pub ifaces: Vec<IfaceOut>,
    pub devices: HashMap<Mac, String>,
    pub peers: HashMap<IpAddr, String>,
    pub rules: HashMap<IpAddr, Vec<Hit>>,
    /// Метка → имя.
    pub groups: HashMap<u32, String>,
    pub flows: Flows,
    pub missing: Vec<&'static str>,
}

impl Sources {
    pub fn lacks_routes(&mut self) {
        if !self.missing.contains(&ROUTES) {
            self.missing.push(ROUTES);
        }
    }
}

pub async fn read(core: &Core) -> Sources {
    let devices = async { hotspot::names(rci(core, hotspot::HOTSPOT).await?).map_err(malformed) };
    let rules = async { rules::by_address(rci(core, rules::OBJECT_GROUPS).await?).map_err(malformed) };
    let (tunnels, ifaces, devices, peers, rules, groups, flows) = tokio::join!(
        bounded("туннели", core.tunnels()),
        bounded("интерфейсы", core.ndms_interfaces(false)),
        bounded("устройства домашней сети", devices),
        bounded("клиенты сервера AmneziaWG", neighbour(names::peers(core))),
        bounded("группы доменов роутера", rules),
        bounded("группы FIRC", neighbour(groups::names(core))),
        bounded("соединения Shoes", neighbour(core.shared(flows::CONNECTIONS))),
    );
    let (peers, groups, flows) = (peers.flatten(), groups.flatten(), flows.flatten());
    let lacks = [
        (ROUTES, tunnels.is_none() || ifaces.is_none()),
        ("clients", devices.is_none()),
        ("rules", rules.is_none()),
        ("groups", groups.is_none()),
        ("peers", peers.is_none()),
        ("sites", flows.is_none()),
    ];
    Sources {
        tunnels: tunnels.unwrap_or_default(),
        ifaces: ifaces.unwrap_or_default(),
        devices: devices.unwrap_or_default(),
        peers: peers.unwrap_or_default(),
        rules: rules.unwrap_or_default(),
        groups: groups.unwrap_or_default(),
        flows: flows.unwrap_or_default(),
        missing: lacks.into_iter().filter(|(_, lacks)| *lacks).map(|(name, _)| name).collect(),
    }
}

async fn rci(core: &Core, path: &str) -> Result<serde_json::Value, String> {
    core.ndms_rci(path).await.map_err(|e| e.to_string())
}

/// Слова serde цитируют ответ, а в нём имена и адреса устройств.
fn malformed(_: serde_json::Error) -> String {
    "ответ роутера не той формы".into()
}

/// Соседа нет — называть нечего: пусто, а не отказ. Остановлен — `None` без строки журнала на каждый снимок.
async fn neighbour<T: Default>(ask: impl Future<Output = Result<T, CoreError>>) -> Result<Option<T>, CoreError> {
    match ask.await {
        Err(CoreError::Api { status: 404, .. }) => Ok(Some(T::default())),
        Err(CoreError::Api { status: 503, .. }) => Ok(None),
        other => other.map(Some),
    }
}

/// `None` — отказ или молчание; причина — в журнале.
async fn bounded<T, E: Display>(what: &str, ask: impl Future<Output = Result<T, E>>) -> Option<T> {
    match timeout(BOUND, ask).await {
        Ok(Ok(got)) => return Some(got),
        Ok(Err(e)) => log::warn(format_args!("{what}: {e}")),
        Err(_) => log::warn(format_args!("{what}: нет ответа за {} с", BOUND.as_secs())),
    }
    None
}

#[cfg(test)]
mod tests;
