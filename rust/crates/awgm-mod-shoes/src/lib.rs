//! shoes engine module of AWG Manager 3.0.

mod config;
mod engine;
mod lines;
mod process;
#[cfg(test)]
mod testdir;

pub use config::{
    Apply, ConfigError, Controller, Dns, EngineConfig, FakeIp, Rewrite, Rule, RuleSet,
    RuleSetFormat, Secret, Target, Tun, Tunnel, apply_kind, render,
};
pub use engine::{DetectError, EngineInfo, MINIMUM_VERSION, UnsupportedReason, Version, detect};
pub use process::{
    CheckError, ConfigFile, Host, LaunchRefused, LaunchSpec, ShoesProcess, ShutdownError,
    SignalError, SpawnError, WaitError,
};
