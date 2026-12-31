//! Коды причин у частей резервной копии: перевод — в панели, рядом — готовый русский текст.

use awgm_proto::error::WireCode;
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// Отказ удаления туннеля или записи `core.json`; какой — в тексте.
    TunnelsFailed,
    /// Ядро останавливается, часть не начата.
    Stopping,
}

impl WireCode for ReasonCode {}
