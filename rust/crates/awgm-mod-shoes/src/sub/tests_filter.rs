use super::{Rule, Selection, State, countries, select};

fn country(code: &str) -> Rule {
    Rule::Country(code.into())
}

fn word(word: &str) -> Rule {
    Rule::Word(word.into())
}

fn server(name: &str) -> Rule {
    Rule::Server(name.into())
}

const NAMES: [&str; 6] = ["🇩🇪 Berlin", "NL-1", "[nl] fast", "ONLINE", "🇳🇱 Amsterdam Premium", "de2 premium"];

fn order(keep: &[Rule], drop: &[Rule]) -> Vec<usize> {
    select(&NAMES, keep, drop).order
}

#[test]
fn nothing_to_keep_keeps_everything() {
    assert_eq!(order(&[], &[]), [0, 1, 2, 3, 4, 5]);
}

#[test]
fn a_country_is_its_flag_or_its_code_as_a_word() {
    assert_eq!(order(&[country("NL")], &[]), [1, 2, 4], "ONLINE is not NL");
    assert_eq!(order(&[country("de")], &[]), [0, 5]);
}

#[test]
fn words_ignore_case_and_servers_are_whole_names() {
    assert_eq!(order(&[word("PREMIUM")], &[]), [4, 5]);
    assert_eq!(order(&[word("берлин"), word("")], &[]), [] as [usize; 0]);
    assert_eq!(select(&["Москва"], &[word("МОСК")], &[]).order, [0]);
    assert_eq!(order(&[server("NL-1"), server("Amsterdam")], &[]), [1]);
}

#[test]
fn drop_outweighs_keep() {
    let got = select(&NAMES, &[country("NL")], &[word("premium"), server("NL-1")]);
    use State::{Dropped, In, NotKept};
    assert_eq!(got, Selection { order: vec![2], states: vec![NotKept, Dropped, In, NotKept, Dropped, Dropped] });
}

#[test]
fn order_follows_the_keep_conditions() {
    assert_eq!(order(&[country("NL"), country("DE")], &[]), [1, 2, 4, 0, 5]);
    assert_eq!(order(&[word("premium"), country("NL")], &[]), [4, 5, 1, 2]);
}

#[test]
fn countries_for_the_buttons() {
    assert_eq!(countries("🇳🇱🇩🇪 via US"), ["DE", "NL"]);
    assert_eq!(countries("US-1 [DE] US"), ["DE", "US"]);
    assert_eq!(countries("best in the ONLINE XX nl"), [] as [&str; 0]);
    assert_eq!(countries("🇳 🇱 x"), [] as [&str; 0]);
    assert_eq!(countries("UK-1 GB"), countries("🇬🇧"));
}

#[test]
fn a_code_in_lower_case_needs_brackets_or_a_number() {
    for (name, code) in [("[nl] fast", "NL"), ("(de)", "DE"), ("nl-1", "NL"), ("de2", "DE"), ("01_us", "US"), ("Fi3", "FI")] {
        assert_eq!(countries(name), [code], "{name}");
    }
    for name in ["in Berlin", "up to 5", "no-logs", "(in Berlin)", "3-in-1", "[xx]", "nle-1", "to - 5", "нл-1"] {
        assert_eq!(countries(name), [] as [&str; 0], "{name}");
    }
}

#[test]
fn a_button_counts_what_its_condition_takes() {
    let names = [
        "🇩🇪 Berlin", "🇩🇪 US-1", "NL-1", "[nl] fast", "nl", "ONLINE", "🇳🇱🇩🇪", "de2 premium", "DE NL", "in Berlin",
        "IN", "3-in-1", "no logs", "US us US", "", "🇩",
    ];
    let mut found: Vec<String> = names.iter().flat_map(|name| countries(name)).collect();
    found.sort_unstable();
    found.dedup();
    assert_eq!(found, ["DE", "IN", "NL", "US"]);
    for code in found.iter().map(String::as_str).chain(["NO", "TO"]) {
        let button = names.iter().filter(|name| countries(name).iter().any(|c| c == code)).count();
        for rule in [country(code), country(&code.to_lowercase())] {
            assert_eq!(select(&names, &[rule], &[]).order.len(), button, "{code}");
        }
    }
    assert_eq!(select(&names, &[country("US")], &[]).order, [13], "a flag outweighs a code");
}
