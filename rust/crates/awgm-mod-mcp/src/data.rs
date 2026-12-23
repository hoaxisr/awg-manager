//! Содержимое файла данных модуля (`MODULES.md` §5).

use serde::{Deserialize, Serialize};

use crate::keys::Key;

/// Версия схемы файла данных.
pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    // Приватное и без сеттера: мутатор не может сменить схему — держит компилятор.
    schema: u32,
    /// Отвечает ли адрес MCP. По умолчанию выключен (B1).
    pub enabled: bool,
    /// В порядке создания.
    pub keys: Vec<Key>,
}

impl Default for Data {
    fn default() -> Self {
        Self { schema: SCHEMA, enabled: false, keys: Vec::new() }
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("ключа {0} нет")]
pub struct KeyNotFound(pub String);

impl Data {
    /// Мутатор отзыва (B15).
    pub fn revoke(&mut self, id: &str) -> Result<(), KeyNotFound> {
        let i = self.keys.iter().position(|k| k.id == id).ok_or_else(|| KeyNotFound(id.to_owned()))?;
        self.keys.remove(i);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{mint, name, verify};

    // B1. Мутация: `enabled: true` по умолчанию → красный.
    #[test]
    fn b1_disabled_by_default() {
        assert_eq!(serde_json::to_value(Data::default()).unwrap(), serde_json::json!({"schema": 1, "enabled": false, "keys": []}));
    }

    // B15. Мутация: удалять первый ключ, а не найденный → красный.
    #[test]
    fn b15_revoke_removes_only_that_key() {
        let mut d = Data::default();
        let mut tokens = Vec::new();
        for (n, byte) in [("a", 1u8), ("b", 2), ("c", 3)] {
            let (key, token) = mint(name(n).unwrap(), false, 1, &mut std::io::repeat(byte)).unwrap();
            d.keys.push(key);
            tokens.push(token);
        }
        let id = d.keys[1].id.clone();
        assert_eq!(d.revoke(&id), Ok(()));
        assert!(verify(&d.keys, &tokens[1]).is_none());
        assert_eq!(verify(&d.keys, &tokens[0]).unwrap().name, "a");
        assert_eq!(verify(&d.keys, &tokens[2]).unwrap().name, "c");
        let before = d.clone();
        assert_eq!(d.revoke(&id), Err(KeyNotFound(id)));
        assert_eq!(d, before);
    }

    // B18: в файле область ключа обязательна — её потеря не должна читаться как полный доступ.
    // Мутация: `#[serde(default)]` на `read_only` → красный.
    #[test]
    fn b18_file_without_scope_or_with_unknown_field_is_refused() {
        let mut d = Data::default();
        d.keys.push(mint(name("a").unwrap(), true, 1, &mut std::io::repeat(1)).unwrap().0);
        let good = serde_json::to_value(&d).unwrap();
        assert_eq!(serde_json::from_value::<Data>(good.clone()).unwrap(), d);
        let mut lost = good.clone();
        lost["keys"][0].as_object_mut().unwrap().remove("readOnly");
        assert!(serde_json::from_value::<Data>(lost).unwrap_err().to_string().contains("readOnly"));
        let mut top = good.clone();
        top["legacy"] = true.into();
        assert!(serde_json::from_value::<Data>(top).unwrap_err().to_string().contains("legacy"));
        let mut extra = good;
        extra["keys"][0]["scope"] = "all".into();
        assert!(serde_json::from_value::<Data>(extra).unwrap_err().to_string().contains("scope"));
    }
}
