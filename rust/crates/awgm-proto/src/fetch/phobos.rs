//! `awgm-fetch phobos-package` (MODULES.md §8): запрос, ответ и отказ сертификата.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Коды выхода сверх [`super::exit`]: другие подкоманды их не возвращают.
pub mod exit {
    /// Адрес узла внутренний или принадлежит роутеру.
    pub const INTERNAL: u8 = 15;
    /// Пакет SOCKS5, а не WireGuard.
    pub const SOCKS5: u8 = 16;
    /// Ссылки нет или она истекла (404).
    pub const GONE: u8 = 17;
}

/// Запрос, одна JSON-строка в stdin.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhobosRequest {
    /// Имя или IPv4.
    pub host: String,
    pub port: u16,
    /// Токен ссылки установки: 32 знака `0-9a-f`.
    pub token: String,
    /// Отпечаток сертификата, подтверждённый человеком: принимается только он.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

// По токену отдают ключи туннеля.
impl fmt::Debug for PhobosRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PhobosRequest").field("host", &self.host).field("port", &self.port).field("token", &"..").field("pin", &self.pin).finish()
    }
}

/// Ответ при коде 0, строка JSON в stdout.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhobosPackage {
    /// Каталог архива.
    pub name: String,
    /// Текст клиентского `.conf`.
    pub client: String,
    /// Текст `wg-obfuscator.conf`.
    pub instance: String,
}

// В текстах ключи.
impl fmt::Debug for PhobosPackage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PhobosPackage").field("name", &self.name).finish_non_exhaustive()
    }
}

/// Строка JSON в stdout при коде 14, если узел предъявил сертификат, но тот не принят.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertRefusal {
    pub reason: CertReason,
    /// SHA-256 сертификата узла (DER), `0-9a-f`.
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CertReason {
    UnknownIssuer,
    NameMismatch,
    Expired,
    /// Часы роутера могут быть не установлены.
    NotYetValid,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: `derive(Debug)`; код 16 вместо 15; снять `deny_unknown_fields` → красный.
    #[test]
    fn phobos_wire_form_and_redacted_debug() {
        let line = r#"{"host":"h.example","port":51821,"token":"SECRET"}"#;
        let r: PhobosRequest = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&r).unwrap(), line);
        let p = PhobosPackage { name: "phobos-a".into(), client: "SECRET".into(), instance: "SECRET".into() };
        assert_eq!(serde_json::to_string(&p).unwrap(), r#"{"name":"phobos-a","client":"SECRET","instance":"SECRET"}"#);
        for dbg in [format!("{r:?}"), format!("{p:?}")] {
            assert!(!dbg.contains("SECRET"), "{dbg}");
        }
        assert!(serde_json::from_str::<PhobosRequest>(r#"{"host":"h","port":1,"token":"t","path":"/"}"#).is_err());
        let c = |reason| serde_json::to_string(&CertRefusal { reason, sha256: "ab".into() }).unwrap();
        for (reason, want) in [
            (CertReason::UnknownIssuer, "unknown_issuer"),
            (CertReason::NameMismatch, "name_mismatch"),
            (CertReason::Expired, "expired"),
            (CertReason::NotYetValid, "not_yet_valid"),
            (CertReason::Other, "other"),
        ] {
            assert_eq!(c(reason), format!(r#"{{"reason":"{want}","sha256":"ab"}}"#));
        }
        assert_eq!([exit::INTERNAL, exit::SOCKS5, exit::GONE], [15, 16, 17]);
    }
}
