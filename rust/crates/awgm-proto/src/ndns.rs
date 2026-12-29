//! Имя KeenDNS из `show/ndns`.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeenDns {
    /// `booked.domain`.
    pub name: String,
    pub direct: bool,
}

/// Нет `booked` или `domain` — KeenDNS не настроен.
pub fn keendns(ndns: &Value) -> Option<KeenDns> {
    let s = |k: &str| ndns[k].as_str().map(str::trim).filter(|v| !v.is_empty());
    Some(KeenDns { name: format!("{}.{}", s("booked")?, s("domain")?), direct: s("access") == Some("direct") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Форма `show/ndns` — `keendns_test.go`. Мутации: имя без `domain`; `direct` всегда → красный.
    #[test]
    fn keendns_name_and_access() {
        assert_eq!(
            keendns(&json!({"booked": " example ", "domain": "crazedns.ru"})),
            Some(KeenDns { name: "example.crazedns.ru".into(), direct: false })
        );
        assert!(keendns(&json!({"booked": "example", "domain": "crazedns.ru", "access": "direct"})).unwrap().direct);
        for empty in [json!({"booked": "", "domain": ""}), json!({"booked": "example", "domain": ""}), json!({"domain": "crazedns.ru"})] {
            assert_eq!(keendns(&empty), None);
        }
    }
}
