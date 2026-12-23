//! shoes engine module of AWG Manager 3.0.
//!
//! Library part: detecting the shoes executor and its version, rendering its
//! YAML configuration from the module's routing model, owning the child process
//! (start, reload, stop, restart after a crash), and reading and steering it
//! through its Clash controller. [`run`] is the module the core starts,
//! [`uninstall`] the cleanup before it is removed.

mod api;
mod app;
mod config;
mod controller;
mod data;
mod engine;
mod firc;
mod http;
mod lines;
mod lists;
mod log;
mod manager;
mod process;
mod rulelist;
mod supervise;
#[cfg(test)]
mod testdir;
mod tun;
mod uninstall;

pub use app::run;
pub use config::{
    Apply, ConfigError, Controller, Dns, EngineConfig, FakeIp, Group, GroupKind, Rewrite, Rule,
    RuleSet, RuleSetFormat, Secret, Target, Tun, Tunnel, apply_kind, render,
};
pub use controller::{
    Client, Connection, ConnectionStream, ControllerError, Delay, Metadata, Node, ReloadError,
    Sample, StreamCloser, Totals, Traffic, Volume,
};
pub use engine::{
    DetectError, EngineInfo, Feature, MINIMUM_VERSION, UnsupportedReason, Version, detect,
    missing_features,
};
pub use firc::Firc;
pub use process::{
    CheckError, ConfigFile, Host, LaunchRefused, LaunchSpec, ShoesProcess, ShutdownError,
    SignalError, SpawnError, WaitError,
};
pub use supervise::{Applied, ApplyError, ExitError, Exited, Reload, SettleError, Supervisor};
pub use uninstall::uninstall;
