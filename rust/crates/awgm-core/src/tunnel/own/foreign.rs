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

/// Запись Wireguard не наша: ни туннеля ядра (и создаваемого сейчас), ни модуля.
pub fn foreign(ndms: &Ndms, records: &Records, i: &Iface) -> bool {
    i.kind == IfaceClass::Wireguard.as_str() && !labelled(&i.description) && !link::taken_by_tunnels(records, &i.id) && !ndms.imported(&i.id)
}

fn labelled(description: &str) -> bool {
    link::owner(description).is_some() || owner_of(description).is_some()
}

impl RouterIface {
    /// `None` — запись наша или она сервер: адреса сервера нет ни у одного её пира.
    pub fn prove(ndms: &Ndms, records: &Records, i: &Iface, conf: &WgConf) -> Option<RouterIface> {
        // Описание в карте отстаёт (хука на него нет), в настройках — нынешнее.
        let client = conf.endpoint.is_some() && !labelled(&conf.description) && foreign(ndms, records, i);
        client.then(|| RouterIface { id: i.id.clone() })
    }

    pub fn asc(&self, params: Value) -> Value {
        forms::asc(&self.id, params)
    }

    pub fn no_asc(&self) -> Value {
        forms::no_asc(&self.id)
    }
}
