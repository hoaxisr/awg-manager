//! Groups of tunnels (B34).

use super::*;

// B34: the three kinds of 2.x with its check address, interval and
// tolerance, never lazy; rules reach them.
#[test]
fn b34_groups_are_written_as_2x_has_them() {
    let members = ["t-work", "t-7f3k2q"];
    let mut config = with_groups(vec![
        group("pick", GroupKind::Selector, &members),
        group("fast", GroupKind::UrlTest, &members),
        group("spare", GroupKind::Fallback, &members),
    ]);
    config.rules[3].target = Target::Group("fast".to_owned());
    config.rules[1].target = Target::Group("spare".to_owned());
    let yaml = render(&config).expect("renders");
    let chains =
        "  client_chains:\n    - chain: \"via.t-work\"\n    - chain: \"via.t-7f3k2q\"\n\n";
    let check = "  url: \"https://www.gstatic.com/generate_204\"\n  interval: 60\n";
    assert!(
        yaml.contains(&format!(
            "- client_group: \"pick\"\n  type: selector\n{chains}\
             - client_group: \"fast\"\n  type: url-test\n{check}  tolerance: 50\n  lazy: false\n{chains}\
             - client_group: \"spare\"\n  type: fallback\n{check}  lazy: false\n  close_on_failure: true\n{chains}"
        )),
        "{yaml}"
    );
    assert!(
        yaml.contains(
            "{domain_suffix: [\"example.com\", \"example.org\"]}\n      client_chain: \"fast\"\n"
        ),
        "{yaml}"
    );
    assert!(
        yaml.contains("{domain: [\"direct.example\"]}\n      client_chain: \"spare\"\n"),
        "{yaml}"
    );
}

// B34: the choice in a selector goes to a file in the run directory, so it
// survives a restart of shoes and not a reboot of the router.
#[test]
fn b34_selector_choices_are_kept_in_the_run_directory() {
    let run = Path::new("/run/x");
    let mut config = minimal();
    config.controller.selection_file = crate::process::ConfigFile::in_dir(run).selections();
    let yaml = render(&config).expect("renders");
    assert!(
        yaml.contains("\n- cache_file_path: \"/run/x/selections.json\"\n"),
        "{yaml}"
    );
    config.controller.selection_file = PathBuf::from("selections.json");
    assert_eq!(
        error(&config),
        ConfigError::InvalidPath {
            path: PathBuf::from("selections.json")
        }
    );
}

// B34: a group shoes could not run as meant refuses the configuration.
#[test]
fn b34_refused_groups() {
    let refused = |groups| error(&with_groups(groups));
    let one = |tag: &str, kind, members: &[&str]| refused(vec![group(tag, kind, members)]);
    let selector = GroupKind::Selector;
    assert_eq!(
        one("g", selector, &[]),
        ConfigError::EmptyGroup {
            tag: "g".to_owned()
        }
    );
    assert_eq!(
        one("g", selector, &["gone"]),
        ConfigError::UnknownTunnel {
            tag: "gone".to_owned()
        }
    );
    assert_eq!(
        one("g", selector, &["t-work", "t-work"]),
        ConfigError::DuplicateGroupMember {
            group: "g".to_owned(),
            tag: "t-work".to_owned()
        }
    );
    assert_eq!(
        one("has.dot", selector, &["t-work"]),
        ConfigError::InvalidTunnelTag {
            tag: "has.dot".to_owned()
        }
    );
    let taken = |tag: &str| ConfigError::DuplicateTunnelTag {
        tag: tag.to_owned(),
    };
    assert_eq!(one("t-work", selector, &["t-work"]), taken("t-work"));
    let twice = group("g", selector, &["t-work"]);
    assert_eq!(refused(vec![twice.clone(), twice]), taken("g"));

    let mut config = minimal();
    config.rules = vec![Rule {
        quic: true,
        target: Target::Group("gone".to_owned()),
        ..Rule::default()
    }];
    assert_eq!(
        error(&config),
        ConfigError::UnknownGroup {
            tag: "gone".to_owned()
        }
    );
    let url = "https://lists.example/a.srs";
    let through_a_group = remote(url, None, Target::Group("g".to_owned()));
    assert_eq!(
        error(&with_remote(through_a_group)),
        ConfigError::UnsupportedDownloadRoute { rule: 0 }
    );
}
