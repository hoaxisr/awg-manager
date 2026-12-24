//! Модуль `freevpn` для AWG Manager 3.0 (Cloudflare WARP и ProtonVPN): учётные записи,
//! параметры маскировки, туннели ядра, хранилище и HTTP API по контракту MODULES.md.

pub mod api;
pub mod data;
pub mod error;
pub mod fetch;
mod log;
pub mod module;
pub mod proton;
pub mod proton_http;
pub mod runtime;
pub mod warp;
pub mod warp_http;
mod warp_import;

pub use module::run;
