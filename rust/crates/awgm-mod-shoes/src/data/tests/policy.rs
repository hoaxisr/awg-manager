//! Where goes what no rule matches (B15, B99).

use super::*;

const LAST: &str = "    - conditions: {any_destination: true}\n";

fn file(policy: Option<Value>) -> String {
    let mut file = serde_json::to_value(rich()).expect("serializes");
    let model = file.as_object_mut().expect("an object");
    model.remove("policy");
    model.extend(policy.map(|policy| ("policy".to_owned(), policy)));
    let model = serde_json::from_value(file).expect("reads");
    let proxies = [read(proxy())];
    render(&build_with(&model, &proxies, &[]).expect("builds")).expect("renders")
}

// B15, B41. Mutations: a model without `policy` refused; the rest used while it is
// off, or its tunnel given to shoes: red.
#[test]
fn b99_the_file_is_the_old_one_until_the_switch_is_on() {
    let old = file(None);
    assert!(old.ends_with(&format!("{LAST}      client_chain: {{protocol: {{type: direct}}}}\n")), "{old}");
    for rest in [json!({"group": "auto"}), json!({"tunnel": "t-eeeeee"}), json!("block")] {
        assert_eq!(file(Some(json!({"enabled": false, "rest": rest}))), old);
    }
    assert_eq!(file(Some(json!({"enabled": true, "rest": "direct"}))), old);
}

// B15, B16. Mutation: only the last rule may change, but for a tunnel nothing else
// names: red when another line does.
#[test]
fn b99_the_last_rule_leads_to_the_rest() {
    let old = file(None);
    let before = &old[..old.rfind(LAST).expect("the last rule")];
    for (rest, line) in [
        (json!("block"), "action: block"),
        (json!({"group": "auto"}), "client_chain: \"auto\""),
        (json!({"proxy": "p1"}), "client_chain: \"px.p1\""),
        (json!({"tunnel": "t-aaaaaa"}), "client_chain: \"via.t-aaaaaa\""),
    ] {
        assert_eq!(file(Some(json!({"enabled": true, "rest": rest}))), format!("{before}{LAST}      {line}\n"));
    }
    let new = file(Some(json!({"enabled": true, "rest": {"tunnel": "t-eeeeee"}})));
    assert!(new.contains("- client_group: \"via.t-eeeeee\"\n"), "{new}");
}

// B99. A group that no rule names stays in the file for the rest. Mutation: the
// group or its tunnel left out: red.
#[test]
fn b99_a_group_only_the_rest_names_is_there() {
    let groups = json!([{"tag": "auto", "kind": "fallback", "members": [{"tunnel": "t-aaaaaa"}]}]);
    let alone = model(json!({"groups": groups, "policy": {"enabled": true, "rest": {"group": "auto"}}}));
    let yaml = render(&build(&alone, &[]).expect("builds")).expect("renders");
    for line in ["- client_group: \"auto\"\n", "- client_group: \"via.t-aaaaaa\"\n"] {
        assert!(yaml.contains(line), "{yaml}");
    }
    assert!(yaml.ends_with("client_chain: \"auto\"\n"), "{yaml}");
}
