//! The `hosts` map made of rewrites (B17).

use super::*;

// B17: `*.x` answers for `x` too in sing-box, so both keys are written.
#[test]
fn b17_subtree_pattern_covers_the_bare_name() {
    assert_eq!(
        hosts_of(vec![rewrite("*.Example.com.", &["192.0.2.1"])]),
        [
            host("example.com", &["192.0.2.1"]),
            host("*.example.com", &["192.0.2.1"])
        ]
    );
}

// B17: the first matching rewrite wins. shoes prefers an exact name and
// then the longest wildcard, so an entry hidden by an earlier one is left
// out, and an earlier exact name keeps its own answer.
#[test]
fn b17_first_match_order_is_kept() {
    assert_eq!(
        hosts_of(vec![
            rewrite("a.example.com", &["192.0.2.1"]),
            rewrite("*.example.com", &["192.0.2.2"]),
            // Hidden by `*.example.com`: exact, the suffix itself, a subtree.
            rewrite("b.example.com", &["192.0.2.3"]),
            rewrite("example.com", &["192.0.2.4"]),
            rewrite("*.c.example.com", &["192.0.2.5"]),
            // Hidden by the first entry.
            rewrite("a.example.com", &["192.0.2.6"]),
            // Not hidden: another tree whose name only ends the same way.
            rewrite("notexample.com", &["192.0.2.7"]),
            // An exact name first, then its subtree: the name keeps its answer.
            rewrite("d.example.net", &["192.0.2.8"]),
            rewrite("*.d.example.net", &["192.0.2.9"]),
        ]),
        [
            host("a.example.com", &["192.0.2.1"]),
            host("example.com", &["192.0.2.2"]),
            host("*.example.com", &["192.0.2.2"]),
            host("notexample.com", &["192.0.2.7"]),
            host("d.example.net", &["192.0.2.8"]),
            host("*.d.example.net", &["192.0.2.9"]),
        ]
    );
}

// B17: a narrower subtree before a wider one stays: shoes picks the longer
// wildcard, which is the earlier entry.
#[test]
fn b17_narrow_subtree_before_wide_one() {
    assert_eq!(
        hosts_of(vec![
            rewrite("*.a.example.com", &["192.0.2.1"]),
            rewrite("*.example.com", &["192.0.2.2"]),
        ]),
        [
            host("a.example.com", &["192.0.2.1"]),
            host("*.a.example.com", &["192.0.2.1"]),
            host("example.com", &["192.0.2.2"]),
            host("*.example.com", &["192.0.2.2"]),
        ]
    );
}

// B17: `*` inside a label is passed on as is and takes part in the order.
#[test]
fn b17_star_inside_a_label() {
    assert_eq!(
        hosts_of(vec![
            rewrite("Node*.example.com.", &["192.0.2.1"]),
            // Hidden: matched by the first entry.
            rewrite("node7.example.com", &["192.0.2.2"]),
            rewrite("node1*.example.com", &["192.0.2.3"]),
            // Not hidden: `*` does not span labels.
            rewrite("a.node7.example.com", &["192.0.2.4"]),
            // The bare name belongs to the first entry, the rest does not.
            rewrite("*.node8.example.com", &["192.0.2.5"]),
            rewrite("*.example.com", &["192.0.2.6"]),
            // Hidden by the subtree before it.
            rewrite("*x.example.com", &["192.0.2.7"]),
        ]),
        [
            host("node*.example.com", &["192.0.2.1"]),
            host("a.node7.example.com", &["192.0.2.4"]),
            host("*.node8.example.com", &["192.0.2.5"]),
            host("example.com", &["192.0.2.6"]),
            host("*.example.com", &["192.0.2.6"]),
        ]
    );
}

// B17: when shoes would answer from the later of two overlapping wildcards,
// the rewrites are refused; the other order and disjoint ones are fine.
#[test]
fn b17_order_shoes_cannot_keep_is_refused() {
    let translate = |first: &str, second: &str| {
        hosts(&[
            rewrite(first, &["192.0.2.1"]),
            rewrite(second, &["192.0.2.2"]),
        ])
    };
    for (first, second) in [
        ("a*.example.com", "*bcd.example.com"),
        ("x.*.example.com", "*.long.example.com"),
        // Equal length: shoes takes the one that sorts first.
        ("b*.example.com", "*c.example.com"),
    ] {
        assert_eq!(
            translate(first, second).map_err(|refused| refused.error),
            Err(ConfigError::RewriteOrder {
                earlier: first.to_owned(),
                later: second.to_owned(),
            })
        );
        assert!(translate(second, first).is_ok(), "{second} {first}");
    }
    for (first, second) in [
        ("a*.example.com", "bcd*.example.com"),
        ("a*.example.com", "*.bcd.example.com"),
        ("a*.example.com", "*bcd.example.net"),
    ] {
        assert!(translate(first, second).is_ok(), "{first} {second}");
    }
}

// B17: an IPv4-mapped address answers A queries, as in the Go module.
#[test]
fn b17_mapped_address_becomes_ipv4() {
    assert_eq!(
        hosts_of(vec![rewrite("x.example", &["::ffff:192.0.2.1"])]),
        [host("x.example", &["192.0.2.1"])]
    );
}

// B17: rewrites shoes cannot express are refused, not altered.
#[test]
fn b17_refused_rewrites() {
    let with = |rewrite: Rewrite| {
        let mut config = minimal();
        config.dns.rewrites = vec![rewrite];
        error(&config)
    };
    for pattern in [
        "", "*", "*.", "node*", "a*.b*.c", "*.b*.c", ".nas.lan", "a b.c",
    ] {
        assert_eq!(
            with(rewrite(pattern, &["192.0.2.1"])),
            ConfigError::InvalidRewritePattern {
                pattern: pattern.to_owned()
            }
        );
    }
    assert_eq!(
        with(rewrite("example.com", &[])),
        ConfigError::RewriteWithoutAddresses {
            pattern: "example.com".to_owned()
        }
    );
}

// B17: an unspecified address is the answer as written.
#[test]
fn b17_unspecified_address_is_an_answer() {
    assert_eq!(
        hosts_of(vec![rewrite("ads.example", &["0.0.0.0", "::"])]),
        [host("ads.example", &["0.0.0.0", "::"])]
    );
}
