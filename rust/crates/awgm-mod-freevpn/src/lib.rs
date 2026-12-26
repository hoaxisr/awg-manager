//! Модуль `freevpn` для AWG Manager 3.0 (Cloudflare WARP + ProtonVPN): учётные записи,
//! параметры маскировки, сканер эндпоинтов WARP, `find-junk`, операция «Получить WARP»,
//! гостевой поток и автопродление ProtonVPN, туннели ядра, хранилище и HTTP API по MODULES.md.

pub mod api;
mod autoswap;
mod card;
pub mod data;
pub mod error;
pub mod fetch;
pub mod get_warp;
mod log;
pub mod module;
mod phase;
pub mod proton;
pub mod proton_http;
mod retire;
pub mod runtime;
mod scan_route;
pub mod scanner;
pub mod scanner_exec;
pub mod signature;
mod wan_ifaces;
pub mod warp;
pub mod warp_http;
mod warp_import;

pub use module::run;
