//! Компонент «PhobosWG» (BEHAVIOR.md): туннели WireGuard через обфускатор Ground-Zerro/Phobos.

mod api;
mod cause;
mod conf;
mod data;
mod engine;
mod import;
mod install_link;
mod instance;
mod link;
mod module;
mod package;
mod params;
mod pins;
mod refusal;
mod runner;
mod state;
mod uninstall;

use std::path::Path;

fn main() {
    let dir = Path::new(pins::DIR);
    awgm_proto::start::main(uninstall::run(dir), |get, stop| module::run(module::Cfg::router(), get, stop))
}
