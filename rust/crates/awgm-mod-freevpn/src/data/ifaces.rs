//! Имена интерфейсов туннелей в настройках. Перевод в другой вид меняет туннелю интерфейс, а настройки
//! держат имя (B86).

use super::*;

/// Туннель → имя его интерфейса в ядре.
pub(crate) type Ifaces = BTreeMap<String, String>;

/// Прежнее имя → новое, у туннелей, сменивших интерфейс.
pub(crate) fn moved_ifaces(old: &Ifaces, new: &Ifaces) -> Ifaces {
    let moved = new.iter().filter_map(|(id, now)| Some((old.get(id).filter(|was| *was != now)?.clone(), now.clone())));
    moved.collect()
}

impl FreeVpnConfig {
    /// Пути сканера и запросов к Cloudflare и Proton — вслед за туннелем, через который они шли.
    pub(crate) fn follow_ifaces(&mut self, moved: &Ifaces) {
        let routes = [&mut self.warp_api_route, &mut self.proton_api_route];
        let names = routes.into_iter().flatten().map(|r| &mut r.ifname).chain([&mut self.scan_interface]);
        for name in names {
            if let Some(now) = moved.get(name) {
                name.clone_from(now);
            }
        }
    }
}
