//! shoes engine module of AWG Manager 3.0.
//!
//! Library part: detecting the shoes executor and its version, rendering its
//! YAML configuration from the module's routing model, and owning the child
//! process (start, reload, stop, restart after a crash). The core socket, the
//! module API and the Clash controller client come later.

mod config;
mod engine;
mod lines;
mod process;
mod supervise;
#[cfg(test)]
mod testdir;

pub use config::{
    Apply, ConfigError, Controller, Dns, EngineConfig, FakeIp, Group, GroupKind, Rewrite, Rule,
    RuleSet, RuleSetFormat, Secret, Target, Tun, Tunnel, apply_kind, render,
};
pub use engine::{DetectError, EngineInfo, MINIMUM_VERSION, UnsupportedReason, Version, detect};
pub use process::{
    CheckError, ConfigFile, Host, LaunchRefused, LaunchSpec, ShoesProcess, ShutdownError,
    SignalError, SpawnError, WaitError,
};
pub use supervise::{Applied, ApplyError, ExitError, Exited, Supervisor};
