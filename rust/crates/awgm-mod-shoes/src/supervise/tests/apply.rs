//! Start, reload and restart; stops and the Fake DNS state (B7, B10–B12, B36).

use super::*;

// B10: the first apply starts shoes with the rendered file, the same
// configuration changes nothing, another rule list reloads in place, and
// another secret replaces the process.
#[test]
fn b10_apply_starts_reloads_and_restarts() {
    let mut fixture = Fixture::new("", DAEMON);
    let mut config = fixture.config();
    let apply = |fixture: &mut Fixture, config: &EngineConfig| {
        fixture.supervisor.apply(config.clone()).expect("applies")
    };

    assert_eq!(apply(&mut fixture, &config), Applied::Started);
    fixture.expect_line("ready");
    assert_eq!(fixture.live_file(), render(&config).ok());
    let first = fixture.supervisor.id();

    assert_eq!(apply(&mut fixture, &config), Applied::Unchanged);

    config.rules.pop();
    assert_eq!(apply(&mut fixture, &config), Applied::Reloaded);
    fixture.expect_line("reloaded");
    assert_eq!(fixture.supervisor.id(), first);
    assert_eq!(fixture.live_file(), render(&config).ok());

    config.controller.secret = Secret::new("another");
    assert_eq!(apply(&mut fixture, &config), Applied::Started);
    assert_ne!(fixture.supervisor.id(), first);
    assert_eq!(fixture.live_file(), render(&config).ok());
    // The first process was stopped on purpose: no restart follows.
    assert_eq!(fixture.exited(), Exited::Expected);
}

// B7, B19: a configuration that does not render or that shoes refuses
// leaves the running process and its file as they were.
#[test]
fn b7_b19_a_refused_configuration_changes_nothing() {
    // The stand-in refuses the secret of the second configuration.
    let mut fixture = Fixture::new("grep -q refused \"$2\" && exit 1", DAEMON);
    let config = fixture.config();
    fixture.supervisor.apply(config.clone()).expect("applies");
    fixture.expect_line("ready");
    let (pid, file) = (fixture.supervisor.id(), fixture.live_file());

    let mut invalid = config.clone();
    invalid.dns.servers.clear();
    assert!(matches!(
        fixture.supervisor.apply(invalid),
        Err(ApplyError::Config(ConfigError::NoDnsServers))
    ));
    let mut refused = config.clone();
    refused.controller.secret = Secret::new("refused");
    assert!(matches!(
        fixture.supervisor.apply(refused),
        Err(ApplyError::Check(CheckError::Rejected { .. }))
    ));

    assert_eq!(fixture.supervisor.id(), pid);
    assert_eq!(fixture.live_file(), file);
    assert_eq!(
        fixture.supervisor.apply(config).expect("still running"),
        Applied::Unchanged
    );
}

// B12: the first crash is answered with one immediate restart, the second
// without an answer in between leaves shoes stopped; applying the same
// configuration starts it again and allows one more restart.
#[test]
fn b12_one_restart_until_the_next_start() {
    let mut fixture = Fixture::new("", DAEMON);
    let config = fixture.config();
    for _ in 0..2 {
        assert_eq!(
            fixture.supervisor.apply(config.clone()).expect("applies"),
            Applied::Started
        );
        let first = fixture.supervisor.id();
        fixture.kill();
        let Exited::Restarted(status) = fixture.exited() else {
            panic!("the first crash is restarted");
        };
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert_ne!(fixture.supervisor.id(), first);

        fixture.kill();
        assert!(matches!(fixture.exited(), Exited::Failed(_)));
        assert_eq!(fixture.supervisor.id(), None);
    }
}

// B12: the first answer of the new run's controller, asked for when shoes
// says it serves, renews the restart; silence does not, and neither does a
// reload.
#[test]
fn b12_a_controller_answer_renews_the_restart() {
    let mut fixture = Fixture::new("", SERVING);
    let mut config = fixture.config();
    fixture.supervisor.apply(config.clone()).expect("applies");
    fixture.settled();
    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::Restarted(_)));

    assert_eq!(fixture.on_settled(&status("", 0, "null")), None);
    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::Restarted(_)));

    let run = fixture.settled();
    fs::remove_file(&config.controller.socket).expect("removes the socket");
    fixture
        .supervisor
        .on_settled(run)
        .expect_err("nobody listens");
    config.rules.pop();
    assert_eq!(
        fixture.supervisor.apply(config).expect("applies"),
        Applied::Reloaded
    );
    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::Failed(_)));
    assert_eq!(fixture.supervisor.on_settled(run).expect("stopped"), None);
}

// B36: the Fake DNS state survives a restart of shoes and of the module,
// and is deleted before a start with other pools or without a live file to
// tell which pools it was made for.
#[test]
fn b36_fake_dns_state_is_kept_for_the_same_pools_only() {
    let mut fixture = Fixture::new("", DAEMON);
    let mut config = fixture.config();
    let state = fixture.supervisor.spec.config().fake_dns_state();
    let apply = |fixture: &mut Fixture, config: &EngineConfig| {
        fixture.supervisor.apply(config.clone()).expect("applies")
    };
    let write = || fs::write(&state, "addresses").expect("a state file");

    write();
    apply(&mut fixture, &config);
    assert!(!state.exists(), "nothing tells the pools of the old state");

    // A crash, a secret that replaces the process and a module restart.
    write();
    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::Restarted(_)));
    config.controller.secret = Secret::new("another");
    assert_eq!(apply(&mut fixture, &config), Applied::Started);
    fixture.supervisor.stop().expect("stops");
    assert_eq!(apply(&mut fixture, &config), Applied::Started);
    assert!(state.exists());

    let pool = |config: &mut EngineConfig, range: &str| {
        config.dns.fake_ip.as_mut().expect("set").ipv4_range = range.to_owned();
    };
    pool(&mut config, "198.51.100.0/24");
    assert_eq!(apply(&mut fixture, &config), Applied::Started);
    assert!(!state.exists(), "another pool");

    write();
    config.tun.device = "opkgtun1".to_owned();
    apply(&mut fixture, &config);
    assert!(!state.exists(), "another device");

    write();
    config.dns.fake_ip = None;
    apply(&mut fixture, &config);
    assert!(!state.exists(), "Fake DNS turned off");
}

// B11: a stop is not a crash, and stopping twice is harmless.
#[test]
fn b11_stop_is_not_restarted() {
    let mut fixture = Fixture::new("", DAEMON);
    let config = fixture.config();
    fixture.supervisor.apply(config).expect("applies");
    fixture.expect_line("ready");
    let status = fixture.supervisor.stop().expect("stops");
    assert_eq!(status.and_then(|status| status.code()), Some(0));
    assert_eq!(fixture.exited(), Exited::Expected);
    assert_eq!(fixture.supervisor.id(), None);
    assert_eq!(fixture.supervisor.stop().expect("nothing to stop"), None);
}
