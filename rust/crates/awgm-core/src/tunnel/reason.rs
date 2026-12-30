//! Причина отказа шага туннеля: что отказало, по-русски — для журнала и интерфейса.

use awgm_proto::tunnel::NDMS_SILENT;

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
    /// NDMS не отдал карту интерфейсов: состояние туннеля неизвестно. Текст общий с модулями.
    #[error("{}", NDMS_SILENT)]
    NdmsSilent,
    /// NDMS ответил отказом.
    #[error("NDMS отказал: {0}")]
    Rejected(String),
    #[error("WAN не поднят")]
    WanDown,
    #[error("родительский туннель не поднят")]
    ParentDown,
    /// Снесли мимо нас, стёрли метку либо импорт не удался. Только nativewg.
    #[error("интерфейс родительского туннеля не найден: его нет на роутере или у него изменено описание")]
    ParentGone,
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

impl Reason {
    /// Та же причина с продолжением текста; у причин без своего текста его нет.
    pub(super) fn and(self, tail: &str) -> Reason {
        match self {
            Reason::Dns(s) => Reason::Dns(s + tail),
            Reason::Ndms(s) => Reason::Ndms(s + tail),
            Reason::Rejected(s) => Reason::Rejected(s + tail),
            Reason::Kernel(s) => Reason::Kernel(s + tail),
            r => r,
        }
    }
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

    // Модуль узнаёт эту причину по тексту целиком (freevpn B52): на проводе — ровно константа.
    // Мутация: свой текст или префикс у причины → красный.
    #[test]
    fn tunnels_reason_ndms_silent_is_the_shared_text() {
        assert_eq!(Reason::NdmsSilent.to_string(), awgm_proto::tunnel::NDMS_SILENT);
    }

    // Приёмка задачи 17: текст `KmodError` сам говорит, что с модулем; префикс причины его
    // дублировал. Мутация: вернуть префикс → красный.
    #[test]
    fn tunnels_reason_no_module_text_not_doubled() {
        let e = crate::sys::kmod::KmodError::NoFile("/d/kmod/amneziawg-KN-1810.ko".into());
        assert_eq!(Reason::NoModule(e.to_string()).to_string(), "нет модуля ядра /d/kmod/amneziawg-KN-1810.ko");
    }
}
