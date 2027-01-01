//! Политики доступа и привязки устройств к ним пишет только ядро (право `policies`): своё снятие и возврат разрешений
//! оно считает по местам в списке, а команда по несуществующей политике её создаёт. `ip hotspot policy <интерфейс>`
//! модулю открыт.

use serde_json::Value;

use super::{cmd, tokens};

pub(super) const WHY: &str = "политики доступа и привязки устройств к ним пишет только ядро: право policies, PUT /policies";

const TAKEN: [&[&str]; 2] = [&["ip", "policy"], &["ip", "hotspot", "host"]];

/// Команда о них на любой глубине: ключами, строкой `parse` или вперемешку.
pub(super) fn refused(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(refused),
        Value::Object(o) => TAKEN.iter().any(|w| names(v, w)) || o.values().any(refused),
        _ => false,
    }
}

/// То же в словах команды: `parse` или путь чтения.
pub(super) fn line<'a>(words: impl Iterator<Item = &'a str> + Clone) -> bool {
    TAKEN.iter().any(|t| starts(words.clone(), t))
}

/// `no` — на любом месте команды.
fn starts<'a>(words: impl Iterator<Item = &'a str>, with: &[&str]) -> bool {
    let mut words = words.filter(|w| !cmd(w, "no"));
    with.iter().all(|t| words.next().is_some_and(|w| cmd(w, t)))
}

fn names(v: &Value, words: &[&str]) -> bool {
    match v {
        _ if words.is_empty() => true,
        Value::Array(a) => a.iter().any(|c| names(c, words)),
        Value::Object(o) => o.iter().any(|(k, c)| {
            let same = (cmd(k, "parse") || cmd(k, "no")) && names(c, words);
            same || (cmd(k, words[0]) && names(c, &words[1..]))
        }),
        Value::String(s) => starts(tokens(s), words),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::{read_allowed, refuse};
    use super::*;

    const MAC: &str = "02:00:00:00:00:0a";

    // Мутации: только `ip policy`; без `parse`; без разбора вперемешку; без сокращений; без `no`; только верхний
    // уровень → свой случай красный.
    #[test]
    fn policies_and_device_bindings_refused() {
        for c in [
            json!({"ip":{"policy":{"Policy0":{"permit":{"global":true,"interface":"ISP","order":0}}}}}),
            json!({"ip":{"policy":{"Policy0":{"no":true}}}}),
            json!({"ip":{"policy":[{"name":"Policy0"}]}}),
            json!({"ip":{"policy":"Policy0"}}),
            json!({"IP":{"Pol":{"Policy0":{}}}}),
            json!({"ip":{"hotspot":{"host":{"mac":MAC,"policy":"Policy0"}}}}),
            json!({"ip":{"hotspot":{"host":[{"mac":MAC,"policy":{"no":true}}]}}}),
            json!({"ip":[{"hots":{"ho":{"mac":MAC}}}]}),
            json!({"x":{"ip":{"policy":{}}}}),
            json!({"parse":"ip policy Policy0 description x"}),
            json!({"parse":"no ip  policy Policy0"}),
            json!({"parse":"IP\tpol Policy0 no permit global ISP"}),
            json!({"parse":format!("ip hotspot host {MAC} policy Policy0")}),
            json!({"parse":format!("ip hotspot no host {MAC} policy")}),
            json!({"ip":{"parse":"policy Policy0"}}),
            json!({"ip":{"hotspot":{"parse":format!("host {MAC} policy Policy0")}}}),
            json!({"ip":{"no":{"policy":{"Policy0":{}}}}}),
            json!({"ip":"policy Policy0"}),
        ] {
            assert_eq!(refuse(&[json!({}), c.clone()]).as_deref(), Some(WHY), "{c}");
        }
        for p in ["ip/policy/Policy0", "no/ip/policy/Policy0", "ip/hotspot/host"] {
            assert_eq!(read_allowed(p), Err(WHY.to_owned()), "{p}");
        }
    }

    // Сервер AmneziaWG (`forms::policy`) ставит политику своему интерфейсу. Мутация: отказ на `ip hotspot` целиком →
    // красный.
    #[test]
    fn interface_policy_and_neighbours_allowed() {
        for c in [
            json!({"ip":{"hotspot":{"policy":{"interface":"Wireguard5","policy":"Policy0"}}}}),
            json!({"ip":{"hotspot":{"policy":{"interface":"Wireguard5","no":true}}}}),
            json!({"parse":"ip hotspot policy Wireguard5 Policy0"}),
            json!({"parse":"no ip hotspot policy Wireguard5"}),
            json!({"ip":{"host":{"domain":"a.example","address":"10.0.0.1"}}}),
            json!({"ip":{"http":{"proxy":{"policy":{"domain":"ndns"}}}}}),
            json!({"parse":"ip host a.example 10.0.0.1"}),
            json!({"parse":"ip"}),
            json!({"x":"ip policy"}),
        ] {
            assert_eq!(refuse(std::slice::from_ref(&c)), None, "{c}");
        }
        assert_eq!(read_allowed("show/ip/policy"), Ok(vec![]));
        assert_eq!(read_allowed("show/ip/hotspot"), Ok(vec![]));
    }
}
