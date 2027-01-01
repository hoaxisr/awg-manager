//! Запись Wireguard, заведённая в интерфейсе роутера (router-tunnels B1, B5): команд над ней две — поставить
//! маскировку и снять её. Остального у типа нет, и над чужой записью оно не компилируется.

use awgm_proto::ndms::{IfaceClass, owner_of};
use serde_json::Value;

use super::forms;
use super::link;
use crate::ndms::facade::{Ndms, WgConf};
use crate::ndms::ifaces::Iface;
use crate::tunnel::record::Records;

pub struct RouterIface {
    id: String,
}

/// Запись Wireguard не наша.
pub fn foreign(ndms: &Ndms, records: &Records, i: &Iface) -> bool {
    i.kind == IfaceClass::Wireguard.as_str() && !owned(ndms, records, i)
}

/// Интерфейс заведён панелью: он туннеля ядра (и создаваемого сейчас), модуля (и принятый им) или FIRC.
pub fn owned(ndms: &Ndms, records: &Records, i: &Iface) -> bool {
    labelled(&i.description) || ndms.owner(i).is_some() || of_fircd(i).is_some() || link::taken_by_tunnels(records, &i.id) || ndms.imported(&i.id)
}

/// Интерфейсы FIRC заводит сам fircd, без метки ядра: описание `firc:<id>`, дальше конец или пробел и текст — он и
/// ответ.
pub(in crate::tunnel) fn of_fircd(i: &Iface) -> Option<&str> {
    let rest = i.description.strip_prefix("firc:")?;
    let (id, text) = rest.split_once(' ').unwrap_or((rest, ""));
    let known = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    (i.kind == IfaceClass::OpkgTun.as_str() && !id.is_empty() && id.bytes().all(known)).then_some(text)
}

/// [`owned`] для записи настроек: описание в карте отстаёт (хука на него нет), в настройках — нынешнее.
pub fn owned_conf(ndms: &Ndms, records: &Records, i: Option<&Iface>, conf: &WgConf) -> bool {
    labelled(&conf.description) || i.is_some_and(|i| owned(ndms, records, i))
}

fn labelled(description: &str) -> bool {
    link::owner(description).is_some() || owner_of(description).is_some()
}

impl RouterIface {
    /// `None` — запись наша или она сервер: адреса сервера нет ни у одного её пира.
    pub fn prove(ndms: &Ndms, records: &Records, i: &Iface, conf: &WgConf) -> Option<RouterIface> {
        let client = !conf.server() && i.kind == IfaceClass::Wireguard.as_str() && !owned_conf(ndms, records, Some(i), conf);
        client.then(|| RouterIface { id: i.id.clone() })
    }

    pub fn asc(&self, params: Value) -> Value {
        forms::asc(&self.id, params)
    }

    pub fn no_asc(&self) -> Value {
        forms::no_asc(&self.id)
    }
}
