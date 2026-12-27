//! Remote rule sets (B35).

use super::*;

// B35: shoes is told to download the list, over the chosen route; a cache
// directory appears only when the user set one.
#[test]
fn b35_remote_rule_sets_are_downloaded_by_shoes() {
    let url = "https://lists.example/a.srs?k=1";
    let mut config = with_remote(remote(url, None, Target::Direct));
    let yaml = render(&config).expect("renders");
    assert!(
        yaml.contains(
            "    - conditions: {name: \"ads\", url: \"https://lists.example/a.srs?k=1\", format: srs, \
             download: {client_chain: {protocol: {type: direct}}, bootstrap_url: system}}\n      \
             action: block\n      no_resolve: true\n"
        ),
        "{yaml}"
    );
    assert!(!yaml.contains("global_settings"), "{yaml}");

    config = with_remote(remote(url, Some("1d"), Target::Tunnel("t1".to_owned())));
    config.rule_cache_dir = Some(PathBuf::from("/opt/var/rules"));
    let yaml = render(&config).expect("renders");
    assert!(
        yaml.starts_with("- global_settings:\n    rule_cache_dir: \"/opt/var/rules\"\n\n"),
        "{yaml}"
    );
    assert!(
        yaml.contains(
            "format: srs, update_interval: \"1d\", download: {client_chain: \
             {bind_interface: \"nwg0\", protocol: {type: direct}}, bootstrap_url: system}}"
        ),
        "{yaml}"
    );
}

// B35: a URL or a route shoes cannot use refuses the configuration, and
// the refusal does not repeat the URL.
#[test]
fn b35_refused_remote_rule_sets() {
    for url in [
        "",
        "https://",
        "ftp://lists.example/a.srs",
        "https://lists.example/a b?token",
    ] {
        let refused = error(&with_remote(remote(url, None, Target::Direct)));
        assert_eq!(refused, ConfigError::InvalidRuleSetUrl { rule: 0 });
        assert!(!refused.to_string().contains("token"));
    }
    let url = "https://lists.example/a.srs";
    assert_eq!(
        error(&with_remote(remote(url, None, Target::Block))),
        ConfigError::UnsupportedDownloadRoute { rule: 0 }
    );
    assert_eq!(
        error(&with_remote(remote(
            url,
            None,
            Target::Tunnel("gone".to_owned())
        ))),
        ConfigError::UnknownTunnel {
            tag: "gone".to_owned()
        }
    );
    let mut config = minimal();
    config.rule_cache_dir = Some(PathBuf::from("rules"));
    assert_eq!(
        error(&config),
        ConfigError::InvalidPath {
            path: PathBuf::from("rules")
        }
    );
}
