use super::*;
use serde_json::{Value, json};

const INGRESS: &str = include_str!("../../testdata/manifest_ingress.json");

fn expected() -> Manifest {
    let l = |ru: &str, en: &str| L10n { ru: ru.into(), en: en.into() };
    Manifest {
        name: "ingress".parse().unwrap(),
        version: "3.1.0".into(),
        contract: None,
        author: None,
        title: l("VLESS / REALITY", "VLESS / REALITY"),
        description: l("VLESS- и REALITY-серверы на роутере", "…"),
        bin: "awgm-mod-ingress".into(),
        executors: vec![Executor { name: "xhttpd".into(), path: "bin/xhttpd".into() }],
        requires: Requires { modules: vec![], kmod: false },
        group: None,
        exclusive: None,
        capabilities: vec![Capability::TunnelsRead, Capability::NdmsRead, Capability::NdmsWrite],
        resources: vec!["ingress.list".into(), "ingress.clients".into()],
        streams: vec!["ingress.clientTraffic".into()],
        public: vec![],
        shares: vec![],
        reads: vec![],
        menu: vec![MenuItem {
            section: Section::Shell(ShellSection::Servers),
            id: "srv-vless".into(),
            href: "/servers/vless".into(),
            label: l("VLESS / Reality", "VLESS / Reality"),
            order: 20,
        }],
        ui: Ui { routes: vec!["/servers/vless".into()] },
        card: None,
        diagnostics: false,
        tunnels: false,
        traffic: false,
        release: false,
        backup: None,
        schema: 1,
    }
}

fn with(f: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut v: Value = serde_json::from_str(INGRESS).unwrap();
    f(&mut v);
    serde_json::to_vec(&v).unwrap()
}

#[test]
fn manifest_parses_contract_example() {
    assert_eq!(Manifest::parse(INGRESS.as_bytes()).unwrap(), expected());
    // В2(б): исходник без `version`, версию дописывает упаковка.
    let src = with(|v| {
        v.as_object_mut().unwrap().remove("version");
    });
    assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("version")));
    assert_eq!(Manifest::parse(&stamp(&src, "3.1.0").unwrap()).unwrap(), expected());
    // Без `public` — пустой список (MODULES.md §3).
    let src = with(|v| {
        v.as_object_mut().unwrap().remove("public");
    });
    assert_eq!(Manifest::parse(&src).unwrap(), expected());
    // Уже со штампом — отказ.
    assert!(matches!(stamp(INGRESS.as_bytes(), "3.1.0"), Err(ManifestError::Invalid(e)) if e.contains("version")));
    // Новый раздел меню.
    let m = Manifest::parse(&with(|v| {
        v["menu"][0]["section"] = json!({"id": "vpn", "label": {"ru": "ВПН", "en": "VPN"}, "icon": "globe"});
    }))
    .unwrap();
    let l = L10n { ru: "ВПН".into(), en: "VPN".into() };
    assert_eq!(m.menu[0].section, Section::New { id: "vpn".into(), label: l, icon: "globe".into() });
    assert_eq!(Capability::NdmsWrite.as_str(), "ndms.write");
    assert_eq!(Capability::TunnelsRead.as_str(), "tunnels.read");
    assert_eq!(Capability::NdmsRead.as_str(), "ndms.read");
}

// Мутация: снять `rename` у `Ports` → красный.
#[test]
fn ports_capability_parses() {
    let m = Manifest::parse(&with(|v| v["capabilities"] = json!(["ports"]))).unwrap();
    assert_eq!(m.capabilities, [Capability::Ports]);
    assert_eq!(serde_json::to_value(Capability::Ports).unwrap(), Capability::Ports.as_str());
}

// Мутация: снять `rename` у `Publications` → красный.
#[test]
fn other_capabilities_parse() {
    for (name, cap) in [("publications", Capability::Publications), ("policies", Capability::Policies), ("backup", Capability::Backup)] {
        let m = Manifest::parse(&with(|v| v["capabilities"] = json!([name]))).unwrap();
        assert_eq!((m.capabilities, cap.as_str()), (vec![cap], name));
    }
}

// П14: разделы оболочки — закрытый список. Мутации: убрать `Rules`; добавить `Manage` → красный.
#[test]
fn shell_sections_match_panel() {
    let section = |s: &str| Manifest::parse(&with(|v| v["menu"][0]["section"] = json!(s))).map(|m| m.menu[0].section.clone());
    for s in ["status", "internet", "servers", "home", "rules", "system"] {
        assert_eq!(serde_json::to_value(section(s).unwrap()).unwrap(), json!(s));
    }
    assert!(matches!(section("manage"), Err(ManifestError::Json(_))));
}

// Группа — раздел меню из того же закрытого списка; сторонний может её не называть. Мутация:
// `String` вместо перечисления → `vpn` принят, красный.
#[test]
fn manifest_group_optional_and_closed() {
    let group = |v: &Value| Manifest::parse(&with(|m| m["group"] = v.clone())).map(|m| m.group);
    assert_eq!(Manifest::parse(INGRESS.as_bytes()).unwrap().group, None);
    assert_eq!(group(&json!("rules")).unwrap(), Some(ShellSection::Rules));
    assert!(matches!(group(&json!("vpn")), Err(ManifestError::Json(e)) if e.contains("vpn")));
}

// §4: нет поля — модуль слова `release` не знает. Мутация: без `default` → красный.
#[test]
fn manifest_release_optional_bool() {
    let release = |v: Value| Manifest::parse(&with(|m| m["release"] = v.clone())).map(|m| m.release);
    assert!(!Manifest::parse(&with(|_| ())).unwrap().release);
    assert!(release(json!(true)).unwrap());
    assert!(matches!(release(json!("yes")), Err(ManifestError::Json(_))));
}

// Мутация: снять `deny_unknown_fields` у `Manifest` → красный.
#[test]
fn manifest_unknown_field_named() {
    let src = with(|v| v["colour"] = json!("red"));
    assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("colour")));
    // Вложенные типы — тоже.
    let src = with(|v| v["menu"][0]["label"]["de"] = json!("x"));
    assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("de")));
    // Untagged `Section`: отказ есть, имени поля serde не называет (F7).
    let src = with(|v| {
        v["menu"][0]["section"] = json!({"id": "vpn", "label": {"ru": "В", "en": "V"}, "icon": "g", "x": 1});
    });
    assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(_))));
}

// Мутация: не проверять первый символ (`v[0]`) → `.new`, `.staging` приняты, красный.
#[test]
fn manifest_version_is_one_component() {
    let long = "1".repeat(33);
    for bad in ["../../x", "../x", "a/b", "~beta1", "current", ".new", ".staging", "", long.as_str()] {
        let src = with(|v| v["version"] = json!(bad));
        match Manifest::parse(&src) {
            Err(ManifestError::Invalid(e)) => assert!(e.starts_with("version"), "{bad:?}: {e}"),
            r => panic!("{bad:?}: {r:?}"),
        }
    }
    for ok in ["3.0.0", "3.0.0~beta1", "3.0.0~beta1+r5", "dev-1+g0a", "origin.json", &"1".repeat(32)] {
        let m = Manifest::parse(&with(|v| v["version"] = json!(ok))).unwrap();
        assert_eq!(m.version, ok);
    }
}

/// Манифест стороннего модуля `x-foo`.
fn third(f: impl FnOnce(&mut Value)) -> Vec<u8> {
    with(|v| {
        for (k, x) in [("name", json!("x-foo")), ("version", json!("0.4.1")), ("contract", json!(1)), ("author", json!("Автор"))] {
            v[k] = x;
        }
        v["resources"] = json!(["x-foo.list"]);
        v["streams"] = json!([]);
        v["menu"][0]["href"] = json!("/x/x-foo");
        v["ui"]["routes"] = json!(["/x/x-foo"]);
        f(v);
    })
}

// Q11, Q14. Мутация на правило: снять проверку → свой случай красный.
#[test]
fn manifest_third_party_fields() {
    let m = Manifest::parse(&third(|v| v["public"] = json!(["/api/m/x-foo/sub"]))).unwrap();
    assert_eq!((m.name.as_str(), m.contract, m.author.as_deref()), ("x-foo", Some(1), Some("Автор")));
    assert_eq!(m.resources, ["x-foo.list"]);
    // Номер, которого ядро не знает, — не порча манифеста: решает `compatible`.
    assert_eq!(Manifest::parse(&third(|v| v["contract"] = json!(2))).unwrap().contract, Some(2));
    let long = "я".repeat(64);
    assert_eq!(Manifest::parse(&third(|v| v["author"] = json!(long))).unwrap().author, Some(long));
    let without = |k: &str| third(|v| drop(v.as_object_mut().unwrap().remove(k)));
    for (what, src, field) in [
        ("без contract", without("contract"), "contract"),
        ("без author", without("author"), "author"),
        ("пустой author", third(|v| v["author"] = json!("")), "author"),
        ("65 символов", third(|v| v["author"] = json!("a".repeat(65))), "author"),
        ("перевод строки", third(|v| v["author"] = json!("a\nb")), "author"),
        ("contract у модуля каталога", with(|v| v["contract"] = json!(1)), "contract"),
        ("author у модуля каталога", with(|v| v["author"] = json!("a")), "author"),
        ("чужой ключ", third(|v| v["resources"] = json!(["foo.list"])), "resources[0]"),
        ("право каталога", third(|v| v["capabilities"] = json!(["policies", "backup"])), "capabilities[1] = \"backup\": только у компонентов каталога"),
    ] {
        match Manifest::parse(&src) {
            Err(ManifestError::Invalid(e)) => assert!(e.starts_with(field), "{what}: {e}"),
            r => panic!("{what}: {r:?}"),
        }
    }
}

// Мутации: снять проверку пробелов, длины, любого из диапазонов; не проверять одно из полей →
// красный.
#[test]
fn manifest_shown_text_visible() {
    type Put = fn(&mut Value, &str);
    fn lock(v: &mut Value, path: &str, title: &str) {
        v["exclusive"] = json!({"group": "g", "locks": [{"path": path, "title": title}]});
    }
    fn section(v: &mut Value, ru: &str, en: &str, icon: &str) {
        v["menu"][0]["section"] = json!({"id": "vpn", "label": {"ru": ru, "en": en}, "icon": icon});
    }
    // Поле, предел, обязательное начало, запись.
    let fields: [(&str, usize, &str, Put); 15] = [
        ("author", 64, "", |v, s| v["author"] = json!(s)),
        ("title.ru", 64, "", |v, s| v["title"]["ru"] = json!(s)),
        ("title.en", 64, "", |v, s| v["title"]["en"] = json!(s)),
        ("description.ru", 256, "", |v, s| v["description"]["ru"] = json!(s)),
        ("description.en", 256, "", |v, s| v["description"]["en"] = json!(s)),
        ("menu[0].label.ru", 64, "", |v, s| v["menu"][0]["label"]["ru"] = json!(s)),
        ("menu[0].label.en", 64, "", |v, s| v["menu"][0]["label"]["en"] = json!(s)),
        ("menu[0].section.label.ru", 64, "", |v, s| section(v, s, "a", "globe")),
        ("menu[0].section.label.en", 64, "", |v, s| section(v, "a", s, "globe")),
        ("menu[0].section.icon", 64, "", |v, s| section(v, "a", "a", s)),
        ("exclusive.locks[0].title", 64, "", |v, s| lock(v, "/tmp/x", s)),
        ("exclusive.locks[0].path", 256, "/", |v, s| lock(v, s, "X")),
        ("bin", 256, "", |v, s| v["bin"] = json!(s)),
        ("executors[0].name", 64, "", |v, s| v["executors"][0]["name"] = json!(s)),
        ("executors[0].path", 256, "", |v, s| v["executors"][0]["path"] = json!(s)),
    ];
    let mut bad = vec!["a\nb".to_owned()];
    for r in [
        '\u{AD}'..='\u{AD}',
        '\u{61C}'..='\u{61C}',
        '\u{200B}'..='\u{200F}',
        '\u{2028}'..='\u{202E}',
        '\u{2060}'..='\u{2064}',
        '\u{2066}'..='\u{2069}',
        '\u{FEFF}'..='\u{FEFF}',
    ] {
        bad.extend(r.map(|c| format!("a{c}b")));
    }
    for (field, max, head, put) in fields {
        let mut bad = bad.clone();
        bad.push("я".repeat(max + 1 - head.len()));
        if head.is_empty() {
            bad.extend([" ", "\u{a0}\u{3000} "].map(str::to_owned));
        }
        // Описания может и не быть.
        if head.is_empty() && !field.starts_with("description") {
            bad.push(String::new());
        }
        for s in bad.iter().map(|s| format!("{head}{s}")) {
            match Manifest::parse(&third(|v| put(v, &s))) {
                Err(ManifestError::Invalid(e)) => assert!(e.starts_with(field), "{field} {s:?}: {e}"),
                r => panic!("{field} {s:?}: {r:?}"),
            }
        }
        for s in ["я".repeat(max - head.len()), "Ünï «Ко» — 日本 & Co.".to_owned()] {
            Manifest::parse(&third(|v| put(v, &format!("{head}{s}")))).unwrap();
        }
    }
    Manifest::parse(&third(|v| v["description"] = json!({"ru": "", "en": ""}))).unwrap();
    let group = |n: usize| Manifest::parse(&third(|v| v["exclusive"] = json!({"group": "g".repeat(n)})));
    assert!(group(64).is_ok() && group(65).is_err());
    // Название модуля каталога — по тому же правилу.
    assert!(Manifest::parse(&with(|v| v["title"]["ru"] = json!("\u{202E}x"))).is_err());
}

// Запись `public` значит одно: сам путь и вложенное. Весь модуль ею не открыть, и нет записей, которые ядро
// не применит никогда. Мутации: без отказа «/» на конце; без `plain_path`; без предела
// длины → красный.
#[test]
fn manifest_public_entries_are_effective() {
    let parse = |s: &str| Manifest::parse(&third(|v| v["public"] = json!(["/api/m/x-foo/ok", s])));
    for tail in ["rpc", "rpc/a", "a.b", ".well-known/x", "a_b-c~d@e:f!$&'()*+,="] {
        let s = format!("/api/m/x-foo/{tail}");
        assert_eq!(parse(&s).unwrap().public[1], s);
    }
    let bad = [
        "", "/", "rpc/", "rpc//a", "/rpc", "%72pc", "rpc;a", "rpc\\a", "../x-bar/rpc", "rpc/..", "a..b", ".", "./rpc", "rpc/./a", "rpc/.", "rpc?a", "rpc#a", "r c", " ", "я", "rpc/．．",
        "a\nb", "a\u{200B}b",
    ];
    for s in bad.map(|t| format!("/api/m/x-foo/{t}")).iter().map(String::as_str).chain(["/api/m/x-foo", "/api/m/x-foobar/rpc", "/api/m/x-bar/rpc", ""]) {
        match parse(s) {
            Err(ManifestError::Invalid(e)) => assert!(e.starts_with("public[1]"), "{s:?}: {e}"),
            r => panic!("{s:?}: {r:?}"),
        }
    }
    let long = |n: usize| format!("/api/m/x-foo/{}", "a".repeat(n - "/api/m/x-foo/".len()));
    assert!(parse(&long(256)).is_ok() && parse(&long(257)).is_err());
}

// Адрес не уводит на чужой узел, id — без сюрпризов. Мутация: снять любое из условий или проверку
// одного из полей → красный.
#[test]
fn manifest_addresses_and_ids_strict() {
    type Put = fn(&mut Value, &str);
    fn check(fields: &[(&str, Put)], bad: &[&str], ok: &[&str]) {
        for (field, put) in fields {
            for s in bad {
                match Manifest::parse(&with(|v| put(v, s))) {
                    Err(ManifestError::Invalid(e)) => assert!(e.starts_with(field), "{field} {s:?}: {e}"),
                    r => panic!("{field} {s:?}: {r:?}"),
                }
            }
            for s in ok {
                Manifest::parse(&with(|v| put(v, s))).unwrap();
            }
        }
    }
    let long = |n: usize| format!("/{}", "a".repeat(n - 1));
    check(
        &[("menu[0].href", |v, s| v["menu"][0]["href"] = json!(s)), ("ui.routes[0]", |v, s| v["ui"]["routes"][0] = json!(s))],
        &["", "a/b", "//evil.example/x", "/\\evil.example", "/a\\b", "/a b", "/я", "/a\nb", "/a\u{202e}b", &long(257)],
        &["/", "/a", "/a/b?c=%20&d#e", &long(256)],
    );
    check(
        &[("menu[0].id", |v, s| v["menu"][0]["id"] = json!(s)), ("menu[0].section.id", |v, s| v["menu"][0]["section"] = json!({"id": s, "label": {"ru": "В", "en": "V"}, "icon": "globe"}))],
        &["", "a b", "a/b", "я", "a\nb", "a\u{202e}b", &"a".repeat(65)],
        &["srv-wireguard", "A.b_1", &"a".repeat(64)],
    );
}

type Put = fn(&mut Value, &str);
const ADDRESSES: [(&str, Put); 2] = [("menu[0].href", |v, s| v["menu"][0]["href"] = json!(s)), ("ui.routes[0]", |v, s| v["ui"]["routes"][0] = json!(s))];

fn refused(src: Vec<u8>, field: &str) {
    match Manifest::parse(&src) {
        Err(ManifestError::Invalid(e)) => assert!(e.starts_with(field), "{field}: {e}"),
        r => panic!("{field}: {r:?}"),
    }
}

// B26. Мутации: `starts_with` без границы сегмента; без `plain_path`; без правила → красный.
#[test]
fn manifest_third_party_routes_under_x() {
    for (field, put) in ADDRESSES {
        for ok in ["/x/x-foo", "/x/x-foo/", "/x/x-foo/a/b"] {
            Manifest::parse(&third(|v| put(v, ok))).unwrap();
        }
        for bad in ["/x/x-foobar", "/x/other", "/x", "/settings", "/x/x-foo/../x-bar", "/x/x-foo/%2e%2e/a", "/x/x-foo?a=1"] {
            refused(third(|v| put(v, bad)), field);
        }
    }
}

// B26. Мутации: без правила; `starts_with` без границы сегмента; путь вместе с запросом → красный.
#[test]
fn manifest_catalog_routes_not_reserved() {
    for (field, put) in ADDRESSES {
        for bad in ["/x", "/x/a", "/_x/a", "/_app", "/_app/a", "/api", "/api/m/ingress", "/api?a", "/mcp", "/mcp/a", "/.well-known", "/.well-known/x"] {
            refused(with(|v| put(v, bad)), field);
        }
        for ok in ["/xray", "/x-a", "/apis", "/_apps", "/a/api", "/mcpx"] {
            Manifest::parse(&with(|v| put(v, ok))).unwrap();
        }
    }
    // Записи, которые браузер или маршрутизатор панели свернёт в занятое начало.
    for (field, put) in ADDRESSES {
        for bad in ["/a/../x/x-foo", "/./_app/a", "/%78/x-foo"] {
            refused(with(|v| put(v, bad)), field);
        }
    }
    // Манифесты модулей из дерева правилу отвечают.
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let all: Vec<_> = std::fs::read_dir(crates).unwrap().filter_map(|d| std::fs::read(d.unwrap().path().join("manifest.json")).ok()).collect();
    assert!(all.len() >= 6, "{}", all.len());
    for src in all {
        Manifest::parse(&stamp(&src, "3.1.0").unwrap()).unwrap();
    }
}

// Q11: чужой контракт узнаётся и там, где строгий разбор отказывает. Мутации: без сверки имени →
// модуль каталога «чужой»; без сверки номера → свой контракт «чужой»; версия без проверки → `../x`
// — красный.
#[test]
fn manifest_foreign_contract_read_loosely() {
    let new = |c: Value, v: Value| {
        third(|m| {
            m["contract"] = c;
            m["version"] = v;
            m["colour"] = json!("red");
            m["bin"] = json!(["a", "b"]);
        })
    };
    let src = new(json!(2), json!("2.0"));
    assert!(Manifest::parse(&src).is_err());
    let f = |version: Option<&str>| Some(Foreign { name: "x-foo".parse().unwrap(), version: version.map(str::to_owned) });
    assert_eq!(Foreign::read(&src), f(Some("2.0")));
    for v in [json!(null), json!(2), json!({"major": 2}), json!("../x"), json!("a\nb")] {
        assert_eq!(Foreign::read(&new(json!(2), v.clone())), f(None), "{v}");
    }
    assert_eq!(Foreign::read(&third(|v| v["contract"] = json!(0))), f(Some("0.4.1")));
    for c in [json!(1), json!("2"), json!(null), json!(-1)] {
        assert_eq!(Foreign::read(&new(c.clone(), json!("2.0"))), None, "{c}");
    }
    assert_eq!(Foreign::read(&with(|v| v["contract"] = json!(2))), None);
    assert_eq!(Foreign::read(b"{"), None);
    // Свой контракт — незнакомое поле по-прежнему отказ с его именем.
    assert!(matches!(Manifest::parse(&third(|v| v["colour"] = json!("red"))), Err(ManifestError::Json(e)) if e.contains("colour")));
}

// Q11: версия стороннего — его. Мутации: подставить версию выпуска; не требовать своей; не
// отказывать модулю каталога → красный.
#[test]
fn stamp_third_party_keeps_own_version() {
    let m = Manifest::parse(&stamp(&third(|_| {}), "3.1.0").unwrap()).unwrap();
    assert_eq!((m.name.as_str(), m.version.as_str()), ("x-foo", "0.4.1"));
    let src = third(|v| drop(v.as_object_mut().unwrap().remove("version")));
    assert!(matches!(stamp(&src, "3.1.0"), Err(ManifestError::Invalid(e)) if e.starts_with("version") && e.contains("сторонн")));
    assert!(matches!(stamp(INGRESS.as_bytes(), "3.1.0"), Err(ManifestError::Invalid(e)) if e.contains("дописывает упаковка")));
}

// Q11. Мутации: версия у всех; номер контракта у всех → красный.
#[test]
fn manifest_compatible_by_version_or_contract() {
    let own = Manifest::parse(INGRESS.as_bytes()).unwrap();
    assert!(own.compatible("3.1.0") && !own.compatible("3.1.1"));
    let x = |c: u32| Manifest::parse(&third(|v| v["contract"] = json!(c))).unwrap();
    assert!(x(crate::CONTRACT).compatible("3.1.0"));
    for bad in [crate::CONTRACT + 1, crate::CONTRACT - 1] {
        assert!(!x(bad).compatible("0.4.1"), "{bad}");
    }
}

// Мутация на каждое правило: снять проверку → свой случай красный (случаи независимы:
// каждый ломает ровно одно правило).
#[test]
fn manifest_rules_reject() {
    type Case = (&'static str, fn(&mut Value));
    let cases: [Case; 21] = [
        ("other.list", |v| v["resources"][1] = json!("other.list")),
        ("other.s", |v| v["streams"][0] = json!("other.s")),
        (r"ingress.a\nb", |v| v["resources"][1] = json!("ingress.a\nb")),
        (r"ingress.a\rb", |v| v["streams"][0] = json!("ingress.a\rb")),
        ("ingress.ключ", |v| v["streams"][0] = json!("ingress.ключ")),
        ("../bin", |v| v["bin"] = json!("../bin")),
        ("/opt/bin/x", |v| v["bin"] = json!("/opt/bin/x")),
        ("bin/../../x", |v| v["executors"][0]["path"] = json!("bin/../../x")),
        ("/api/m/firc/x", |v| v["public"] = json!(["/api/m/firc/x"])),
        ("servers/wg", |v| v["menu"][0]["href"] = json!("servers/wg")),
        ("srv", |v| v["ui"]["routes"][0] = json!("srv")),
        ("ingress", |v| v["requires"]["modules"] = json!(["firc", "ingress"])),
        ("backup.files[0]", |v| v["backup"] = json!({"files": ["/etc/passwd"]})),
        ("exclusive.locks", |v| {
            v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/x.lock", "title": "X"}]});
            v["backup"] = json!({"files": ["/opt/x"], "lock": "/tmp/x.lock"});
        }),
        ("exclusive.group", |v| v["exclusive"] = json!({"group": ""})),
        ("Routing", |v| v["exclusive"] = json!({"group": "Routing"})),
        ("tmp/x.lock", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "tmp/x.lock", "title": "X"}]})),
        ("/tmp/../x.lock", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/../x.lock", "title": "X"}]})),
        ("exclusive.locks[0].path", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/", "title": "X"}]})),
        ("exclusive.locks[0].title", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/x.lock", "title": ""}]})),
        ("exclusive.locks[1].path", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/x.lock", "title": "X"}, {"path": "/tmp//x.lock", "title": "Y"}]})),
    ];
    for (bad, f) in cases {
        match Manifest::parse(&with(f)) {
            Err(ManifestError::Invalid(e)) => assert!(e.contains(bad), "{bad}: {e}"),
            r => panic!("{bad}: {r:?}"),
        }
    }
    // Законные формы тех же полей проходят.
    let ok = with(|v| {
        v["public"] = json!(["/api/m/ingress/sub"]);
        v["requires"]["modules"] = json!(["firc"]);
        v["streams"] = json!(["ingress.Peer_1-x.y"]);
        v["executors"][0]["path"] = json!("./bin/x..y");
        v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/firc/fircd.lock", "title": "FIRC"}]});
    });
    let x = Manifest::parse(&ok).unwrap().exclusive.unwrap();
    assert_eq!((x.group.as_str(), x.locks[0].title.as_str()), ("routing", "FIRC"));
    let m = Manifest::parse(&with(|v| v["exclusive"] = json!({"group": "routing"}))).unwrap();
    assert!(m.exclusive.unwrap().locks.is_empty());
    // Закрытый список прав.
    let src = with(|v| v["capabilities"][0] = json!("ndms.admin"));
    assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("ndms.admin")));
    // `tunnels.write` — в списке (задача 8а); `tunnels.delete` — нет.
    let m = Manifest::parse(&with(|v| v["capabilities"][0] = json!("tunnels.write"))).unwrap();
    assert_eq!(m.capabilities[0], Capability::TunnelsWrite);
    assert_eq!(Capability::TunnelsWrite.as_str(), "tunnels.write");
    let src = with(|v| v["capabilities"][0] = json!("tunnels.delete"));
    assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("tunnels.delete")));
}

/// Пример с объявленной карточкой и её ресурсом.
fn carded(card: Value, f: impl FnOnce(&mut Value)) -> Vec<u8> {
    with(|v| {
        v["card"] = card;
        v["resources"] = json!(["ingress.card"]);
        f(v);
    })
}

// Мутации: поле обязательное; без `deny_unknown_fields` → красный.
#[test]
fn manifest_card_optional_and_closed() {
    let card = |src: Vec<u8>| Manifest::parse(&src).map(|m| m.card);
    assert_eq!(card(INGRESS.into()).unwrap(), None);
    assert_eq!(card(carded(json!({}), |_| {})).unwrap(), Some(CardDecl { href: None, title: None }));
    assert!(matches!(card(carded(json!({"icon": "g"}), |_| {})), Err(ManifestError::Json(e)) if e.contains("icon")));
}

// Мутация: снять проверку ресурса → красный.
#[test]
fn manifest_card_needs_resource() {
    let src = with(|v| v["card"] = json!({}));
    assert!(matches!(Manifest::parse(&src), Err(ManifestError::Invalid(e)) if e.contains("ingress.card")));
}

// Мутация: снять проверку ресурса у `tunnels` → красный.
#[test]
fn manifest_tunnels_need_resource() {
    let with_resources = |r: Value| Manifest::parse(&with(|v| (v["tunnels"], v["resources"]) = (json!(true), r)));
    let e = with_resources(json!(["ingress.card"]));
    assert!(matches!(&e, Err(ManifestError::Invalid(e)) if e.contains("tunnels: нужен ресурс \"ingress.tunnels\"")), "{e:?}");
    assert!(with_resources(json!(["ingress.tunnels"])).unwrap().tunnels);
}

// Мутация: снять запрет обоих полей → красный.
#[test]
fn manifest_traffic_excludes_tunnels() {
    let set = |tunnels: bool| Manifest::parse(&with(|v| (v["traffic"], v["tunnels"], v["resources"]) = (json!(true), json!(tunnels), json!(["ingress.tunnels"]))));
    assert!(set(false).unwrap().traffic);
    assert!(matches!(set(true), Err(ManifestError::Invalid(e)) if e.starts_with("traffic: ")));
}

// Мутация: свой разбор адреса вместо `addr` → красный.
#[test]
fn manifest_card_third_party_href_inside_own_pages() {
    let foo = |href: &str| {
        Manifest::parse(&third(|v| {
            v["resources"] = json!(["x-foo.card"]);
            v["card"] = json!({"href": href});
        }))
    };
    assert!(foo("/x/x-foo/a").is_ok());
    for bad in ["/x/x-bar", "/tunnels", "/x/x-foo/../y", "//evil"] {
        assert!(matches!(foo(bad), Err(ManifestError::Invalid(e)) if e.starts_with("card.href")), "{bad}");
    }
    let own = Manifest::parse(&carded(json!({"href": "/api/x"}), |_| {}));
    assert!(matches!(own, Err(ManifestError::Invalid(e)) if e.starts_with("card.href")));
}

// Мутация: не звать `label` для `card.title` → красный.
#[test]
fn manifest_card_title_rules() {
    for bad in ["я".repeat(65).as_str(), "а\nб", "а\u{200B}б"] {
        let src = carded(json!({"title": {"ru": bad, "en": "ok"}}), |_| {});
        assert!(matches!(Manifest::parse(&src), Err(ManifestError::Invalid(e)) if e.starts_with("card.title.ru")), "{bad:?}");
    }
}

// Открытое и читаемое у соседа. Мутации: `shares` вне цикла; без сравнения со своим именем; без проверки символов.
#[test]
fn shares_and_reads_keys() {
    let m = Manifest::parse(&with(|v| {
        v["shares"] = json!(["ingress.list-v_2"]);
        v["reads"] = json!(["firc.groups", "x-foo.items"]);
    }))
    .unwrap();
    assert_eq!((&*m.shares, &*m.reads), (&["ingress.list-v_2".to_owned()][..], &["firc.groups".to_owned(), "x-foo.items".to_owned()][..]));
    for (field, key) in [
        ("shares", "firc.groups"),
        ("shares", "ingress.a/b"),
        ("reads", "ingress.list"),
        ("reads", "firc"),
        ("reads", ".groups"),
        ("reads", "firc.a/b"),
    ] {
        let r = Manifest::parse(&with(|v| v[field] = json!([key])));
        assert!(matches!(&r, Err(ManifestError::Invalid(e)) if e.contains(&format!("{field}[0]"))), "{field} {key}: {r:?}");
    }
}
