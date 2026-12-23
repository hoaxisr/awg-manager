//! Допуск запроса к адресу MCP: до протокола и инструментов доходит только запрос с ключом.

use crate::data::Data;
use crate::keys::{Key, bearer, verify};

/// Что из запроса решает о допуске.
pub struct Request<'a> {
    pub path: &'a str,
    /// Все значения заголовка `Authorization`.
    pub authorization: &'a [&'a [u8]],
    /// Есть ли заголовок `Origin`, с любым значением.
    pub origin: bool,
}

#[derive(Debug, PartialEq)]
pub enum Verdict<'a> {
    Allowed(&'a Key),
    /// Модуль выключен: 404 без подсказки (B1).
    Disabled,
    /// Запрос чужой страницы: 403 (B37).
    Origin,
    /// Клиент ищет OAuth: 404 (B6).
    Discovery,
    /// Нет верного ключа: 401 (B4). `log` — писать ли строку `W` (B11).
    BadKey { log: bool },
}

#[derive(Default)]
pub struct Access {
    /// Идёт серия отказов, строка о ней уже в журнале.
    refusing: bool,
}

impl Access {
    pub fn check<'a>(&mut self, data: &'a Data, r: &Request) -> Verdict<'a> {
        if !data.enabled {
            return Verdict::Disabled;
        }
        if r.origin {
            return Verdict::Origin;
        }
        // С заголовком `Authorization` это уже попытка входа, какой бы путь ни был.
        if r.authorization.is_empty() && r.path.contains("/.well-known/") {
            return Verdict::Discovery;
        }
        match bearer(r.authorization.iter().copied()).and_then(|t| verify(&data.keys, t)) {
            Some(key) => {
                self.refusing = false;
                Verdict::Allowed(key)
            }
            None => Verdict::BadKey { log: !std::mem::replace(&mut self.refusing, true) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{mint, name};

    const RPC: &str = "/api/m/mcp/rpc";
    const WELL_KNOWN: &str = "/api/m/mcp/rpc/.well-known/oauth-protected-resource";

    /// Данные с одним ключом и верный заголовок к нему.
    fn data(enabled: bool) -> (Data, String) {
        let (key, token) = mint(name("a").unwrap(), true, 1, &mut std::io::repeat(1)).unwrap();
        let mut d = Data::default();
        d.enabled = enabled;
        d.keys.push(key);
        (d, format!("Bearer {token}"))
    }

    fn check<'a>(a: &mut Access, d: &'a Data, path: &str, auth: &[&str], origin: bool) -> Verdict<'a> {
        let auth: Vec<&[u8]> = auth.iter().map(|v| v.as_bytes()).collect();
        a.check(d, &Request { path, authorization: &auth, origin })
    }

    // B1. Мутация: проверять ключ или путь раньше `enabled` → красный.
    #[test]
    fn b1_disabled_module_gives_no_hint() {
        let (d, good) = data(false);
        for (path, auth, origin) in [(RPC, vec![good.as_str()], false), (RPC, vec![], false), (WELL_KNOWN, vec![], false), (RPC, vec![], true)] {
            assert_eq!(check(&mut Access::default(), &d, path, &auth, origin), Verdict::Disabled);
        }
    }

    #[test]
    fn b2_b4_only_a_valid_key_is_allowed() {
        let (d, good) = data(true);
        assert_eq!(check(&mut Access::default(), &d, RPC, &[&good], false), Verdict::Allowed(&d.keys[0]));
        for bad in [vec![], vec!["Bearer awgm_x"], vec![&good[7..]], vec![good.as_str(), good.as_str()]] {
            assert_eq!(check(&mut Access::default(), &d, RPC, &bad, false), Verdict::BadKey { log: true }, "{bad:?}");
        }
    }

    // B6. Мутация: не смотреть на `Authorization` → красный.
    #[test]
    fn b6_discovery_is_not_a_failed_key() {
        let (d, good) = data(true);
        let mut a = Access::default();
        assert_eq!(check(&mut a, &d, WELL_KNOWN, &[], false), Verdict::Discovery);
        // Серию отказов поиск OAuth не начинает: первый настоящий отказ в журнал попадёт.
        assert_eq!(check(&mut a, &d, WELL_KNOWN, &["Bearer x"], false), Verdict::BadKey { log: true });
        assert_eq!(check(&mut a, &d, WELL_KNOWN, &[&good], false), Verdict::Allowed(&d.keys[0]));
    }

    // B6. Мутации: узнавать один из адресов поиска или любое `.well-known` в пути → красный.
    #[test]
    fn b6_any_path_under_well_known() {
        let (d, _) = data(true);
        for name in ["oauth-protected-resource", "oauth-authorization-server", "openid-configuration"] {
            let path = format!("{RPC}/.well-known/{name}");
            assert_eq!(check(&mut Access::default(), &d, &path, &[], false), Verdict::Discovery, "{name}");
        }
        let near = format!("{RPC}.well-known");
        assert_eq!(check(&mut Access::default(), &d, &near, &[], false), Verdict::BadKey { log: true });
    }

    // B11. Мутация: не сбрасывать серию при входе или писать каждый отказ → красный.
    #[test]
    fn b11_one_line_per_series_of_refusals() {
        let (d, good) = data(true);
        let mut a = Access::default();
        let mut logged = Vec::new();
        for auth in ["x", "x", "x", good.as_str(), "x", "x"] {
            logged.push(check(&mut a, &d, RPC, &[auth], false) == Verdict::BadKey { log: true });
        }
        assert_eq!(logged, [true, false, false, false, true, false]);
    }

    // B37. Мутация: проверять `Origin` после ключа → красный.
    #[test]
    fn b37_origin_is_refused_even_with_a_valid_key() {
        let (d, good) = data(true);
        let mut a = Access::default();
        for auth in [vec![good.as_str()], vec!["x"], vec![]] {
            assert_eq!(check(&mut a, &d, RPC, &auth, true), Verdict::Origin);
        }
        // Чужая страница не заглушает строку о следующем неверном ключе.
        assert_eq!(check(&mut a, &d, RPC, &["x"], false), Verdict::BadKey { log: true });
    }
}
