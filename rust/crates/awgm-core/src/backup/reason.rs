//! Причины у частей резервной копии: перевод кода — в панели, рядом — готовый русский текст.

use awgm_proto::error::{ErrorBody as Reason, WireCode};
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// Компонента из копии на роутере нет.
    NotInstalled,
    /// Файлы компонента повреждены, он не для этого ядра или его файл данных не читается; чем — в тексте.
    NotReady,
    /// Настройки компонента этого роутера в копию не входят и из неё не берутся; почему — словами компонента.
    OutOfScope,
    /// `details.have` — схема установленной версии, `details.need` — схема в копии.
    NewerSchema,
    /// Служба, которая работает с внешними файлами компонента, запущена не нами: файлы не тронуты.
    LockBusy,
    /// `details.path` — симлинк, каталог или устройство на месте внешнего файла.
    NotRegularFile,
    /// `details.path` — внешний файл больше разрешённого.
    FileTooLarge,
    /// `details.path` — каталог, в котором файлов больше разрешённого.
    TooManyFiles,
    /// `details.path` — внешние файлы в копии не те, что у установленной версии.
    UnlistedPath,
    /// Компонент не остановился; почему — в тексте.
    StopFailed,
    /// Файлы не записаны, прежние целы; отказ системы — в тексте.
    WriteFailed,
    /// Внешние файлы записаны не все: компонент не запускается, пока восстановление не повторят.
    Interrupted,
    /// Восстановлен, но право группы не взято: оно у другого компонента или занят чужой замок; кто — в тексте.
    EngineNotEnabled,
}

impl WireCode for ReasonCode {}

/// Почему часть в копию не взята.
pub enum Untaken {
    /// Компонент в копию не входит.
    Skipped(Reason),
    /// Файлы одного компонента больше предела копии; сколько байт.
    TooLarge(u64),
    /// Компонент с внешними файлами не остановился; почему.
    Stuck(String),
    /// Ядро останавливается.
    Closed,
}

impl From<Reason> for Untaken {
    fn from(why: Reason) -> Untaken {
        Untaken::Skipped(why)
    }
}

/// Почему часть не восстановлена.
pub enum Undone {
    /// Не начата.
    Skipped(Reason),
    Failed(Reason),
    /// Ядро останавливается.
    Closed,
}
