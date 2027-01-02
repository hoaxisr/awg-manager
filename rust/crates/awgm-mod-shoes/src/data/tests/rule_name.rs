//! The names of the rules, those of the page (`view.ts`, `ruleWords.ts`).

use super::*;

// B27. Mutations: the rule's own name not first; sites before lists; the names before the suffixes; a fourth one; the
// tag of a list with a title; QUIC told beside sites; the rest not named: red.
#[test]
fn b27_a_rule_has_the_name_of_the_page() {
    let model = model(json!({
        "rules": [
            {"title": "Кино в гостиной", "ruleSets": ["ads"], "domains": ["d.example"], "target": "block"},
            {"ruleSets": ["ads", "video"], "domains": ["d.example"], "target": "block"},
            {"domains": ["d.example"], "domainSuffixes": ["a.example", "b.example", "c.example"], "ipCidrs": ["203.0.113.0/24"], "target": "block"},
            {"domains": ["d.example"], "quic": true, "target": "block"},
            {"ipCidrs": ["203.0.113.0/24", "192.0.2.1/32"], "target": "block"},
            {"quic": true, "target": "block"},
            {"autolist": true, "domains": ["d.example"], "target": "block"},
            {"sources": ["192.168.1.5"], "target": "block"}
        ],
        "ruleSets": [{"tag": "ads", "title": "Реклама", "url": "https://example.com/a.srs", "format": "srs", "updateInterval": null, "via": null},
                     {"tag": "video", "url": "https://example.com/v.srs", "format": "srs", "updateInterval": null, "via": null}]
    }));
    assert_eq!(
        serde_json::to_value(model.rule_names()).expect("serializes"),
        json!([
            "Кино в гостиной",
            "Реклама, video",
            "a.example, b.example, c.example",
            "d.example",
            "203.0.113.0/24, 192.0.2.1/32",
            {"ru": "Весь QUIC", "en": "All QUIC"},
            {"ru": "Автосписок", "en": "Autolist"},
            {"ru": "Без сайтов и адресов", "en": "No sites or addresses"},
            {"ru": "Всё остальное", "en": "Everything else"},
        ])
    );
}
