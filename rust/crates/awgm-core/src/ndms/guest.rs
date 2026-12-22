//! Проверки чужого (модульного) payload'а записи и пути чтения NDMS — до отправки (В4, В5,
//! П15). Снос и создание интерфейса модулю доступны только через `create_guest`/`remove_guest`.

use awgm_proto::ndms::LABEL_OPEN;
use serde_json::Value;

use super::write::walk;

/// Отказ payload'у `POST /ndms/write` — строго, на границе доверия к модулю (ревью задачи 6):
/// NDMS принимает сокращения команд и ключей (П15), поэтому ключ — «команда», если он любое
/// непустое начало слова без учёта регистра.
/// - метка `[awgm:` в любом ключе или строке (подделка владельца, ревью I1): модульную пишет
///   только ядро (`create_guest`), туннельную — только туннель ядра;
/// - `show` верхним ключом команды и `parse` с первым токеном `show` (чтение мимо В4);
/// - снос интерфейса: ключ `no` прямо у объекта интерфейса (на любой глубине самого объекта
///   `interface`; `no` глубже — снятие пира — не отказ) или `parse` `no interface …` (П15);
/// - `parse` не строкой (объект под сокращением — имя вроде политики `P`, не команда), с
///   управляющим символом кроме `\t` или с кавычкой `"` (токены не делятся надёжно).
///
/// Сначала — форма (`shape`, ревью задачи 6, раунд 2): что не разобрать однозначно, не
/// уходит вовсе (fail-closed), а не ищется по чёрному списку.
pub fn refuse(cmds: &[Value]) -> Option<String> {
    if let Some(why) = cmds.iter().find_map(shape) {
        return Some(why);
    }
    let mut why = None;
    for c in cmds {
        if strings(c, &mut |t| t.contains(LABEL_OPEN)) {
            return Some(format!("метка {LABEL_OPEN}…] — только у ядра"));
        }
        if let Value::Object(top) = c
            && let Some(k) = top.keys().find(|k| cmd(k, "show"))
        {
            return Some(format!("{k:?}: чтение — GET /ndms/rci"));
        }
        walk(c, &mut |o| {
            if why.is_some() {
                return;
            }
            for (k, v) in o {
                if cmd(k, "interface")
                    && let Value::Object(ifs) = v
                    && let Some(id) = ifs.iter().find(|(_, v)| v.as_object().is_some_and(|o| o.keys().any(|k| cmd(k, "no")))).map(|(id, _)| id)
                {
                    why = Some(format!("снос интерфейса {id:?} — только DELETE /ndms/interfaces"));
                    return;
                }
                // Описание интерфейса пишет только ядро: в нём метка владельца (решение 21.12).
                if cmd(k, "interface")
                    && let Value::Object(ifs) = v
                    && let Some(id) = ifs.iter().find(|(_, v)| v.as_object().is_some_and(|o| o.iter().any(|(k, v)| cmd(k, "description") || (cmd(k, "parse") && v.as_str().is_some_and(|p| sets_description(&tokens(p).collect::<Vec<_>>())))))).map(|(id, _)| id)
                {
                    why = Some(format!("описание интерфейса {id:?} пишет только ядро"));
                    return;
                }
                if cmd(k, "parse") && (!v.is_object() || k.eq_ignore_ascii_case("parse")) {
                    why = parse_refused(v);
                    if why.is_some() {
                        return;
                    }
                }
            }
        });
    }
    why
}

/// Форма одной команды: объект; ключи на любой глубине непусты, без пробельных и
/// управляющих символов (NDMS мог бы отрезать их — `"interface "` стал бы `interface`);
/// значение ключа интерфейса — объект, значения его id — не массивы; ключ `no` (любое
/// начало слова) на верхнем уровне — нет. Скаляр под ключом интерфейса глубже корня — ссылка
/// на интерфейс (маршрут, сервер имён, политика; `in` у access-group), а не обращение к нему:
/// косвенные команды фильтр не разбирает. В корне скаляр — обращение по имени (NDMS создал бы
/// интерфейс); `no` над ним уже отказан.
fn shape(c: &Value) -> Option<String> {
    let Value::Object(top) = c else { return Some("cmds: элемент — не объект".to_owned()) };
    if let Some(k) = top.keys().find(|k| cmd(k, "no")) {
        return Some(format!("{k:?} верхним ключом запрещён"));
    }
    if let Some(k) = top.iter().find(|(k, v)| cmd(k, "interface") && !v.is_object()).map(|(k, _)| k) {
        return Some(format!("{k:?}: нужен объект интерфейсов"));
    }
    shape_in(c)
}

fn shape_in(v: &Value) -> Option<String> {
    match v {
        Value::Array(a) => a.iter().find_map(shape_in),
        Value::Object(o) => o.iter().find_map(|(k, c)| {
            if k.is_empty() || k.chars().any(|ch| ch.is_ascii_whitespace() || ch.is_control()) {
                return Some(format!("ключ {k:?}: пустой, с пробелом или управляющим символом"));
            }
            if cmd(k, "interface") {
                if c.is_array() {
                    return Some(format!("{k:?}: нужен объект интерфейсов"));
                }
                if let Value::Object(ifs) = c
                    && let Some(id) = ifs.iter().find(|(_, v)| v.is_array()).map(|(id, _)| id)
                {
                    return Some(format!("интерфейс {id:?}: массив вместо объекта"));
                }
            }
            shape_in(c)
        }),
        _ => None,
    }
}

/// Токены строки `parse`: разделители NDMS — пробел и табуляция (П15).
fn tokens(p: &str) -> impl Iterator<Item = &str> {
    p.split([' ', '\t']).filter(|t| !t.is_empty())
}

/// Токены (после имени интерфейса) задают описание: `description` в любом сокращении,
/// перед ним — сколько угодно `no` (`no description` тоже пишет описание).
fn sets_description(t: &[&str]) -> bool {
    t.iter().find(|w| !cmd(w, "no")).is_some_and(|w| cmd(w, "description"))
}

/// Символы строки `parse` — белый список (раунд 5): кавычки, `\`, `[`, неразрывный пробел,
/// управляющие и прочее, что делит токены иначе, чем `tokens`, не уходит.
fn parse_char_ok(c: char) -> bool {
    c.is_ascii_alphanumeric() || " \t./:_,@+=-".contains(c)
}

fn parse_refused(v: &Value) -> Option<String> {
    let Value::String(p) = v else { return Some("parse: нужна строка".to_owned()) };
    if let Some(c) = p.chars().find(|c| !parse_char_ok(*c)) {
        return Some(format!("parse: символ {c:?} вне [A-Za-z0-9 \\t./:_,@+=-]"));
    }
    let t: Vec<&str> = tokens(p).collect();
    if t.first().is_some_and(|w| cmd(w, "show")) {
        return Some("parse show: чтение — GET /ndms/rci".to_owned());
    }
    if t.first().is_some_and(|w| cmd(w, "interface")) && t.len() > 2 && sets_description(&t[2..]) {
        return Some("parse: описание интерфейса пишет только ядро".to_owned());
    }
    if t.first().is_some_and(|w| cmd(w, "no")) && t.get(1).is_some_and(|w| cmd(w, "interface")) {
        return Some("parse: снос интерфейса — только DELETE /ndms/interfaces".to_owned());
    }
    None
}

/// Есть ли ключ или строковое значение, для которого `f` истинно (обход на любой глубине).
fn strings(v: &Value, f: &mut impl FnMut(&str) -> bool) -> bool {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().any(|c| strings(c, f)),
        Value::Object(o) => o.iter().any(|(k, c)| f(k) || strings(c, f)),
        _ => false,
    }
}

/// Id интерфейсов, к которым обращается payload (В5): все ключи каждого объекта под ключом
/// интерфейса (любое начало слова `interface`) и второй токен строки `parse`, чей первый
/// токен — команда интерфейса (П15).
pub fn interfaces_addressed(cmds: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        if !out.iter().any(|x| x == id) {
            out.push(id.to_owned());
        }
    };
    for c in cmds {
        walk(c, &mut |o| {
            for (k, v) in o {
                if cmd(k, "interface")
                    && let Value::Object(ifs) = v
                {
                    ifs.keys().for_each(|id| add(id));
                }
                if cmd(k, "parse")
                    && let Value::String(p) = v
                {
                    let mut t = tokens(p);
                    if t.next().is_some_and(|w| cmd(w, "interface"))
                        && let Some(id) = t.next()
                    {
                        add(id);
                    }
                }
            }
        });
    }
    out
}

/// `w` — команда `word` NDMS: любое непустое начало слова без учёта регистра (П15, стенд
/// 21.12: `in`, `int`, `inter` приняты как `interface`).
fn cmd(w: &str, word: &str) -> bool {
    !w.is_empty() && word.starts_with(&w.to_ascii_lowercase())
}

/// Путь `GET /ndms/rci/<path>` (В4): белый список — непустой, сегменты из
/// `[A-Za-z0-9_.-]`, не `.` и не `..`; закрыт `show/interface` целиком (с именем и без).
/// Конфигурация (`show/rc`, `show/running-config`) — только `…/interface/<имя>[/…]`.
/// Сегмент-интерфейс на любой позиции требует имени следом; имена — в ответе, владельца
/// проверяет вызывающий (решение владельца 21.12 — модуль читает только свои интерфейсы).
/// Сегменты-команды сверяются как начало слова (П15): сокращение пути RCI на GET не
/// проверено — строгая форма покрывает оба ответа.
pub fn read_allowed(path: &str) -> Result<Vec<&str>, String> {
    if path.is_empty() {
        return Err("пустой путь".to_owned());
    }
    let segs: Vec<&str> = path.split('/').collect();
    let ok = |s: &str| !s.is_empty() && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    if let Some(bad) = segs.iter().find(|s| !ok(s)) {
        return Err(format!("сегмент пути {bad:?}: нужно [A-Za-z0-9_.-], не «.» и не «..»"));
    }
    if cmd(segs[0], "show") {
        let at = |i: usize, word: &str| segs.get(i).is_some_and(|s| cmd(s, word));
        if at(1, "interface") {
            return Err("список интерфейсов через RCI закрыт: GET /ndms/interfaces".to_owned());
        }
        if (at(1, "rc") || at(1, "running-config")) && !at(2, "interface") {
            return Err("конфигурация — только своего интерфейса, путь …/interface/<имя>".to_owned());
        }
    }
    let mut ids = Vec::new();
    let mut i = 0;
    while i < segs.len() {
        if cmd(segs[i], "interface") {
            let Some(id) = segs.get(i + 1) else { return Err("интерфейс без имени".to_owned()) };
            ids.push(*id);
            i += 1;
        }
        i += 1;
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутация: `no` на любой глубине → снятие пира отклонено, красный; без проверки `no`
    // у интерфейса / без разбора `parse` / без отказа на `\n` → свой случай красный. Скаляр под
    // `interface`: отказ на любой глубине → косвенные формы, без отказа в корне → `"interface":"X"`
    // — красный.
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
            // I1: подделка метки — значением, ключом, в `parse`.
            json!({"interface":{"OpkgTun0":{"description":"x [awgm:t-aaaaaa]"}}}),
            json!({"parse":"interface OpkgTun0 description x [awgm:hello/a]"}),
            // Раунд 4: описание пишет только ядро.
            json!({"interface":{"Wireguard2":{"description":"x"}}}),
            json!({"In":{"Wireguard2":{"DESC":"x"}}}),
            json!({"interface":{"Wireguard2":{"d":"x"}}}),
            json!({"parse":"interface Wireguard2 description x"}),
            json!({"parse":"int\tWireguard2  De x"}),
            // Раунд 5: `no description`, вложенный `parse`, белый список символов.
            json!({"parse":"interface Wireguard2 no description"}),
            json!({"parse":"int Wireguard2 n de"}),
            json!({"interface":{"Wireguard2":{"parse":"description x"}}}),
            json!({"interface":{"Wireguard2":{"parse":"no no desc"}}}),
            json!({"parse":"ip route 1.2.3.4 'x'"}),
            json!({"parse":"ip route 1.2.3.4 x\\y"}),
            json!({"parse":"ip route\u{a0}1.2.3.4"}),
            json!({"parse":"ip [x]"}),
            json!({"parse":"ip x;y"}),
            json!({"x":{"[awgm:k":1}}),
            // I3: чтение мимо В4, сокращения ключей, `parse` не строкой и с кавычками.
            json!({"show":{"interface":{}}}),
            json!({"Sh":{"interface":{"Wireguard2":{}}}}),
            json!({"parse":"show interface"}),
            json!({"parse":"sh int"}),
            json!({"parse":["no interface Wireguard2"]}),
            json!({"Pars":"no int Wireguard2"}),
            json!({"int":{"Wireguard2":{"no":true}}}),
            json!({"Interface":{"Wireguard2":{"No":true}}}),
            json!({"interface":{"Wireguard2":{"n":{}}}}),
            json!({"parse":"interface \"Wireguard2\" up"}),
            // Раунд 2: форма.
            json!({"interface":[{"Wireguard2":{"no":true}}]}),
            json!({"interface":{"Wireguard2":[{"no":true}]}}),
            json!({"interface ":{"Wireguard2":{"no":true}}}),
            json!({" show":{"interface":{}}}),
            json!({"interface":{"Wireguard2":{"no ":true}}}),
            json!({"x":{"":1}}),
            json!({"parse":"no\u{b}interface Wireguard2"}),
            json!({"parse":"ip x\u{c}"}),
            json!({"no":{"interface":{"Wireguard2":{}}}}),
            json!({"N":true}),
            // Скаляр в корне и под `no` в корне создаёт или сносит; массив — ни в каком месте.
            json!({"interface":"Wireguard2"}),
            json!({"In":"Wireguard2"}),
            json!({"interface":null}),
            json!({"no":{"interface":"Wireguard2"}}),
            json!({"ip":{"route":{"interface":["Wireguard2"]}}}),
            json!({"x":{"P":["no interface Wireguard2"]}}),
            json!({"x":{"Parse":{}}}),
            json!([{"show":{"interface":{}}}]),
            json!("x"),
        ] {
            assert!(refuse(&[json!({}), c.clone()]).is_some(), "{c}");
        }
        for c in [
            json!({"interface":{"Wireguard2":{"up":true}}}),
            json!({"interface":{"Wireguard2":{"wireguard":{"peer":[{"no":true,"key":"K"}]}}}}),
            json!({"parse":"interface Wireguard2 up"}),
            json!({"parse":"no ip route 1.2.3.4 Wireguard2"}),
            json!({"parse":"no"}),
            json!({"x":{"show":1}}),
            json!({"interface":{"Wireguard2":{"down":true,"wireguard":{"peer":[{"key":"K","description":"p"}]}}}}),
            json!({"parse":"interface Wireguard2 down description"}),
            json!({"parse":"interface\tWireguard2 up"}),
            json!({"parse":"interface Wireguard2 no ip global"}),
            json!({"interface":{"Wireguard2":{"parse":"no ip global"}}}),
            json!({"parse":"ip route 1.2.3.4/32 Wireguard2 auto"}),
            json!({"parse":"ip host a_b.example.com 10.0.0.1, x@y +1 k=v"}),
            json!({"interface":{"Wireguard2":{"up":true,"mtu":1420}}}),
            // Интерфейс назван значением — косвенная команда, не обращение к нему.
            json!({"ip":{"route":{"host":"1.2.3.4","interface":"Wireguard2"}}}),
            json!({"ip":{"name-server":[{"address":"1.1.1.1","interface":"Wireguard2"}]}}),
            json!({"ip":{"policy":{"P":{"permit":[{"interface":"ISP","global":true}]}}}}),
            json!({"interface":{"Wireguard2":{"ip":{"access-group":[{"acl":"x","in":true}]}}}}),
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
            json!({"Int":{"Wireguard5":{}}}),
        ];
        assert_eq!(interfaces_addressed(&cmds), ["OpkgTun1", "Wireguard2", "Wireguard9", "wireguard", "Wireguard5"]);
    }

    // Мутация: чёрный список вместо белого → `show/a b` пропущен, красный.
    #[test]
    fn guest_read_allowed_rules() {
        for p in ["show/interface", "show/interface/", "Show/Interface/Wireguard2", "show/int", "show/../x", "show/./x", "show/a b", "show/x?y=1", "", "/show/version", "show//version", "sho/interface", "SH/Int/x", "show/rc/interface", "show/rc/interface/", "s/r/i", "show/rc", "show/rc/ip/route", "show/running-config", "show/run/interface", "show/R"] {
            assert!(read_allowed(p).is_err(), "{p:?}");
        }
        for p in ["show/version", "show/ip/route", "show/system.x_y-1"] {
            assert_eq!(read_allowed(p), Ok(vec![]), "{p:?}");
        }
        for p in ["show/rc/interface/Wireguard2/wireguard/peer", "Sh/RC/int/Wireguard2", "show/running-config/interface/Wireguard2", "show/run/in/Wireguard2", "interface/Wireguard2", "I/Wireguard2/ip", "ip/x/interface/Wireguard2"] {
            assert_eq!(read_allowed(p), Ok(vec!["Wireguard2"]), "{p:?}");
        }
        assert_eq!(read_allowed("interface/Wireguard2/inter/Wireguard3"), Ok(vec!["Wireguard2", "Wireguard3"]));
        for p in ["interface", "Int", "ip/interface", "interface/Wireguard2/i"] {
            assert!(read_allowed(p).is_err(), "{p:?}");
        }
    }
}
