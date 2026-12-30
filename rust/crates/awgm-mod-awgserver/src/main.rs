//! Компонент «Сервер AmneziaWG» (BEHAVIOR.md): сервер держит прошивка, модуль — его запись.

mod acl;
mod api;
mod ascgen;
mod check;
mod conf;
mod data;
mod endpoint;
#[cfg(test)]
mod fixtures;
mod forms;
mod keys;
mod live;
mod module;
mod nat;
mod observe;
mod occupied;
mod ops;
mod owned;
mod peernets;
mod policy;
mod presets;
mod subnet;
#[cfg(test)]
mod testrig;
mod traffic;
mod uninstall;

fn main() {
    let wg = std::sync::Arc::new(awgm_net::wgnl::Netlink);
    awgm_proto::start::main(uninstall::run(), |get, stop| module::run(get, stop, wg))
}
