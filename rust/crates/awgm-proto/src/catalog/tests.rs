//! Тесты каталога: разбор, правила, порядок.

use super::*;
use serde_json::{Value, json};

const H: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn sample() -> Value {
    let ar = |u: &str| json!({"url": u, "size": 1000, "unpackedSize": 4000, "sha256": H});
    json!({
        "modules": [
            {"name": "firc", "version": "3.0.1", "contract": 1, "core": "3.0.0~beta7", "routes": ["/rules"], "title": {"ru": "FIRC", "en": "FIRC"}, "description": {"ru": "р", "en": "d"},
             "group": "rules", "requires": [], "exclusive": "routing",
             "archives": {"mipsel": ar("https://h/firc-mipsel.tar.zst"), "mips": ar("https://h/firc-mips.tar.zst"),
                          "aarch64": ar("file:///opt/firc-aarch64.tar.zst")}},
            {"name": "ingress", "version": "1.2", "contract": 2, "routes": [], "title": {"ru": "VLESS / REALITY", "en": "VLESS / REALITY"}, "description": {"ru": "р", "en": "d"},
             "group": "servers", "requires": ["firc"],
             "archives": {"mipsel": ar("https://h/ingress-mipsel.tar.zst")}}
        ]
    })
}

fn with(f: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut v = sample();
    f(&mut v);
    serde_json::to_vec(&v).unwrap()
}

fn n(s: &str) -> ModuleName {
    s.parse().unwrap()
}

// Мутация на правило: снять проверку → свой случай красный.
#[test]
fn catalog_parses_and_rejects() {
    let l = |ru: &str, en: &str| L10n { ru: ru.into(), en: en.into() };
    let ar = |u: &str| Archive { url: u.into(), size: 1000, unpacked_size: 4000, sha256: H.into(), light: None };
    let want = Catalog {
        external: vec![],
        modules: vec![
            Entry {
                name: n("firc"),
                version: "3.0.1".into(),
                contract: 1,
                core: Some("3.0.0~beta7".into()),
                routes: vec!["/rules".into()],
                notes: None,
                title: l("FIRC", "FIRC"),
                description: l("р", "d"),
                group: ShellSection::Rules,
                requires: vec![],
                exclusive: Some("routing".into()),
                archives: BTreeMap::from([
                    ("mipsel".into(), ar("https://h/firc-mipsel.tar.zst")),
                    ("mips".into(), ar("https://h/firc-mips.tar.zst")),
                    ("aarch64".into(), ar("file:///opt/firc-aarch64.tar.zst")),
                ]),
            },
            Entry {
                name: n("ingress"),
                version: "1.2".into(),
                contract: 2,
                core: None,
                routes: vec![],
                notes: None,
                title: l("VLESS / REALITY", "VLESS / REALITY"),
                description: l("р", "d"),
                group: ShellSection::Servers,
                requires: vec![n("firc")],
                exclusive: None,
                archives: BTreeMap::from([("mipsel".into(), ar("https://h/ingress-mipsel.tar.zst"))]),
            },
        ],
    };
    let got = Catalog::parse(&with(|_| {})).unwrap();
    assert_eq!(got, want);
    assert_eq!(got.get("ingress").unwrap().requires, vec![n("firc")]);
    assert!(got.get("nope").is_none());

    type Case = (&'static str, fn(&mut Value), &'static str);
    let cases: [Case; 21] = [
        ("повтор имени", |v| {
            v["modules"][1]["name"] = json!("firc");
            v["modules"][1]["requires"] = json!([]);
        }, "имя повторено"),
        ("63 символа", |v| v["modules"][0]["archives"]["mips"]["sha256"] = json!(&H[..63]),
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\""),
        ("SHA заглавными", |v| v["modules"][0]["archives"]["mips"]["sha256"] = json!(H.to_uppercase()), "ABCDEF"),
        ("http://", |v| v["modules"][0]["archives"]["mips"]["url"] = json!("http://h/a?key=secret"),
            "firc.archives.mips.url: нужен https:// или file:///"),
        ("зависимость от отсутствующего", |v| v["modules"][1]["requires"] = json!(["ghost"]),
            "\"ghost\": модуля нет в каталоге"),
        ("цикл", |v| v["modules"][0]["requires"] = json!(["ingress"]), "цикл firc -> ingress -> firc"),
        ("size 0", |v| v["modules"][0]["archives"]["mips"]["size"] = json!(0), "archives.mips.size"),
        ("unpackedSize 0", |v| v["modules"][0]["archives"]["mips"]["unpackedSize"] = json!(0), "archives.mips.unpackedSize"),
        ("версия", |v| v["modules"][0]["version"] = json!("current"), "каталог: firc.version = \"current\": не версия"),
        ("версия ядра", |v| v["modules"][0]["core"] = json!("../3"), "каталог: firc.core = \"../3\": не версия"),
        ("без версии", |v| drop(v["modules"][1].as_object_mut().unwrap().remove("version")), "каталог: ingress: missing field `version`"),
        ("без контракта", |v| drop(v["modules"][1].as_object_mut().unwrap().remove("contract")), "каталог: ingress: missing field `contract`"),
        ("адрес страницы", |v| v["modules"][0]["routes"] = json!(["/rules", "//h"]), "каталог: firc.routes = \"//h\": адрес панели"),
        ("ссылка вместо списка", |v| v["modules"][1]["archives"] = json!("https://h/a?key=secret"), "каталог: ingress: ссылка не на своём месте"),
        ("ссылка вместо записей", |v| v["modules"] = json!("https://h/a?key=secret"), "каталог: ссылка не на своём месте"),
        ("запись без имени", |v| v["modules"][1] = json!({"version": "1"}), "каталог: modules[1]: missing field `name`"),
        ("имя негодное", |v| v["modules"][1]["name"] = json!("../x"), "каталог: modules[1]: "),
        ("себя", |v| v["modules"][1]["requires"] = json!(["ingress"]), "ingress.requires = \"ingress\": модуль не зависит от себя"),
        ("без group", |v| drop(v["modules"][0].as_object_mut().unwrap().remove("group")), "каталог: firc: missing field `group`"),
        ("группа движков", |v| v["modules"][0]["exclusive"] = json!("Routing"), "firc.exclusive = \"Routing\": группа"),
        ("пустой sha", |v| v["modules"][0]["archives"]["mips"]["sha256"] = json!(""), "archives.mips.sha256 = \"\""),
    ];
    for (what, f, want) in cases {
        let e = Catalog::parse(&with(f)).unwrap_err();
        assert!(e.contains(want), "{what}: {e}");
        assert!(!e.contains("secret"), "{what}: ссылка в тексте: {e}");
    }
    assert!(Catalog::parse(b"{").is_err());
}

// Каталог бывает новее ядра: незнакомое поле принято на каждом уровне, и у самого каталога (в нём и метка выпуска).
// Мутация: строгий разбор записи или списка сторонних → красный.
#[test]
fn catalog_takes_unknown_fields() {
    let ext = json!([{"name": "x-aa", "title": {"ru": "Т", "en": "T"}, "description": {"ru": "р", "en": "d"}, "group": "servers",
        "author": "А", "archives": {"mips": "https://h/x"}}]);
    let light = json!({"url": "https://h/l", "size": 10, "unpackedSize": 3999, "sha256": H, "reuse": {"bin/e": H}});
    let base = with(|v| {
        v["external"] = ext.clone();
        v["modules"][0]["archives"]["mips"]["light"] = light.clone();
    });
    let newer = with(|v| {
        v["external"] = ext.clone();
        v["modules"][0]["archives"]["mips"]["light"] = light.clone();
        v["version"] = json!("3.0.0~beta9");
        for at in ["", "/modules/0", "/modules/0/title", "/modules/0/archives/mips", "/modules/0/archives/mips/light", "/external/0", "/external/0/title"] {
            v.pointer_mut(at).unwrap()["colour"] = json!({"a": ["red"]});
        }
    });
    assert_eq!(Catalog::parse(&newer).unwrap(), Catalog::parse(&base).unwrap());
}

// Мутации: снять проверку `notes`; смотреть один язык; перевод строки не принимать → красный.
#[test]
fn catalog_notes_bounded() {
    let notes = |ru: &str, en: &str| Catalog::parse(&with(|v| v["modules"][0]["notes"] = json!({"ru": ru, "en": en}))).map(|c| c.modules[0].notes.clone());
    let full = "я".repeat(512);
    assert_eq!(notes(&full, "a\nb"), Ok(Some(L10n { ru: full.clone(), en: "a\nb".into() })));
    for bad in [format!("{full}я"), " \n".into(), "a\rb".into(), "a\u{202E}b".into()] {
        for e in [notes(&bad, "a"), notes("a", &bad)] {
            assert!(e.unwrap_err().starts_with("каталог: firc.notes: "), "{bad:?}");
        }
    }
}

// Правило — то же, что у манифеста (`fit::tests`). Мутации: `contract` или `core` записи не доходят → красный.
#[test]
fn entry_misfit_by_contract_and_core() {
    let c = Catalog::parse(&with(|_| {})).unwrap();
    let (firc, ingress) = (c.get("firc").unwrap(), c.get("ingress").unwrap());
    assert_eq!((firc.misfit("3.0.0~beta7"), firc.misfit("3.0.0~beta6")), (None, Some(Misfit::Core("3.0.0~beta7".into()))));
    assert_eq!(ingress.misfit("3.0.0~beta7"), Some(Misfit::Contract));
}

// R152. Мутация на правило: снять проверку → свой случай красный.
#[test]
fn catalog_light_parses_and_rejects() {
    let light = |v: &mut Value| {
        v["modules"][0]["archives"]["mips"]["light"] =
            json!({"url": "https://h/l?key=secret", "size": 10, "unpackedSize": 3999, "sha256": H, "reuse": {"bin/shoes": H, "licenses/MIT.txt": H}});
    };
    let got = Catalog::parse(&with(light)).unwrap();
    let of = |arch: &str| got.get("firc").unwrap().archives[arch].light.clone();
    let reuse = BTreeMap::from([("bin/shoes".into(), H.into()), ("licenses/MIT.txt".into(), H.into())]);
    assert_eq!(of("mips"), Some(Light { url: "https://h/l?key=secret".into(), size: 10, unpacked_size: 3999, sha256: H.into(), reuse }));
    assert_eq!(of("mipsel"), None);
    // Без облегчённого каталог прежний: лишнего поля нет.
    assert!(!serde_json::to_string(&Catalog::parse(&with(|_| {})).unwrap()).unwrap().contains("light"));

    type Case = (&'static str, Box<dyn Fn(&mut Value)>, &'static str);
    let set = |key: &'static str, to: Value| -> Box<dyn Fn(&mut Value)> { Box::new(move |l| l[key] = to.clone()) };
    let path = |p: &'static str| -> Case { (p, set("reuse", json!({p: H})), "путь — относительный, без ..") };
    let cases: Vec<Case> = vec![
        ("ссылка", set("url", json!("http://h/l?key=secret")), "mips.light.url"),
        ("размер", set("size", json!(0)), "mips.light.size"),
        ("сумма", set("sha256", json!("ab")), "mips.light.sha256"),
        ("не меньше полного", set("unpackedSize", json!(4000)), "mips.light.unpackedSize = 4000"),
        ("пропускать нечего", set("reuse", json!({})), "mips.light.reuse: пусто"),
        ("сумма файла", set("reuse", json!({"bin/shoes": "ab"})), "reuse[\"bin/shoes\"] = \"ab\""),
        path(""),
        path("/bin/shoes"),
        path("bin/"),
        path(".."),
        path("../bin/shoes"),
        path("bin/../../shoes"),
        path("bin//shoes"),
        path("./bin"),
    ];
    for (what, f, want) in cases {
        let e = Catalog::parse(&with(|v| {
            light(v);
            f(&mut v["modules"][0]["archives"]["mips"]["light"]);
        }))
        .unwrap_err();
        assert!(e.contains(want), "{what}: {e}");
        assert!(!e.contains("secret"), "{what}: ссылка в тексте: {e}");
    }
}

// Q14: имя стороннего модуля каталогу не принадлежит. Мутация: снять проверку → красный.
#[test]
fn catalog_rejects_third_party_name() {
    let e = Catalog::parse(&with(|v| {
        v["modules"][0]["name"] = json!("x-firc");
        v["modules"][1]["requires"] = json!([]);
    }))
    .unwrap_err();
    assert!(e.contains("\"x-firc\"") && e.contains("сторонн"), "{e}");
}

// Мутация: вернуть `names` → красный.
#[test]
fn catalog_order_dependencies_first() {
    let e = |name: &str, req: &[&str]| {
        json!({"name": name, "version": "1", "contract": 1, "routes": [], "title": {"ru": "т", "en": "t"}, "description": {"ru": "р", "en": "d"},
               "group": "system", "requires": req, "archives": {}})
    };
    let mut v = sample();
    v["modules"] = json!([e("aa", &["bb"]), e("bb", &["cc"]), e("cc", &[])]);
    let c = Catalog::parse(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(c.order(&[n("aa")]), vec![n("cc"), n("bb"), n("aa")]);
    assert_eq!(c.order(&[n("aa"), n("cc")]), vec![n("cc"), n("bb"), n("aa")]);
    assert_eq!(c.order(&[n("cc"), n("aa")]), vec![n("cc"), n("bb"), n("aa")]);
}

// B29: сторонние в нашем списке. Мутация на правило: снять проверку → свой случай красный.
#[test]
fn catalog_external_parses_and_rejects() {
    let ext = |v: &mut Value| {
        v["external"] = json!([{"name": "x-telegram", "title": {"ru": "Т", "en": "T"}, "description": {"ru": "р", "en": "d"},
            "group": "servers", "author": "Автор", "archives": {"mipsel": "https://h/x-mipsel.tar.zst", "mips": "file:///x.tar.zst"}}]);
    };
    // Без поля — пусто.
    assert_eq!(Catalog::parse(&with(|_| {})).unwrap().external, vec![]);
    let got = Catalog::parse(&with(ext)).unwrap();
    assert_eq!(got.external, vec![External {
        name: n("x-telegram"),
        title: L10n { ru: "Т".into(), en: "T".into() },
        description: L10n { ru: "р".into(), en: "d".into() },
        group: ShellSection::Servers,
        author: "Автор".into(),
        archives: BTreeMap::from([("mipsel".into(), "https://h/x-mipsel.tar.zst".into()), ("mips".into(), "file:///x.tar.zst".into())]),
    }]);

    type Case = (&'static str, fn(&mut Value), &'static str);
    let cases: [Case; 6] = [
        ("своё имя", |v| v["external"][0]["name"] = json!("telegram"), "\"telegram\": нужно имя стороннего"),
        ("повтор", |v| {
            let e = v["external"][0].clone();
            v["external"].as_array_mut().unwrap().push(e);
        }, "имя повторено"),
        ("автор пуст", |v| v["external"][0]["author"] = json!("  "), "x-telegram.author"),
        ("без архивов", |v| v["external"][0]["archives"] = json!({}), "x-telegram.archives: пусто"),
        ("ссылка", |v| v["external"][0]["archives"]["mips"] = json!("https://u:secret@h/a"), "x-telegram.archives.mips: "),
        ("без автора", |v| drop(v["external"][0].as_object_mut().unwrap().remove("author")), "каталог: x-telegram: missing field `author`"),
    ];
    for (what, f, want) in cases {
        let e = Catalog::parse(&with(|v| {
            ext(v);
            f(v);
        }))
        .unwrap_err();
        assert!(e.contains(want), "{what}: {e}");
        assert!(!e.contains("secret"), "{what}: ссылка в тексте: {e}");
    }
}
