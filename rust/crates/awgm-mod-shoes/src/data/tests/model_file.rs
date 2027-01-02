//! The data file: defaults, titles and unknown fields (B10, B16, B41).

use super::*;

// B41, B67: the defaults and the shape of the file.
#[test]
fn b41_the_default_file() {
    assert_eq!(
        serde_json::to_value(Data::default()).expect("serializes"),
        json!({"schema": 3, "owned": {"tun": null, "routes": [], "ntp": []}, "choices": {}, "proxies": [], "model": {
            "rules": [], "groups": [], "ruleSets": [], "rewrites": [],
            "dnsServers": ["https://1.1.1.1/dns-query", "https://8.8.8.8/dns-query"],
            "fakeIp": {"enabled": true, "ipv4Range": "198.18.0.0/15", "ipv6Range": "fc00::/18"},
            "suppressHttps": false, "ruleCacheDir": null, "policy": {"enabled": false, "rest": "direct"}}})
    );
}

// B41: a title is optional and leaves no key behind when there is none.
#[test]
fn b41_title_is_kept_and_optional() {
    let bare = serde_json::to_value(rich()).expect("serializes");
    for place in ["/rules/0", "/groups/0", "/ruleSets/0"] {
        assert_eq!(bare.pointer(place).expect(place).get("title"), None);
        let mut titled = bare.clone();
        titled.pointer_mut(place).expect(place)["title"] = json!("Для телевизора");
        let model: Model = serde_json::from_value(titled.clone()).expect("reads");
        assert_eq!(serde_json::to_value(model).expect("serializes"), titled);
    }
}

// B41: the name of a rule goes without the spaces around it, a blank one is
// none, and it is as long as the name of a group may be.
#[test]
fn b41_the_name_of_a_rule() {
    let named = |title: &str| {
        let mut file = serde_json::to_value(rich()).expect("serializes");
        file["rules"][0]["title"] = json!(title);
        serde_json::from_value::<Model>(file).expect("reads")
    };
    assert_eq!(named("  Кино ").rules[0].title.as_deref(), Some("Кино"));
    assert_eq!(named("   "), rich());
    assert!(build(&named(&"я".repeat(64)), &[]).is_ok());
    let refused = build(&named(&"я".repeat(65)), &[]).expect_err("too long");
    assert_eq!(refused.field.as_deref(), Some("rules[0].title"));
}

// B10, B41: shoes is told nothing of a title.
#[test]
fn b10_a_title_alone_changes_nothing_for_shoes() {
    let mut titled = serde_json::to_value(rich()).expect("serializes");
    titled["groups"][0]["title"] = json!("Для телевизора");
    titled["ruleSets"][0]["title"] = json!("Реклама");
    titled["rules"][0]["title"] = json!("Кино");
    let titled: Model = serde_json::from_value(titled).expect("reads");
    assert_ne!(titled, rich());
    let (with, without) = (build(&titled, &[]), build(&rich(), &[]));
    assert_eq!(
        apply_kind(&without.expect("builds"), &with.expect("builds")),
        Apply::Unchanged
    );
}

// B41: a model without an icon reads and gets no key; a name goes back as it
// came, and shoes is told nothing of it.
#[test]
fn b41_an_icon_is_kept_and_not_told_to_shoes() {
    let mut file = serde_json::to_value(rich()).expect("serializes");
    assert_eq!(file["groups"][0].get("icon"), None);
    file["groups"][0]["icon"] = json!("icon-of-the-page");
    let model: Model = serde_json::from_value(file.clone()).expect("reads");
    assert_eq!(serde_json::to_value(&model).expect("serializes"), file);
    let yaml = |model: &Model| render(&build(model, &[]).expect("builds")).expect("renders");
    assert_eq!(yaml(&model), yaml(&rich()));
    assert!(!yaml(&model).contains("icon-of-the-page"));
}

// B42: the letters and the length of an icon, both edges of it.
#[test]
fn b42_a_name_of_an_icon() {
    let with = |icon: &str| {
        let mut model = rich();
        model.groups[0].icon = Some(icon.to_owned());
        build(&model, &[]).map(|_| ())
    };
    for good in ["x", "flag-nl", "2ip", "Fitness+_Letter", "orz3.Color!iQIYI&bilibili", &"a".repeat(64)] {
        assert_eq!(with(good), Ok(()), "{good}");
    }
    for bad in ["", "a b", " bot", "a/b", "a:b", "a%b", "ы", &"a".repeat(65)] {
        let refused = with(bad).expect_err(bad);
        assert_eq!(refused.field.as_deref(), Some("groups[0].icon"), "{bad}");
    }
}

// B41: a field nobody knows is refused at every level.
#[test]
fn b41_unknown_fields_are_refused() {
    let file = serde_json::to_value(Data {
        model: rich(),
        ..Data::default()
    })
    .expect("serializes");
    serde_json::from_value::<Data>(file.clone()).expect("reads back");
    for place in [
        "",
        "/owned",
        "/model",
        "/model/fakeIp",
        "/model/rules/0",
        "/model/groups/0",
        "/model/ruleSets/0",
        "/model/policy",
    ] {
        let mut changed = file.clone();
        changed.pointer_mut(place).expect(place)["colour"] = json!(1);
        serde_json::from_value::<Data>(changed).expect_err(place);
    }
}

// B16, B41: "suppress HTTPS" is off unless the model says otherwise, and
// switching it needs a reload only.
#[test]
fn b16_b41_suppress_https() {
    let mut file = serde_json::to_value(Data::default()).expect("serializes");
    file["model"]
        .as_object_mut()
        .expect("an object")
        .remove("suppressHttps");
    let model = serde_json::from_value::<Data>(file).expect("reads").model;
    assert!(!model.suppress_https);
    let off = build(&model, &[]).expect("builds");
    let yaml = render(&off).expect("renders");
    assert!(!yaml.contains("dns_https_records"), "{yaml}");
    let mut model = model;
    model.rule_cache_dir = None;
    let off = build(&model, &[]).expect("builds");
    model.suppress_https = true;
    let on = build(&model, &[]).expect("builds");
    let yaml = render(&on).expect("renders");
    assert!(
        yaml.starts_with("- global_settings:\n    dns_https_records: suppress\n\n"),
        "{yaml}"
    );
    assert_eq!(apply_kind(&off, &on), Apply::Reload);
    model.rule_cache_dir = Some("/opt/var/rules".to_owned());
    let yaml = render(&build(&model, &[]).expect("builds")).expect("renders");
    assert!(
        yaml.starts_with(
            "- global_settings:\n    rule_cache_dir: \"/opt/var/rules\"\n    dns_https_records: suppress\n\n"
        ),
        "{yaml}"
    );
    assert_eq!(yaml.matches("global_settings").count(), 1, "{yaml}");
}
