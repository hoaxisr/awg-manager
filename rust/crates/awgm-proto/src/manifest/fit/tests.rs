use serde_json::json;

use super::*;
use crate::manifest::ManifestError;
use crate::manifest::tests::{third, with};

/// Ядро, для которого меряется годность.
const OURS: &str = "3.1.0";

fn core(need: &str) -> Option<Misfit> {
    Some(Misfit::Core(need.to_owned()))
}

// Своя версия модуля не смотрится ни у кого. Мутации: контракт раньше ядра; `core` не смотрится; равная версия ядра —
// «старее»; сравнение строк вместо версий; сверка только у сторонних → красный.
#[test]
fn misfit_by_contract_and_core() {
    let fits = |contract: Value, need: Option<&str>| {
        let set = |v: &mut Value| {
            v["version"] = json!("0.4.1");
            v["contract"] = contract.clone();
            if let Some(need) = need {
                v["requires"]["core"] = json!(need);
            }
        };
        let [own, x] = [with(set), third(set)].map(|src| Manifest::parse(&src).unwrap().misfit(OURS));
        assert_eq!(own, x);
        own
    };
    for need in [None, Some("3.1.0"), Some("3.1.0~beta7"), Some("3.0.19")] {
        assert_eq!(fits(json!(CONTRACT), need), None, "{need:?}");
        for other in [CONTRACT - 1, CONTRACT + 1] {
            assert_eq!(fits(json!(other), need), Some(Misfit::Contract), "{other} {need:?}");
        }
    }
    for need in ["3.1.1", "3.10.0~beta1", "3.1.0+r5"] {
        assert_eq!(fits(json!(CONTRACT), Some(need)), core(need));
        assert_eq!(fits(json!(CONTRACT + 1), Some(need)), core(need));
    }
    // Компонент бет 3–6.
    let old = with(|v| drop(v.as_object_mut().unwrap().remove("contract")));
    assert_eq!(Manifest::parse(&old).unwrap().misfit(OURS), Some(Misfit::Contract));
    let bad = with(|v| v["requires"]["core"] = json!("../3.1"));
    assert!(matches!(Manifest::parse(&bad), Err(ManifestError::Invalid(e)) if e.starts_with("requires.core")));
}

// Q11: чужой контракт и нужное ядро узнаются и там, где строгий разбор отказывает. Мутации: без сверки номера → свой
// контракт «чужой»; версия без проверки → `../x`; `requires.core` не читается; сторонний без номера — «чужой» → красный.
#[test]
fn foreign_read_loosely() {
    let new = |name: &str, contract: Value, version: Value, need: Value| {
        let m = json!({"name": name, "contract": contract, "version": version, "requires": {"core": need, "x": 1}, "colour": "red", "bin": ["a"]});
        m.to_string().into_bytes()
    };
    let read = |src: &[u8]| Foreign::read(src, OURS);
    let is = |name: &str, version: Option<&str>, why: Misfit| Some(Foreign { name: name.parse().unwrap(), version: version.map(str::to_owned), why });
    for name in ["x-foo", "hello"] {
        let src = new(name, json!(2), json!("2.0"), json!(null));
        assert!(Manifest::parse(&src).is_err());
        assert_eq!(read(&src), is(name, Some("2.0"), Misfit::Contract));
        for v in [json!(null), json!(2), json!({"major": 2}), json!("../x"), json!("a\nb")] {
            assert_eq!(read(&new(name, json!(2), v.clone(), json!(null))), is(name, None, Misfit::Contract), "{v}");
        }
        // Свой контракт, но форма нового ядра.
        assert_eq!(read(&new(name, json!(1), json!("2.0"), json!("3.2.0"))), is(name, Some("2.0"), Misfit::Core("3.2.0".into())));
        for need in [json!(null), json!("3.1.0"), json!("../9"), json!(9), json!({"v": "9"})] {
            assert_eq!(read(&new(name, json!(1), json!("2.0"), need.clone())), None, "{need}");
        }
        for c in [json!("2"), json!(-1)] {
            assert_eq!(read(&new(name, c.clone(), json!("2.0"), json!("3.2.0"))), None, "{c}");
        }
    }
    assert_eq!(read(br#"{"name":"hello","version":"3.0.0~beta6","colour":1}"#), is("hello", Some("3.0.0~beta6"), Misfit::Contract));
    assert_eq!(read(br#"{"name":"x-foo","version":"1.0","colour":1}"#), None);
    assert_eq!(read(b"{"), None);
    // Годный контракт — незнакомое поле по-прежнему отказ с его именем.
    assert!(matches!(Manifest::parse(&third(|v| v["colour"] = json!("red"))), Err(ManifestError::Json(e)) if e.contains("colour")));
}
