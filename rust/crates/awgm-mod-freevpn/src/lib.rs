//! Модуль `freevpn` для AWG Manager 3.0 (Cloudflare WARP): учётные записи,
//! параметры маскировки, сканер эндпоинтов, `find-junk`, операция «Получить WARP»,
//! туннели ядра, хранилище и HTTP API по контракту MODULES.md.

pub mod api;
pub mod autoswap;
pub mod data;
pub mod error;
pub mod fetch;
pub mod get_warp;
mod log;
pub mod module;
pub mod runtime;
pub mod scanner;
pub mod scanner_exec;
pub mod signature;
pub mod warp;
pub mod warp_http;
mod warp_import;

pub use module::run;
