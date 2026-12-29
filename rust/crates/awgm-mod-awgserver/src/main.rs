//! Компонент «Сервер AmneziaWG» (BEHAVIOR.md): сервер держит прошивка, модуль — его запись.

mod api;
mod ascgen;
mod check;
mod conf;
mod data;
mod endpoint;
#[cfg(test)]
mod fixtures;
mod keys;
mod module;
mod occupied;
mod peernets;
mod presets;
mod subnet;
mod uninstall;

fn main() {
    awgm_proto::start::main(uninstall::run(), module::run)
}
