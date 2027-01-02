use std::collections::BTreeSet;

use serde_json::json;

use super::*;
use crate::manifest::tests::{third, with};
use crate::manifest::{Manifest, Section, ShellSection};

/// Поля и значения манифеста, какими их знает `3.0.0~beta6`. Не пополнять: новое — строкой в `SINCE`. Исключение —
/// место: появилась вложенная структура — её путь добавить с пустым списком.
const BETA6: &[(&str, &[&str])] = &[
    ("", &[
        "name", "version", "contract", "author", "title", "description", "bin", "executors", "requires", "group", "exclusive", "capabilities",
        "resources", "streams", "public", "shares", "reads", "menu", "ui", "card", "diagnostics", "tunnels", "traffic", "release", "backup", "schema",
    ]),
    ("title", &["ru", "en"]),
    ("executors", &["name", "path"]),
    ("requires", &["modules", "kmod"]),
    ("group", &["status", "internet", "servers", "home", "rules", "system"]),
    ("exclusive", &["group", "locks"]),
    ("exclusive.locks", &["path", "title"]),
    ("capabilities", &["tunnels.read", "tunnels.write", "ndms.read", "ndms.write", "ports", "publications", "policies", "backup"]),
    ("menu", &["section", "id", "href", "label", "order"]),
    ("ui", &["routes"]),
    ("card", &["href", "title"]),
    ("backup", &["files", "dirs", "lock"]),
    ("backup.dirs", &["path", "maxFiles", "maxBytes"]),
];

/// Что знает разборщик в месте `place`: сам перечисляет это в отказе на незнакомое.
fn known(place: &str) -> Vec<String> {
    let src = with(|v| {
        v["group"] = json!("rules");
        v["exclusive"] = json!({"group": "g", "locks": [{"path": "/l", "title": "t"}]});
        v["card"] = json!({});
        v["backup"] = json!({"files": [], "dirs": [{"path": "/opt/d", "maxFiles": 1, "maxBytes": 1}]});
        let mut at = v;
        for key in place.split('.').filter(|k| !k.is_empty()) {
            at = &mut at[key];
            if at.is_array() {
                at = &mut at[0];
            }
        }
        match at {
            Value::Object(o) => drop(o.insert("?".into(), json!(1))),
            s => *s = json!("?"),
        }
    });
    let e = Manifest::parse(&src).unwrap_err().to_string();
    let (_, list) = e.split_once("`?`, expected ").unwrap_or_else(|| panic!("{place}: {e}"));
    list.split('`').skip(1).step_by(2).map(str::to_owned).collect()
}

// Поле без строки в `SINCE` ушло бы к ядру, которое отвергнет манифест, без слова об этом при упаковке. Мутации: убрать
// строку `SINCE`; лишняя строка; новое поле или право без строки → красный.
#[test]
fn every_field_is_known_or_listed() {
    let mut new = BTreeSet::new();
    for (place, old) in BETA6 {
        for name in known(place) {
            if !old.contains(&&*name) {
                new.insert(if place.is_empty() { name } else { format!("{place}.{name}") });
            }
        }
    }
    assert_eq!(new, SINCE.iter().map(|(path, _)| (*path).to_owned()).collect());
    // Полей раздела меню разборщик не перечисляет (untagged): новое здесь не соберётся.
    match serde_json::from_value(json!("rules")).unwrap() {
        Section::New { id: _, label: _, icon: _ } => panic!(),
        Section::Shell(s) => assert_eq!(s, ShellSection::Rules),
    }
}

fn refusal(src: &[u8]) -> Option<String> {
    stamp(src, "9.0").err().map(|e| e.to_string())
}

// Мутации: `SINCE` не сверяется; сторонний не сверяется; равная версия — отказ → красный.
#[test]
fn stamp_wants_core_for_new_fields() {
    let own = |core: &str| {
        with(|v| {
            v.as_object_mut().unwrap().retain(|k, _| k != "version" && k != "contract");
            v["requires"]["core"] = json!(core);
        })
    };
    let x = |core: &str| third(|v| v["requires"]["core"] = json!(core));
    for core in ["3.0.0~beta7", "3.0.0", "3.1.0~beta1"] {
        assert_eq!((refusal(&own(core)), refusal(&x(core))), (None, None), "{core}");
    }
    for src in [own("3.0.0~beta6"), x("2.22.3")] {
        let e = refusal(&src).unwrap();
        assert!(e.contains("requires.core") && e.contains("3.0.0~beta7"), "{e}");
    }
}

// Мутации: списки не обходятся; значение не сравнивается; `requires.core` не смотрится; хватает одной строки → красный.
#[test]
fn needs_core_finds_fields_and_values() {
    let since = [("colour", "3.1.0"), ("menu.icon", "3.1.0"), ("capabilities.dns.write", "3.2.0")];
    let of = |v: Value| needs_core(&v, &since).err().map(|e| e.to_string());
    for (v, path) in [
        (json!({"colour": null}), "colour"),
        (json!({"menu": [{"id": "a"}, {"icon": "i"}]}), "menu.icon"),
        (json!({"capabilities": ["ports", "dns.write"]}), "capabilities.dns.write"),
        (json!({"colour": 1, "requires": {"core": "3.0.9"}}), "colour"),
        (json!({"colour": 1, "capabilities": ["dns.write"], "requires": {"core": "3.1.0"}}), "capabilities.dns.write"),
    ] {
        let e = of(v.clone());
        assert!(e.as_ref().is_some_and(|e| e.contains(&format!(": {path} "))), "{v}: {e:?}");
    }
    for v in [
        json!({"icon": 1, "title": "colour", "menu": [{"id": "icon"}], "capabilities": ["dns.read"]}),
        json!({"colour": 1, "menu": [{"icon": 1}], "requires": {"core": "3.1.0"}}),
        json!({"capabilities": ["dns.write"], "requires": {"core": "3.2.0"}}),
        json!(1),
    ] {
        assert_eq!(of(v.clone()), None, "{v}");
    }
}
