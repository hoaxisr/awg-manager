use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use super::{BodyError, Item, Usage, parse_body, parse_usage};

const LIST: &str = "trojan://secret@a:1#A b\nvless://u@b:2#Б>?";

fn links(text: &str) -> Vec<String> {
    let entries = parse_body(text.as_bytes()).unwrap().entries;
    entries.into_iter().map(|e| match e.item {
        Item::Link(link) => link,
        Item::Clash(entry) => panic!("{entry}"),
    }).collect()
}

fn names(text: &str) -> Vec<String> {
    parse_body(text.as_bytes()).unwrap().entries.into_iter().map(|e| e.name).collect()
}

#[test]
fn plain_and_base64_lists() {
    let want = ["trojan://secret@a:1#A b", "vless://u@b:2#Б>?"];
    assert_eq!(links(LIST), want);
    assert_eq!(links(&format!("\u{feff}{LIST}\r\n")), want);
    let once = STANDARD.encode(LIST);
    assert_eq!(links(&once), want);
    assert_eq!(links(&STANDARD.encode(&once)), want);
    let loose = URL_SAFE_NO_PAD.encode(LIST);
    assert_eq!(links(&loose), want);
    assert_eq!(links(&format!("{}\n{}\n", &loose[..20], &loose[20..])), want);
}

#[test]
fn lines_with_several_links_comments_and_prose() {
    let text = "# head\n\nЛучшие серверы\nss://a@h:1#one two vmess://x, HY2://p@h#t\nsocks://h:1\nsee:http://x\n\
                https://t.me/chan\nxss://no\n  tuic://u:p@h  \n";
    let got = parse_body(text.as_bytes()).unwrap();
    assert_eq!(links(text), ["ss://a@h:1#one two", "vmess://x", "HY2://p@h#t", "tuic://u:p@h"]);
    assert_eq!(got.skipped, 5);
    assert_eq!(got.skipped_lines, [3, 5, 6, 7, 8]);
    let crlf = parse_body(b"\r\nprose\r\ntuic://u:p@h\r\nmore").unwrap();
    assert_eq!(crlf.skipped_lines, [2, 4]);
}

#[test]
fn a_long_line_is_read_once() {
    let words = "a ".repeat(100_000);
    let started = std::time::Instant::now();
    assert_eq!(parse_body(words.as_bytes()), Err(BodyError::Empty));
    let body = parse_body(format!("{words}ss://a@h:1#n").as_bytes()).unwrap();
    assert_eq!(body.entries[0].name, "n");
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

#[test]
fn what_is_not_a_list_of_links() {
    let not = |text: &[u8]| assert_eq!(parse_body(text), Err(BodyError::NotLinks), "{text:?}");
    not(b"<!DOCTYPE html><a href=\"vless://u@h:1\">x</a>");
    not(b"{\"outbounds\":[]}");
    not(&[0xff, 0xfe, 0x00]);
    not(STANDARD.encode("<html></html>").as_bytes());
    for empty in ["", "  \n# c\n", "hello there", "http://a.example/sub\n"] {
        assert_eq!(parse_body(empty.as_bytes()), Err(BodyError::Empty), "{empty}");
    }
}

#[test]
fn a_body_prints_no_link() {
    let body = parse_body(b"trojan://secret@a:1#A").unwrap();
    assert!(!format!("{body:?}").contains("secret"));
}

#[test]
fn names_are_unique_and_a_refused_node_keeps_its_own() {
    let text = "trojan://p@h:1#A\ntrojan://q@h:2#A\ntrojan://r@h:3#A-01\ntrojan://s@h:4#A\n\
                vless://bad@h:1#%D0%9D\ntrojan://p@h:9\nvless://bad@h:1";
    assert_eq!(names(text), ["A", "A-01", "A-01-01", "A-02", "Н", "h:9", "vless"]);
    let json = STANDARD.encode(r#"{"ps":"old","aid":2,"add":"h","port":1}"#);
    assert_eq!(names(&format!("vmess://{json}")), ["old"]);
}

#[test]
fn usage_header() {
    let full = Usage { used: 3, total: Some(10), expire: Some(1800000000) };
    assert_eq!(parse_usage("upload=1; download=2; total=10; expire=1800000000"), Some(full));
    let bare = Usage { used: 5, total: None, expire: None };
    assert_eq!(parse_usage("Download=5;total=0;expire="), Some(bare));
    let huge = format!("upload={0}; download={0}; total=99999999999999999999", u64::MAX);
    assert_eq!(parse_usage(&huge), Some(Usage { used: u64::MAX, total: None, expire: None }));
    let fractions = Usage { used: 1_500_000_001, total: Some(2), expire: None };
    assert_eq!(parse_usage("UPLOAD=1.5e9; Download=1; total=2.9; expire=-5"), Some(fractions));
    for junk in ["", "total=10", "upload=abc; download=-1", "upload=nan; download=inf", ";;=;upload", "ё=1"] {
        assert_eq!(parse_usage(junk), None, "{junk}");
    }
}
