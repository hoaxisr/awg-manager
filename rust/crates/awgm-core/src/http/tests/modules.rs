//! `GET /api/modules`: строки списка.

use super::*;

// B14, B20. Повреждённый модуль — название из каталога выпуска, нет там — имя; `outdated`
// вне каталога или без архива под это ядро — «компонента нет в списке с сервера» и без «Обновить», с
// архивом — без причины. Мутации: название всегда имя; причина всем `outdated`; причина никому;
// причина только по имени в каталоге → красный.
#[tokio::test]
async fn modules_list_broken_and_outdated_rows() {
    let mut x = hx().await;
    let h = "0".repeat(64);
    let other = if ARCH == "mipsel" { "mips" } else { "mipsel" };
    let entry = |n: &str, ru: &str, arch: &str| {
        json!({"name": n, "version": crate::VERSION, "contract": awgm_proto::CONTRACT, "routes": [], "title": {"ru": ru, "en": n}, "description": {"ru": "", "en": ""}, "group": "system", "requires": [],
            "archives": {arch: {"url": "https://h/a", "size": 1, "unpackedSize": 1, "sha256": h}}})
    };
    let c = json!({"modules": [entry("aa", "Альфа", ARCH), entry("pp", "Пэ", ARCH), entry("qq", "Ку", other)]});
    x.listing.catalog = Arc::new(Catalog::parse(c.to_string().as_bytes()).unwrap());
    let d = x.d.join("mods");
    let old = |name: &str| {
        let mut i = test_module(&d, name, "exec sleep 1000");
        let m = Arc::make_mut(&mut i.manifest);
        (m.version, m.contract) = ("0.0.1".into(), None);
        i
    };
    let broken = |n: &str, v: Option<&str>| Found::Broken(Broken { name: n.parse().unwrap(), version: v.map(str::to_owned), reason: "файлы компонента повреждены: x".into() });
    let mut tap = x.w.bus.tap();
    let reg = Registry::new(vec![broken("aa", None), broken("zz", Some("1.0")), Found::Ok(old("oo")), Found::Ok(old("pp")), Found::Ok(old("qq"))]).unwrap();
    let m = x.registry(reg);
    // Негодный ядру не отдаётся и до того, как владелец поставил `outdated`. Мутация: отбирать по состоянию → красный.
    assert_eq!(m.live_ui(), [("zz".parse().unwrap(), "1.0".to_owned())]);
    until(&mut tap, &m, "oo", ModuleState::Outdated).await;
    until(&mut tap, &m, "pp", ModuleState::Outdated).await;
    until(&mut tap, &m, "qq", ModuleState::Outdated).await;
    let (s, v) = x.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::OK);
    let row = |n: &str| v.as_array().unwrap().iter().find(|r| r["name"] == n).unwrap().clone();
    let (aa, zz, pp) = (row("aa"), row("zz"), row("pp"));
    assert_eq!((&aa["title"], &aa["state"], aa.get("version")), (&json!({"ru": "Альфа", "en": "aa"}), &json!("failed"), None), "{aa}");
    assert_eq!(&zz["title"], &json!({"ru": "zz", "en": "zz"}), "{zz}");
    for r in [row("oo"), row("qq")] {
        assert_eq!((&r["state"], &r["reason"], &r["actions"]), (&json!("outdated"), &json!({"code": "not_in_release", "message": "компонента нет в списке с сервера"}), &json!(["reset", "uninstall"])), "{r}");
    }
    assert_eq!((&pp["state"], pp.get("reason"), &pp["actions"]), (&json!("outdated"), None, &json!(["reset", "install", "uninstall"])), "{pp}");
    // Файлы страниц — всех, чья версия известна, кроме `outdated` (panel B2). Мутация: отдавать и их → красный.
    assert_eq!(m.live_ui(), [("zz".parse().unwrap(), "1.0".to_owned())]);
    m.shutdown().await;
}

// Q11, Q14. Мутации: `source` всем с диска `catalog`; причина `outdated` стороннего или «нужно новое ядро» — от
// каталога выпуска; модулю каталога — номер контракта → красный.
#[tokio::test]
async fn modules_list_third_party_rows() {
    let mut x = hx().await;
    let third = |name: &str, contract| {
        let mut i = test_module(&x.d.join("mods"), name, "exec sleep 1000");
        let m = Arc::make_mut(&mut i.manifest);
        (m.version, m.contract, m.author) = ("0.4.1".into(), Some(contract), Some("a".into()));
        Found::Ok(i)
    };
    let bad = Found::Broken(Broken { name: "x-bad".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() });
    let foreign = |n: &str, v: Option<&str>, why| Found::Foreign(Foreign { name: n.parse().unwrap(), version: v.map(str::to_owned), why });
    let core = Misfit::Core("9.0".into());
    let own = [foreign("aa", Some("2.0"), core), foreign("bb", Some("2.0"), Misfit::Contract)];
    let reg = Registry::new([third("x-foo", 1), third("x-new", 2), bad, foreign("x-too", Some("2.0"), Misfit::Contract), foreign("x-two", None, Misfit::Contract)].into_iter().chain(own).collect()).unwrap();
    let m = x.registry(reg);
    m.sync().await;
    let (_, v) = x.call("GET", "/api/modules", None).await;
    let rows: Vec<Value> = v.as_array().unwrap().iter().map(|r| json!([r["name"], r["source"], r["state"], r["version"], r["reason"]["message"]])).collect();
    let want = [
        json!(["aa", "catalog", "outdated", "2.0", "нужен AWG Manager не старее 9.0"]),
        json!(["bb", "catalog", "outdated", "2.0", "список компонентов не получен"]),
        json!(["x-bad", "thirdParty", "failed", null, "файлы компонента повреждены: x"]),
        json!(["x-foo", "thirdParty", "starting", "0.4.1", null]),
        json!(["x-new", "thirdParty", "outdated", "0.4.1", "нужна версия компонента для контракта 1"]),
        json!(["x-too", "thirdParty", "outdated", "2.0", "нужна версия компонента для контракта 1"]),
        json!(["x-two", "thirdParty", "outdated", null, "нужна версия компонента для контракта 1"]),
    ];
    assert_eq!(rows, want);
    assert_eq!((&v[0]["reason"]["code"], &v[0]["reason"]["details"]), (&json!("needs_core"), &json!({"core": "9.0"})));
    // Мутации: чужая версия; `x-bad` без версии → красный.
    assert_eq!(m.live_ui(), [("x-foo".parse().unwrap(), "0.4.1".to_owned())]);
    // Что не прочитано, не выдумано: название — имя, версии нет.
    let bare = json!({
        "name": "x-two", "source": "thirdParty", "title": {"ru": "x-two", "en": "x-two"}, "description": {"ru": "", "en": ""},
        "state": "outdated", "reason": {"code": "wrong_contract", "message": "нужна версия компонента для контракта 1", "details": {"contract": 1}}, "actions": ["install", "uninstall"], "update": false, "hookless": true, "menu": [], "ui": {"routes": []}
    });
    assert_eq!(v[6], bare);
    m.shutdown().await;
}

// B25, B26. Мутации: поле всегда; без `.gz`; вход только сторонним или и чужому контракту; наличие не с диска
// на каждый ответ → красный.
#[tokio::test]
async fn modules_list_entry_only_with_index_js() {
    let mut x = hx().await;
    // Каталог модулей — тот, из которого раздаёт `gate`.
    let d = x.d.join("panel/opt/lib/awgm/modules");
    let at = |name: &str, contract: Option<u32>| {
        let mut i = test_module(&d, name, "exec sleep 1000");
        let m = Arc::make_mut(&mut i.manifest);
        if let Some(c) = contract {
            (m.version, m.contract, m.author) = ("0.4.1".into(), Some(c), Some("a".into()));
        }
        let version = d.join(name).join(&m.version);
        std::fs::create_dir_all(version.join("ui")).unwrap();
        // Как на роутере: `dir` — ссылка `current` рядом с каталогом версии.
        std::os::unix::fs::symlink(".", i.dir.join("current")).unwrap();
        i.dir = i.dir.join("current");
        (Found::Ok(i), version.join("ui"))
    };
    let (own, own_ui) = at("hello", None);
    let (old, old_ui) = at("x-old", Some(2));
    let (foo, ui) = at("x-foo", Some(1));
    for p in [&own_ui, &old_ui] {
        std::fs::write(p.join("index.js"), "").unwrap();
    }
    #[allow(unused_mut, reason = "без `dev` добавлять нечего")]
    let mut all = vec![own, old, foo];
    // `serve --module` dev-ядра: каталога версии раздача не видит — адреса нет.
    #[cfg(feature = "dev")]
    {
        let (mut flag, ui) = at("x-dev", Some(1));
        std::fs::write(ui.join("index.js"), "").unwrap();
        if let Found::Ok(i) = &mut flag {
            i.source = crate::module::Source::Flag;
        }
        all.push(flag);
    }
    let m = x.registry(Registry::new(all).unwrap());
    let (panel, gate) = x.gate();
    gate.open(x.app.clone(), x.access.auth.clone(), m.clone());
    let entries = async || {
        let (_, v) = x.call("GET", "/api/modules", None).await;
        v.as_array().unwrap().iter().filter_map(|r| Some(json!([r["name"], r.get("entry")?]))).collect::<Vec<_>>()
    };
    let want = [json!(["hello", format!("/_x/hello/{}/index.js", crate::VERSION)]), json!(["x-foo", "/_x/x-foo/0.4.1/index.js"])];
    assert_eq!(entries().await, want[..1]);
    for file in ["index.js", "index.js.gz"] {
        std::fs::write(ui.join(file), "").unwrap();
        assert_eq!(entries().await, want, "{file}");
        // По названному адресу вход отдаётся.
        for at in want.iter().map(|w| w[1].as_str().unwrap()) {
            let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
            let r = Request::builder().uri(at).header("accept-encoding", "gzip").header("host", "192.168.1.1").extension(ConnectInfo(peer));
            assert_eq!(panel.clone().oneshot(r.body(Body::empty()).unwrap()).await.unwrap().status(), StatusCode::OK, "{at} {file}");
        }
        std::fs::remove_file(ui.join(file)).unwrap();
        assert_eq!(entries().await, want[..1], "без {file}");
    }
    m.shutdown().await;
}

// M5: каталог не прочитан — `outdated` получает «список компонентов не получен», а не «модуля
// нет». Мутация: причина всегда «компонента нет в списке с сервера» → красный.
#[tokio::test]
async fn modules_list_outdated_with_unread_catalog() {
    let mut x = hx().await;
    let mut old = test_module(&x.d.join("mods"), "oo", "exec sleep 1000");
    Arc::make_mut(&mut old.manifest).contract = None;
    let mut tap = x.w.bus.tap();
    let m = x.modules(vec![old]);
    until(&mut tap, &m, "oo", ModuleState::Outdated).await;
    let (_, v) = x.call("GET", "/api/modules", None).await;
    assert_eq!((&v[0]["state"], &v[0]["reason"]), (&json!("outdated"), &json!({"code": "catalog_unread", "message": "список компонентов не получен"})), "{v}");
    m.shutdown().await;
}

// Мутации: ключ отдаётся всегда; умолчания не подставлены → красный.
#[tokio::test]
async fn http_modules_card_resolved() {
    let mut x = hx().await;
    let d = x.d.join("mods");
    let carded = |name: &str, card: Option<Value>| {
        let mut i = test_module(&d, name, "exec sleep 1000");
        let m = Arc::make_mut(&mut i.manifest);
        m.menu = serde_json::from_value(json!([{"section": "system", "id": "p", "href": "/p", "label": {"ru": "П", "en": "P"}, "order": 1}])).unwrap();
        m.card = card.map(|c| serde_json::from_value(c).unwrap());
        i
    };
    let own = json!({"title": {"ru": "Своя", "en": "Own"}, "href": "/own"});
    let m = x.modules(vec![carded("aa", Some(json!({}))), carded("bb", Some(own.clone())), carded("cc", None)]);
    let (_, v) = x.call("GET", "/api/modules", None).await;
    let aa = &v[0];
    assert_eq!(aa["card"], json!({"title": aa["title"], "href": aa["menu"][0]["href"]}), "{aa}");
    assert_eq!(aa["card"]["href"], "/p", "{aa}");
    assert_eq!(v[1]["card"], own);
    assert!(v[2].get("card").is_none(), "{v}");
    m.shutdown().await;
}
