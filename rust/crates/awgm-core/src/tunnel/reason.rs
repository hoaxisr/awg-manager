//! Причина отказа шага туннеля: что отказало, по-русски — для журнала и интерфейса.

use crate::ndms::write::WriteError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Reason {
    /// Текст — от `KmodError` (он сам называет модуль): префикс его дублировал.
    #[error("{0}")]
    NoModule(String),
    #[error("DNS: {0}")]
    Dns(String),
    /// NDMS не ответил: транспорт, таймаут.
    #[error("NDMS не ответил: {0}")]
    Ndms(String),
    /// NDMS ответил отказом.
    #[error("NDMS отказал: {0}")]
    Rejected(String),
    #[error("WAN не поднят")]
    WanDown,
    #[error("родительский туннель не поднят")]
    ParentDown,
    #[error("адрес занят: {0}")]
    AddressConflict(String),
    #[error("интерфейс {0} — не наш")]
    Foreign(String),
    #[error("ядро: {0}")]
    Kernel(String),
    #[error("интерфейс удалён извне")]
    RemovedExternally,
    #[error("не поддерживается: {0}")]
    Unsupported(String),
}

impl From<WriteError> for Reason {
    fn from(e: WriteError) -> Reason {
        match e {
            WriteError::Transport(_) | WriteError::Closed => Reason::Ndms(e.to_string()),
            WriteError::Status { .. } | WriteError::Batch { .. } | WriteError::Shape { .. } => Reason::Rejected(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::transport::RciError;
    use serde_json::json;

    #[test]
    fn tunnels_reason_from_write_error() {
        let t = WriteError::Transport(RciError::Lost { op: "post".into() });
        let text = t.to_string();
        assert_eq!(Reason::from(t), Reason::Ndms(text));
        let s = WriteError::Status { failures: vec!["unable to find interface".into()], response: json!({}) };
        assert!(matches!(Reason::from(s), Reason::Rejected(ref m) if m.contains("unable to find interface")));
        let b = WriteError::Batch { failures: vec![(1, "file exists".into())], results: vec![] };
        assert!(matches!(Reason::from(b), Reason::Rejected(ref m) if m.contains("file exists")));
        let sh = WriteError::Shape { msg: "не массив".into() };
        assert!(matches!(Reason::from(sh), Reason::Rejected(ref m) if m.contains("не массив")));
    }

    // Приёмка задачи 17: текст `KmodError` сам говорит, что с модулем; префикс причины его
    // дублировал. Мутация: вернуть префикс → красный.
    #[test]
    fn tunnels_reason_no_module_text_not_doubled() {
        let e = crate::sys::kmod::KmodError::NoFile("/d/modules/amneziawg.ko".into());
        assert_eq!(Reason::NoModule(e.to_string()).to_string(), "нет модуля ядра /d/modules/amneziawg.ko");
    }
}
