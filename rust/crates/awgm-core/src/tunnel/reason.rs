//! Причина отказа шага туннеля: что отказало, по-русски — для журнала и интерфейса.

use std::net::{IpAddr, SocketAddr};

use awgm_proto::tunnel::NDMS_SILENT;

use crate::ndms::write::{WriteError, redact_keys};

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

    /// Для журнала: без адресов, ключей и имени сервера — оно в тексте `Dns`.
    pub(super) fn for_log(&self) -> String {
        match self {
            Reason::Dns(_) => "не удалось узнать адрес сервера через DNS".to_owned(),
            r => redact_keys(&without_addresses(&r.to_string())),
        }
    }
}

/// IPv4 и IPv6, с портом и без, — `<адрес>`.
fn without_addresses(s: &str) -> String {
    let part = |c: char| c.is_ascii_hexdigit() || c == ':' || c == '.';
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find(part) {
        let (before, run) = rest.split_at(start);
        let (run, after) = run.split_at(run.find(|c| !part(c)).unwrap_or(run.len()));
        // Двоеточие и точка в конце — знаки текста.
        let word = run.trim_end_matches([':', '.']);
        let address = word.parse::<IpAddr>().is_ok() || word.parse::<SocketAddr>().is_ok();
        out.push_str(before);
        out.push_str(if address { "<адрес>" } else { word });
        out.push_str(&run[word.len()..]);
        rest = after;
    }
    out + rest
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

    // Строка журнала уходит и в журнал роутера. Мутации: без замены адресов; без `redact_keys`; текст `Dns` как есть →
    // красный.
    #[test]
    fn tunnels_r057_log_text_has_no_addresses_keys_or_names() {
        let key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        let of = |s: String| Reason::Kernel(s).for_log();
        assert_eq!(
            of("нет маршрута до сервера: ip route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0: код 2: File exists".into()),
            "ядро: нет маршрута до сервера: ip route replace <адрес>/32 via <адрес> dev ppp0: код 2: File exists"
        );
        assert_eq!(of("2001:db8::1: маршрут до сервера уже ведёт в nwg2".into()), "ядро: <адрес>: маршрут до сервера уже ведёт в nwg2");
        assert_eq!(of(format!("awg set opkgtun3 peer {key} endpoint [2001:db8::1]:51820")), "ядро: awg set opkgtun3 peer <ключ> endpoint [<адрес>]:51820");
        assert_eq!(of("endpoint 192.0.2.1:51820.".into()), "ядро: endpoint <адрес>.");
        assert_eq!(Reason::AddressConflict("Wireguard1".into()).for_log(), "адрес занят: Wireguard1");
        assert!(!Reason::Dns("vpn.example: нет ответа".into()).for_log().contains("vpn.example"));
    }
}
