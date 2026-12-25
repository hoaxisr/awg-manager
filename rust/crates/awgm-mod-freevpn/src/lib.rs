//! Модуль `freevpn` для AWG Manager 3.0 (Cloudflare WARP и локальный прокси Firefox VPN):
//! учётные записи, параметры маскировки, сканер эндпоинтов, `find-junk`, операция «Получить WARP»,
//! долгоживущий исполнитель Firefox VPN (`--ready-fd`), туннели ядра, хранилище и HTTP API
//! по контракту MODULES.md.

pub mod api;
pub mod data;
pub mod error;
pub mod executor;
pub mod fetch;
pub mod ffvpn;
pub mod get_warp;
mod log;
pub mod module;
pub mod runtime;
pub mod scanner;
pub mod scanner_exec;
pub mod warp;
pub mod warp_http;
mod warp_import;

pub use module::run;
