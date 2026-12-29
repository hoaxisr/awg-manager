//! Компонент «Сервер AmneziaWG» (BEHAVIOR.md): сервер держит прошивка, модуль — его запись.

mod api;
mod data;
mod module;
mod uninstall;

fn main() {
    awgm_proto::start::main(uninstall::run(), module::run)
}
