//! The data file of schema 1, which routers have.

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
    want["schema"] = json!(2);
    want["model"]["groups"][0]["members"] = json!([{"tunnel": "t-bbbbbb"}, {"tunnel": "t-aaaaaa"}]);
    want["model"]["groups"][1]["members"] = json!([{"tunnel": "t-aaaaaa"}]);
    want["choices"] = json!({"auto": {"tunnel": "t-aaaaaa"}, "gone": {"tunnel": "t-dddddd"}});
    want["proxies"] = json!([]);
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
