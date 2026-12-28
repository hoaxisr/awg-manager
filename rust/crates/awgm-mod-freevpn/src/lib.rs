//! Модуль `freevpn` для AWG Manager 3.0 (Cloudflare WARP + ProtonVPN): учётные записи,
//! параметры маскировки, сканер эндпоинтов WARP, `find-junk`, операция «Получить WARP»,
//! гостевой поток и автопродление ProtonVPN, туннели ядра, хранилище и HTTP API по MODULES.md.

pub mod api;
mod autoswap;
mod card;
pub mod data;
pub mod error;
pub use awgm_proto::fetch::client as fetch;
pub mod get_warp;
pub mod module;
mod phase;
pub mod proton;
pub mod proton_http;
mod retire;
pub mod runtime;
mod scan_route;
pub mod scanner;
pub mod scanner_exec;
mod secret_body;
pub mod signature;
mod wan_ifaces;
pub mod warp;
pub mod warp_http;
mod warp_import;

pub use module::run;

// Обвязка интеграционных тестов нужна и тестам `api`; она зовёт крейт по имени.
#[cfg(test)]
extern crate self as awgm_mod_freevpn;
#[cfg(test)]
#[path = "../tests/common/account.rs"]
mod test_account;
#[cfg(test)]
#[path = "../tests/common/fetch.rs"]
mod test_fetch;
