//! Проверки чужого (модульного) payload'а записи и пути чтения NDMS — до отправки (В4, В5,
//! П15). Снос и создание интерфейса модулю доступны только через `create_guest`/`remove_guest`.

use serde_json::Value;

use super::write::walk;

/// Отказ payload'у `POST /ndms/write`: снос интерфейса формой (`interface.<id>.no` прямо у
/// объекта интерфейса, на любой глубине) или строкой `parse` (`no interface …`, П15); строка
/// `parse` с переводом строки — целиком. `no` глубже (снятие пира) — не отказ.
pub fn refuse(cmds: &[Value]) -> Option<String> {
    let mut why = None;
    for c in cmds {
        walk(c, &mut |o| {
            if why.is_some() {
                return;
            }
            if let Some(Value::Object(ifs)) = o.get("interface")
                // Ключ `no` с любым значением, а не только `true`: что NDMS делает с иным
                // значением, не проверено, — строже формулировки задачи.
                && let Some(id) = ifs.iter().find(|(_, v)| v.get("no").is_some()).map(|(id, _)| id)
            {
                why = Some(format!("снос интерфейса {id} — только DELETE /ndms/interfaces"));
            }
            if let Some(Value::String(p)) = o.get("parse") {
                if p.contains(['\n', '\r']) {
                    why = Some("parse: перевод строки запрещён".to_owned());
                    return;
                }
                let t: Vec<&str> = p.split_ascii_whitespace().collect();
                if t.first().is_some_and(|w| w.eq_ignore_ascii_case("no")) && t.get(1).is_some_and(|w| interface_cmd(w)) {
                    why = Some("parse: снос интерфейса — только DELETE /ndms/interfaces".to_owned());
                }
            }
        });
    }
    why
}

/// Id интерфейсов, к которым обращается payload (В5): все ключи каждого объекта
/// `interface` и второй токен строки `parse`, чей первый токен — команда интерфейса (П15).
pub fn interfaces_addressed(cmds: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        if !out.iter().any(|x| x == id) {
            out.push(id.to_owned());
        }
    };
    for c in cmds {
        walk(c, &mut |o| {
            if let Some(Value::Object(ifs)) = o.get("interface") {
                ifs.keys().for_each(|id| add(id));
            }
            if let Some(Value::String(p)) = o.get("parse") {
                let mut t = p.split_ascii_whitespace();
                if t.next().is_some_and(interface_cmd)
                    && let Some(id) = t.next()
                {
                    add(id);
                }
            }
        });
    }
    out
}

/// Команда интерфейса NDMS: любое непустое начало слова `interface` без учёта регистра
/// (П15, стенд 21.12: `in`, `int`, `inter` приняты).
fn interface_cmd(w: &str) -> bool {
    !w.is_empty() && "interface".starts_with(&w.to_ascii_lowercase())
}

/// Путь `GET /ndms/rci/<path>` (В4): белый список — непустой, сегменты из
/// `[A-Za-z0-9_.-]`, не `.` и не `..`; `show/interface` закрыт целиком (с именем и без).
/// Второй сегмент сверяется как команда интерфейса (любое начало слова, П15): сокращение
/// пути NDMS на GET не проверено — строже формулировки задачи.
pub fn read_allowed(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("пустой путь".to_owned());
    }
    let segs: Vec<&str> = path.split('/').collect();
    let ok = |s: &str| !s.is_empty() && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    if let Some(bad) = segs.iter().find(|s| !ok(s)) {
        return Err(format!("сегмент пути {bad:?}: нужно [A-Za-z0-9_.-], не «.» и не «..»"));
    }
    if segs[0].eq_ignore_ascii_case("show") && segs.get(1).is_some_and(|s| interface_cmd(s)) {
        return Err("список интерфейсов через RCI закрыт: GET /ndms/interfaces".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутация: `no` на любой глубине → снятие пира отклонено, красный; без проверки `no`
    // у интерфейса / без разбора `parse` / без отказа на `\n` → свой случай красный.
    #[test]
    fn guest_refuse_rules() {
        for c in [
            json!({"interface":{"Wireguard2":{"no":true}}}),
            json!({"x":[{"interface":{"Wireguard2":{"no":true}}}]}),
            json!({"parse":"NO   Interface  Wireguard2"}),
            json!({"parse":"  no\tin Wireguard2"}),
            json!({"parse":"no int Wireguard2"}),
            json!({"parse":"interface Wireguard2 up\nno interface Wireguard2"}),
            json!({"parse":"ip route\r"}),
        ] {
            assert!(refuse(&[json!({}), c.clone()]).is_some(), "{c}");
        }
        for c in [
            json!({"interface":{"Wireguard2":{"up":true}}}),
            json!({"interface":{"Wireguard2":{"wireguard":{"peer":[{"no":true,"key":"K"}]}}}}),
            json!({"parse":"interface Wireguard2 up"}),
            json!({"parse":"no ip route 1.2.3.4 Wireguard2"}),
            json!({"parse":"no"}),
        ] {
            assert_eq!(refuse(std::slice::from_ref(&c)), None, "{c}");
        }
    }

    #[test]
    fn guest_interfaces_addressed() {
        let cmds = [
            json!({"interface":{"Wireguard2":{"up":true},"OpkgTun1":{}}}),
            json!({"parse":"  INT\tWireguard9 up"}),
            json!({"parse":"ip route 1.2.3.4 Wireguard3"}),
            json!({"x":{"interface":{"wireguard":{"import":"…"}}}}),
            json!({"ip":{"route":{"interface":"Wireguard4"}}}),
            json!({"parse":"interface Wireguard2"}),
        ];
        assert_eq!(interfaces_addressed(&cmds), ["OpkgTun1", "Wireguard2", "Wireguard9", "wireguard"]);
    }

    // Мутация: чёрный список вместо белого → `show/a b` пропущен, красный.
    #[test]
    fn guest_read_allowed_rules() {
        for p in ["show/interface", "show/interface/", "Show/Interface/Wireguard2", "show/int", "show/../x", "show/./x", "show/a b", "show/x?y=1", "", "/show/version", "show//version"] {
            assert!(read_allowed(p).is_err(), "{p:?}");
        }
        for p in ["show/rc/interface/Wireguard2/wireguard/peer", "show/version", "show/ip/route", "show/system.x_y-1"] {
            assert_eq!(read_allowed(p), Ok(()), "{p:?}");
        }
    }
}
