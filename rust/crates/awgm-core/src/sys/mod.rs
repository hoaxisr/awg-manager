//! Система роутера: приём соединений, внешние команды, устройства ядра, модуль amneziawg, пиры по netlink, правка nginx прошивки,
//! замеры ЦП и памяти (своей и модулей).

pub use awgm_net::{accept, sockopt};
pub mod clock;
pub mod dirs;
pub mod exec;
pub use awgm_proto::flock;
pub mod kmod;
pub mod kmod_table;
pub mod lines;
pub mod listen;
pub mod memory;
pub mod netdev;
pub mod nginx;
pub mod process;
pub mod procfs;
pub mod sampler;
pub mod stats;
pub mod sync;
pub mod syslog;
pub mod tmpfs;
pub mod vermagic;
#[cfg(test)]
mod counter_guard_tests;
