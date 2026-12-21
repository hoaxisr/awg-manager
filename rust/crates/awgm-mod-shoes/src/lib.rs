//! shoes engine module of AWG Manager 3.0.

mod engine;
mod lines;
#[cfg(test)]
mod testdir;

pub use engine::{DetectError, EngineInfo, MINIMUM_VERSION, UnsupportedReason, Version, detect};
