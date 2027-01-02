//! Маршрут соединения: туннель, выход в интернет, другой интерфейс или сам роутер.

use std::collections::HashMap;
use std::net::IpAddr;

use awgm_proto::ndms::{IfaceOut, LABEL_OPEN, owner_of, vpn_by_kernel_name};
use awgm_proto::tunnel::{Tunnel, TunnelState};
use serde::Serialize;

use crate::proc::Line;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Tunnel,
    /// Через провайдера.
    Direct,
    /// Другой интерфейс: домашняя сеть, TUN движка, туннель модуля, WireGuard роутера.
    Iface,
    /// Соединение самого роутера.
    Local,
}

#[derive(Debug)]
pub struct Route {
    /// Туннель — его id, роутер — `local`, остальное — имя устройства.
    pub key: String,
    pub kind: Kind,
    pub name: String,
    pub iface: Option<String>,
    /// Показывается и без соединений: работающий туннель.
    pub always: bool,
    /// TUN движка Shoes.
    pub shoes: bool,
}

/// Устройства роутера: номер и имя, адрес и имя.
pub struct Devices {
    pub names: HashMap<u32, String>,
    pub addrs: Vec<(String, IpAddr)>,
}

/// Номера маршрутов — места в `list`.
pub struct Routes {
    pub list: Vec<Route>,
    by_device: HashMap<String, u16>,
    names: HashMap<u32, String>,
    /// Свой адрес устройства, которое ведёт в туннель, — по нему узнаются записи без `ifw`.
    tunnel_addrs: HashMap<IpAddr, u16>,
    direct_addrs: HashMap<IpAddr, u16>,
}

impl Routes {
    pub fn new(tunnels: &[Tunnel], ifaces: &[IfaceOut], devices: Devices) -> Routes {
        let local = Route { key: "local".into(), kind: Kind::Local, name: "Роутер".into(), iface: None, always: false, shoes: false };
        let mut r = Routes {
            list: vec![local],
            by_device: HashMap::new(),
            names: devices.names,
            tunnel_addrs: HashMap::new(),
            direct_addrs: HashMap::new(),
        };
        for t in tunnels {
            let Some(link) = &t.link else { continue };
            r.add(&link.kernel, Route {
                key: t.id.to_string(),
                kind: Kind::Tunnel,
                name: t.name.clone(),
                iface: Some(link.kernel.clone()),
                always: t.state == TunnelState::Running,
                shoes: false,
            });
        }
        for i in ifaces {
            let Some(device) = i.kernel.as_ref().filter(|d| !r.by_device.contains_key(*d)) else { continue };
            // `ip global` ставят и на туннели: провайдер — то, что туннелем не бывает.
            let kind = if i.global && !vpn_by_kernel_name(device) { Kind::Direct } else { Kind::Iface };
            let name = named(&i.description).unwrap_or(&i.id).to_owned();
            let shoes = owner_of(&i.description).is_some_and(|(module, _)| module.as_str() == "shoes");
            r.add(device, Route { key: device.clone(), kind, name, iface: Some(device.clone()), always: false, shoes });
        }
        for (device, ip) in devices.addrs {
            let Some(&n) = r.by_device.get(&device) else { continue };
            match r.list[usize::from(n)].kind {
                Kind::Direct => r.direct_addrs.insert(ip, n),
                Kind::Tunnel => r.tunnel_addrs.insert(ip, n),
                // Адрес роутера в домашней сети — это роутер, а не сеть.
                Kind::Iface if vpn_by_kernel_name(&device) => r.tunnel_addrs.insert(ip, n),
                Kind::Iface | Kind::Local => None,
            };
        }
        r
    }

    fn add(&mut self, device: &str, route: Route) -> u16 {
        let n = u16::try_from(self.list.len()).expect("интерфейсов и записей снимка вместе меньше 65536");
        self.list.push(route);
        self.by_device.insert(device.to_owned(), n);
        n
    }

    /// Номер маршрута записи.
    pub fn of(&mut self, line: &Line) -> u16 {
        if line.ifw == 0 {
            let reply = line.reply_dst.as_ref();
            return [self.tunnel_addrs.get(&line.src), reply.and_then(|a| self.tunnel_addrs.get(a)), reply.and_then(|a| self.direct_addrs.get(a))]
                .into_iter()
                .flatten()
                .next()
                .copied()
                .unwrap_or(0);
        }
        // Интерфейса уже нет, а запись о нём ещё живёт.
        let device = self.names.get(&line.ifw).cloned().unwrap_or_else(|| format!("if{}", line.ifw));
        match self.by_device.get(&device) {
            Some(&n) => n,
            None => self.add(&device, Route { key: device.clone(), kind: Kind::Iface, name: device.clone(), iface: Some(device.clone()), always: false, shoes: false }),
        }
    }
}

/// Описание без метки владельца; пустое — `None`.
fn named(description: &str) -> Option<&str> {
    let text = description.split_once(LABEL_OPEN).map_or(description, |(text, _)| text).trim();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests;
