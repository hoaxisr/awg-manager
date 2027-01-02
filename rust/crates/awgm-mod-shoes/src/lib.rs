//! shoes engine module of AWG Manager 3.0.
//!
//! Inside: detecting the shoes executor and its version, rendering its YAML
//! configuration from the module's routing model, owning the child process
//! (start, reload, stop, restart after a crash), and reading and steering it
//! through its Clash controller. [`run`] is the module the core starts,
//! [`uninstall`] the cleanup before it is removed.

mod api;
mod app;
mod autolist;
mod card;
mod config;
mod controller;
pub mod data;
mod dnsproxy;
mod dnsredirect;
mod engine;
#[cfg(test)]
mod engine_lines;
mod exits;
mod firc;
mod health;
mod http;
pub mod link;
mod lists;
mod manager;
mod ntp;
mod policy;
mod process;
mod redact;
mod rulelist;
mod shared;
mod snapshot;
pub mod sub;
mod supervise;
#[cfg(test)]
mod testdir;
mod traffic;
mod tun;
mod uninstall;

pub use app::run;
pub use config::{GroupKind, ProxyGroup, ProxyNode};
pub use dnsredirect::Netfilter;
pub use exits::NET;
pub use firc::Firc;
pub use uninstall::{release, uninstall};
