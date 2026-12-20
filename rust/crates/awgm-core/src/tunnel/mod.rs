//! Туннели (P3): запись в core.json, связь с системой (`link`), метка владения (ADR-0010).
#![cfg_attr(not(test), expect(dead_code, reason = "P3: подключается в задаче 16"))]

pub mod link;
pub mod record;
