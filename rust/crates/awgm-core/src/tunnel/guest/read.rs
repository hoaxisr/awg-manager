//! Список туннелей у модуля и право на названные в нём интерфейсы.

use awgm_proto::TUNNELS_PATH;
use awgm_proto::guest_tunnel::{BODY_MAX, GuestTunnels};
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;

use crate::coresock::guest_error;
use crate::module::{Modules, ask};
use crate::ndms::facade::{GuestError, Ndms};
use crate::ndms::ifaces::Map;

pub(super) async fn list(modules: &Modules, m: &Manifest) -> Result<GuestTunnels, String> {
    let b = ask::read(modules, m.name.as_str(), TUNNELS_PATH, BODY_MAX).await?;
    GuestTunnels::parse(&b, m)
}

/// Интерфейс — модуля `module`? Отказ — с причиной; первое — судить ли по нему дальше: интерфейса, которого
/// в роутере нет, ждут, а чужой своим не станет.
pub(super) fn proven(ndms: &Ndms, map: &Map, module: &ModuleName, iface: &str) -> Result<(), (bool, String)> {
    match ndms.own_on(map, module, iface) {
        Ok(_) => Ok(()),
        Err(e) => Err((matches!(e, GuestError::NotOwned), guest_error(e).message().to_owned())),
    }
}
