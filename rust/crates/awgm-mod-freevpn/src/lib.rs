//! Модуль `freevpn` для AWG Manager 3.0: доменная логика провайдеров, хранилище,
//! адаптер к `awgm_proto::Core` и запускаемый HTTP-модуль по контракту MODULES.md.

pub mod api;
pub mod autopilot;
pub mod error;
pub mod log;
pub mod module;
pub mod orchestrator;
pub mod persist;
pub mod proton;
pub mod runtime;
pub mod scanner;
pub mod scanner_exec;
pub mod store;
pub mod transport;
pub mod warp;

pub use module::run;
