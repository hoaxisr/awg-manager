//! Компонент «Сервер AmneziaWG» (BEHAVIOR.md): сервер держит прошивка, модуль — его запись.

mod acl;
mod api;
mod ascgen;
mod card;
mod check;
mod conf;
mod data;
mod diag;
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
mod seen;
mod shared;
mod subnet;
#[cfg(test)]
mod testrig;
mod traffic;
mod uninstall;

fn main() {
    let wg = std::sync::Arc::new(awgm_net::wgnl::Netlink);
    let hook = uninstall::run(|k| std::env::var(k).ok());
    awgm_proto::start::main(hook, |get, stop| module::run(get, stop, wg))
}
