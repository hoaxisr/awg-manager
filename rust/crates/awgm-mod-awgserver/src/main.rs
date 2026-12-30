//! Компонент «Сервер AmneziaWG» (BEHAVIOR.md): сервер держит прошивка, модуль — его запись.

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
mod module;
mod observe;
mod occupied;
mod ops;
mod owned;
mod peernets;
mod presets;
mod subnet;
#[cfg(test)]
mod testrig;
mod uninstall;

fn main() {
    awgm_proto::start::main(uninstall::run(), module::run)
}
