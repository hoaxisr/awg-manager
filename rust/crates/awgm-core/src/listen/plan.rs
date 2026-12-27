//! Что слушать — по выбору и карте интерфейсов (B2, B3).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{Ipv4Addr, SocketAddrV4};

use crate::data;
use crate::ndms::ifaces::{Iface, Map};

/// Адреса и интерфейсы, на которых не слушаем.
pub(super) type Plan = (BTreeSet<SocketAddrV4>, BTreeMap<String, Shut>);

/// Почему на интерфейсе не слушаем.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shut {
    NoAddress,
    External,
    /// Запись положил импорт, список её ещё не видел: внешняя ли она, неизвестно.
    Unread,
}

impl fmt::Display for Shut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Shut::NoAddress => "нет адреса",
            Shut::External => "внешняя сеть (security-level public)",
            Shut::Unread => "уровень доступа ещё не прочитан",
        })
    }
}

pub(super) fn resolve(choice: &data::Listen, map: &Map) -> Plan {
    let at = |ip| SocketAddrV4::new(ip, choice.port.get());
    let (mut want, mut shut) = (BTreeSet::from([at(Ipv4Addr::LOCALHOST)]), BTreeMap::new());
    for id in &choice.interfaces {
        match map.get(id).map_or(Err(Shut::NoAddress), address) {
            Ok(ip) => drop(want.insert(at(ip))),
            Err(why) => drop(shut.insert(id.clone(), why)),
        }
    }
    (want, shut)
}

/// Адрес у записи может быть, а карта его не знает: сеть включили с прежним адресом — `ifipchanged` нет. Есть в списке.
pub(super) fn unread(i: &Iface) -> bool {
    i.ipv4 != "disabled" && matches!(address(i), Err(Shut::NoAddress | Shut::Unread))
}

/// Адрес, на котором можно слушать. `ip global` не мешает: домашняя сеть точки доступа сама ведёт в интернет.
pub(super) fn address(i: &Iface) -> Result<Ipv4Addr, Shut> {
    if i.security_level == "public" {
        return Err(Shut::External);
    }
    let ip = i.address.parse().ok().filter(|ip: &Ipv4Addr| !ip.is_unspecified() && *ip != Ipv4Addr::LOCALHOST).ok_or(Shut::NoAddress)?;
    if i.security_level.is_empty() { Err(Shut::Unread) } else { Ok(ip) }
}
