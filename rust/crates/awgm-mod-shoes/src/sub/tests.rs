use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use super::{Body, BodyError, Usage, parse_body, parse_usage};

const LIST: &str = "trojan://secret@a:1#A b\nvless://u@b:2#Б>?";

fn links(text: &str) -> Vec<String> {
    parse_body(text.as_bytes()).unwrap().links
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
    assert_eq!(got.links, ["ss://a@h:1#one two", "vmess://x", "HY2://p@h#t", "tuic://u:p@h"]);
    assert_eq!(got.skipped, 5);
}

#[test]
fn what_is_not_a_list_of_links() {
    let not = |text: &[u8]| assert_eq!(parse_body(text), Err(BodyError::NotLinks), "{text:?}");
    not(b"port: 7890\nproxies:\n  - {name: a, type: vless}\n");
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
    let body = parse_body(LIST.as_bytes()).unwrap();
    assert_eq!(format!("{body:?}"), "Body { links: 2, skipped: 0 }");
    let _: Body = body;
}

#[test]
fn usage_header() {
    let full = Usage { used: 3, total: Some(10), expire: Some(1800000000) };
    assert_eq!(parse_usage("upload=1; download=2; total=10; expire=1800000000"), Some(full));
    let bare = Usage { used: 5, total: None, expire: None };
    assert_eq!(parse_usage("Download=5;total=0;expire="), Some(bare));
    let huge = format!("upload={0}; download={0}; total=99999999999999999999", u64::MAX);
    assert_eq!(parse_usage(&huge), Some(Usage { used: u64::MAX, total: None, expire: None }));
    for junk in ["", "total=10", "upload=abc; download=-1", ";;=;upload", "ё=1"] {
        assert_eq!(parse_usage(junk), None, "{junk}");
    }
}
