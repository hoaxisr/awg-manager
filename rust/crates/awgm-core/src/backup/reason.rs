//! Коды причин у частей резервной копии: перевод — в панели, рядом — готовый русский текст.

use awgm_proto::error::WireCode;
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// Компонента из копии на роутере нет.
    NotInstalled,
    /// Файлы компонента повреждены, он не для этого ядра или его файл данных не читается; чем — в тексте.
    NotReady,
    /// Настройки компонента этого роутера в копию не входят и из неё не берутся.
    OutOfScope,
    /// `details.have` — схема установленной версии, `details.need` — схема в копии.
    NewerSchema,
    /// Компонент не остановился; почему — в тексте.
    StopFailed,
    /// Файл данных не записан, прежний цел; отказ системы — в тексте.
    WriteFailed,
    /// Отказ удаления туннеля или записи `core.json`; какой — в тексте. У компонента — поэтому не начат.
    TunnelsFailed,
    /// Ядро останавливается, часть не начата.
    Stopping,
}

impl WireCode for ReasonCode {}
