//! What became of a reload, and going back to the accepted file (B37).

use super::*;

// B37: the outcome of a reload is read from the status after the line that
// ends an attempt, and compared by the hash of the file.
#[test]
fn b37_the_status_tells_what_became_of_a_reload() {
    let mut fixture = Fixture::new("", SERVING);
    let mut config = fixture.config();
    fixture.supervisor.apply(config.clone()).expect("applies");
    let first = sha256(&fixture.live_file().expect("a file"));
    assert_eq!(fixture.on_settled(&status(&first, 0, "null")), None);

    config.rules.pop();
    reload(&mut fixture, &config, status(&first, 0, "null"));
    let second = sha256(&fixture.live_file().expect("a file"));
    // An attempt that read an older file: the next line is waited for.
    let older = refused(&format!(r#"["{first}"]"#));
    assert_eq!(fixture.on_settled(&status(&first, 1, &older)), None);
    let run = fixture.supervisor.last_run;
    let applied = format!(r#"{{"applied":true,"configSha256":["{second}"],"error":null}}"#);
    let server = serve_status(&config, [status(&second, 2, &applied)]);
    assert_eq!(
        fixture.supervisor.on_settled(run).expect("an answer"),
        Some(Reload::Applied)
    );
    server.join().expect("served");

    config.rules.pop();
    reload(&mut fixture, &config, status(&second, 2, "null"));
    let third = refused(&format!(
        r#"["{}"]"#,
        sha256(&fixture.live_file().expect("a file"))
    ));
    let refusal = Some(Reload::Refused(ReloadError {
        stage: "prepare".to_owned(),
        kind: "invalid_input".to_owned(),
    }));
    assert_eq!(fixture.on_settled(&status(&second, 3, &third)), refusal);

    // The same configuration is sent again, and the refusal it got before
    // is not taken for the answer to it.
    reload(&mut fixture, &config, status(&second, 3, &third));
    assert_eq!(fixture.on_settled(&status(&second, 3, &third)), None);
    let server = serve_status(&config, [status(&second, 4, &third)]);
    let run = fixture.supervisor.last_run;
    assert_eq!(
        fixture.supervisor.on_settled(run).expect("an answer"),
        refusal
    );
    server.join().expect("served");

    // shoes could not read the file at all.
    reload(&mut fixture, &config, status(&second, 4, &third));
    assert_eq!(
        fixture.on_settled(&status(&second, 5, &refused("null"))),
        refusal
    );
    // A line of another run says nothing about this one.
    assert_eq!(
        fixture.supervisor.on_settled(run + 1).expect("ignored"),
        None
    );
}

// B37: a refused file does not stay live. A crash restarts shoes from the
// accepted one, and the refused configuration is still sent when asked for.
#[test]
fn b37_a_refused_file_is_replaced_by_the_accepted_one() {
    let (mut fixture, accepted, first) = serving();
    let (wanted, _, refusal) = changed(&accepted);
    reload(&mut fixture, &wanted, status(&first, 0, "null"));
    assert!(matches!(
        fixture.on_settled(&status(&first, 1, &refusal)),
        Some(Reload::Refused(_))
    ));
    assert_eq!(fixture.live_file(), render(&accepted).ok());
    assert_eq!(
        fixture.supervisor.apply(accepted.clone()).expect("applies"),
        Applied::Unchanged
    );

    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::Restarted(_)));
    assert_eq!(fixture.live_file(), render(&accepted).ok());
    fixture.settled();

    reload(&mut fixture, &wanted, status(&first, 0, "null"));
    assert_eq!(fixture.live_file(), render(&wanted).ok());
}

// B37: after two refusals the accepted configuration is back, not the first
// refused one; while the newer of two waits, the older one restores nothing.
#[test]
fn b37_two_refusals_in_a_row_go_back_to_the_accepted_one() {
    let (mut fixture, accepted, first) = serving();
    let (second, _, refused_second) = changed(&accepted);
    let (third, _, refused_third) = changed(&second);

    reload_twice(&mut fixture, &second, &third, &first);
    assert_eq!(
        fixture.on_settled(&status(&first, 1, &refused_second)),
        None
    );
    assert_eq!(fixture.live_file(), render(&third).ok());
    assert!(matches!(
        fixture.on_settled(&status(&first, 2, &refused_third)),
        Some(Reload::Refused(_))
    ));
    assert_eq!(fixture.live_file(), render(&accepted).ok());

    // One after the other, each answered before the next.
    for (config, refusal) in [(&second, &refused_second), (&third, &refused_third)] {
        reload(&mut fixture, config, status(&first, 2, "null"));
        assert!(matches!(
            fixture.on_settled(&status(&first, 3, refusal)),
            Some(Reload::Refused(_))
        ));
        assert_eq!(fixture.live_file(), render(&accepted).ok());
    }
}

// B37: an older file that shoes took while a newer one waited is the one to
// go back to.
#[test]
fn b37_an_older_file_taken_meanwhile_is_the_one_restored() {
    let (mut fixture, accepted, first) = serving();
    let (second, second_hash, _) = changed(&accepted);
    let (third, _, refused_third) = changed(&second);

    reload_twice(&mut fixture, &second, &third, &first);
    take_the_older(&mut fixture, &second_hash);
    assert!(matches!(
        fixture.on_settled(&status(&second_hash, 2, &refused_third)),
        Some(Reload::Refused(_))
    ));
    assert_eq!(fixture.live_file(), render(&second).ok());
}

// B37: shoes took the newer of two waiting files, and that one is the one to
// go back to. Mutation: `next` for `next_back` in `on_settled` restores the older.
#[test]
fn b37_the_newest_file_taken_is_the_one_restored() {
    let (mut fixture, accepted, first) = serving();
    let (second, _, _) = changed(&accepted);
    let (third, third_hash, _) = changed(&second);

    reload_twice(&mut fixture, &second, &third, &first);
    let applied = format!(r#"{{"applied":true,"configSha256":["{third_hash}"],"error":null}}"#);
    assert_eq!(
        fixture.on_settled(&status(&third_hash, 1, &applied)),
        Some(Reload::Applied)
    );

    reload(&mut fixture, &accepted, status(&third_hash, 1, &applied));
    assert!(matches!(
        fixture.on_settled(&status(&third_hash, 2, &refused(&format!(r#"["{first}"]"#)))),
        Some(Reload::Refused(_))
    ));
    assert_eq!(fixture.live_file(), render(&third).ok());
}

// B37: a file that cannot be written back is an error that keeps the
// refusal, and the next apply writes the file whatever it asks for.
#[test]
fn b37_a_failed_restore_is_reported_with_the_refusal() {
    let (mut fixture, accepted, first) = serving();
    let (wanted, _, refusal) = changed(&accepted);
    let (run, blocker, server) = refusal_without_a_way_back(&mut fixture, &accepted, &wanted, &first, &refusal);
    let error = fixture
        .supervisor
        .on_settled(run)
        .expect_err("nowhere to write");
    server.join().expect("served");
    assert!(
        matches!(&error, SettleError::Restore { refused, .. } if refused.stage == "prepare"),
        "{error:?}"
    );
    assert_eq!(fixture.live_file(), render(&wanted).ok());

    fs::remove_dir(&blocker).expect("removed");
    reload(&mut fixture, &accepted, status(&first, 1, &refusal));
    assert_eq!(fixture.live_file(), render(&accepted).ok());
}
