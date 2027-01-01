//! The data files of the earlier schemas, which routers have.

use super::*;
use awgm_devkit::TmpDir;

/// All that schema 1 had, written by hand as the module wrote it.
fn first() -> Value {
    json!({
        "schema": 1,
        "model": {
            "rules": [{"sources": ["192.168.1.5"], "domains": ["a.example"], "domainSuffixes": ["b.example"],
                       "ipCidrs": ["203.0.113.0/24"], "ruleSets": ["ads"], "quic": true,
                       "target": {"tunnel": "t-aaaaaa"}}],
            "groups": [{"tag": "auto", "title": "Дом", "icon": "zap", "kind": "selector",
                        "members": ["t-bbbbbb", "t-aaaaaa"]},
                       {"tag": "spare", "kind": "fallback", "members": ["t-aaaaaa"]}],
            "ruleSets": [{"tag": "ads", "title": "Реклама", "url": "https://e.example/a.srs", "format": "srs",
                          "updateInterval": "1d", "via": "t-cccccc"}],
            "rewrites": [{"pattern": "nas.home", "addresses": ["192.0.2.1"]}],
            "dnsServers": ["https://9.9.9.9/dns-query"],
            "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/16", "ipv6Range": null},
            "suppressHttps": true, "fallback": {"group": "auto"}, "ruleCacheDir": "lists"
        },
        "owned": {"tun": "OpkgTun0", "routes": ["203.0.113.0/24"], "ntp": ["89.109.251.21"], "ntpUnfinished": true},
        "choices": {"auto": "t-aaaaaa", "gone": "t-dddddd"}
    })
}

// B41, B72. Mutations: the members or the choices left as they were; anything
// else lost on the way: red.
#[tokio::test]
async fn b41_a_file_of_schema_1_loses_nothing() {
    let d = TmpDir::new("shoes-up");
    let path = d.join("shoes.json");
    std::fs::write(&path, first().to_string()).expect("written");
    let read = || std::fs::read(&path).expect("a file");
    let data = Data::clone(&open(path.clone()).expect("opens").get());

    let mut want = first();
    want["schema"] = json!(3);
    want["model"].as_object_mut().expect("model").remove("fallback");
    want["model"]["groups"][0]["members"] = json!([{"tunnel": "t-bbbbbb"}, {"tunnel": "t-aaaaaa"}]);
    want["model"]["groups"][1]["members"] = json!([{"tunnel": "t-aaaaaa"}]);
    want["choices"] = json!({"auto": {"tunnel": "t-aaaaaa"}, "gone": {"tunnel": "t-dddddd"}});
    want["proxies"] = json!([]);
    want["model"]["policy"] = json!({"enabled": false, "rest": "direct"});
    let written = read();
    assert_eq!(serde_json::from_slice::<Value>(&written).expect("json"), want);

    assert_eq!(*open(path.clone()).expect("opens again").get(), data);
    assert_eq!(read(), written);
}

// Files of the first builds lack what came later within schema 1.
#[tokio::test]
async fn b41_a_poor_file_of_schema_1_opens() {
    let d = TmpDir::new("shoes-up");
    let path = d.join("shoes.json");
    let mut poor = first();
    for (at, key) in [("", "choices"), ("/model", "suppressHttps"), ("/owned", "ntp")] {
        poor.pointer_mut(at).and_then(Value::as_object_mut).expect(at).remove(key);
    }
    std::fs::write(&path, poor.to_string()).expect("written");
    let data = open(path).expect("opens").get();
    assert_eq!((data.model.groups.len(), data.choices.len()), (2, 0));
}

// B41. Mutation: a file written before it is known to read: red.
#[tokio::test]
async fn b41_a_file_that_cannot_be_upgraded_stays() {
    let d = TmpDir::new("shoes-up");
    let path = d.join("shoes.json");
    for (at, value, says) in [
        ("/model/groups/0/members", json!(["t-bbbbbb", 7]), "groups"),
        ("/model/groups/0/members/0", json!("x"), "id туннеля"),
        ("/model/groups/1/members", json!("t-aaaaaa"), "invalid type"),
        ("/choices", json!([]), "invalid type"),
    ] {
        let mut bad = first();
        *bad.pointer_mut(at).expect(at) = value;
        std::fs::write(&path, bad.to_string()).expect("written");
        let refused = open(path.clone()).err().expect(at).to_string();
        assert!(refused.contains("schema 1"), "{refused}");
        assert!(says == "groups" || refused.contains(says), "{refused}");
        assert_eq!(std::fs::read_to_string(&path).expect("a file"), bad.to_string());
    }
}

// B15, B41: a file of schema 2 chose where the rest goes; whatever it chose, the
// choice is dropped, nothing else is, and shoes sends the rest direct.
// Mutations: the step not listed; the field kept: red.
#[tokio::test]
async fn b15_b41_the_choice_for_the_rest_is_dropped() {
    let d = TmpDir::new("shoes-up");
    let path = d.join("shoes.json");
    for rest in [
        json!("direct"),
        json!("block"),
        json!({"tunnel": "t-aaaaaa"}),
        json!({"iface": "PPPoE0"}),
        json!({"group": "gone"}),
        json!({"proxy": "gone"}),
    ] {
        let mut old = serde_json::to_value(Data { model: rich(), ..Data::default() }).expect("serializes");
        let mut want = old.clone();
        (old["schema"], old["model"]["fallback"]) = (json!(2), rest.clone());
        std::fs::write(&path, old.to_string()).expect("written");
        let data = Data::clone(&open(path.clone()).expect("opens").get());
        want["schema"] = json!(3);
        assert_eq!(serde_json::to_value(&data).expect("serializes"), want, "{rest}");
        let yaml = render(&build(&data.model, &[]).expect("builds")).expect("renders");
        assert!(yaml.ends_with("{any_destination: true}\n      client_chain: {protocol: {type: direct}}\n"), "{yaml}");
    }
}
