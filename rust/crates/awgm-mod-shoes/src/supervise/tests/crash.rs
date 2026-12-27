//! A crash while the outcome of a reload is open (B37).

use super::*;

// B37, B12: a crash before the outcome restarts from the accepted file,
// gives the reload up, and the given-up configuration can be sent again.
#[test]
fn b37_a_crash_before_the_outcome_restarts_from_the_accepted_file() {
    let (mut fixture, accepted, first) = serving();
    let (wanted, _, _) = changed(&accepted);
    reload(&mut fixture, &wanted, status(&first, 0, "null"));

    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::ReloadGivenUp(_)));
    assert_eq!(fixture.live_file(), render(&accepted).ok());

    reload(&mut fixture, &wanted, status(&first, 0, "null"));
    assert_eq!(fixture.live_file(), render(&wanted).ok());
    // The one restart is spent: nothing answered since.
    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::Failed(_)));
}

// B37: with several reloads waiting, the restart uses the last one shoes
// accepted, not the one before them all.
#[test]
fn b37_a_crash_with_reloads_waiting_uses_the_last_accepted_one() {
    let (mut fixture, accepted, first) = serving();
    let (second, second_hash, _) = changed(&accepted);
    let (third, _, _) = changed(&second);
    reload_twice(&mut fixture, &second, &third, &first);
    take_the_older(&mut fixture, &second_hash);

    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::ReloadGivenUp(_)));
    assert_eq!(fixture.live_file(), render(&second).ok());
}

// B37: a refused file that could not be written back is written before the
// restart after a crash.
#[test]
fn b37_a_crash_retries_a_failed_restore() {
    let (mut fixture, accepted, first) = serving();
    let (wanted, _, refusal) = changed(&accepted);
    let (run, blocker, server) = refusal_without_a_way_back(&mut fixture, &accepted, &wanted, &first, &refusal);
    fixture
        .supervisor
        .on_settled(run)
        .expect_err("nowhere to write");
    server.join().expect("served");
    fs::remove_dir(&blocker).expect("removed");

    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::Restarted(_)));
    assert_eq!(fixture.live_file(), render(&accepted).ok());
}

// B37, B12: a file that cannot be written back is reported with the exit,
// the restart still happens, and the next apply writes the file.
#[test]
fn b37_a_crash_with_an_unwritable_file_reports_both() {
    let (mut fixture, accepted, first) = serving();
    let (wanted, _, _) = changed(&accepted);
    reload(&mut fixture, &wanted, status(&first, 0, "null"));
    let pid = fixture.supervisor.id();
    // A directory in the place of the staged file cannot be replaced.
    let blocker = fixture.supervisor.spec.config().candidate();
    fs::create_dir(&blocker).expect("a directory");

    fixture.kill();
    let run = fixture.next_exit();
    let error = fixture
        .supervisor
        .on_exited(run)
        .expect_err("nowhere to write");
    assert!(
        matches!(&error, ExitError::Restore { status, .. } if status.signal() == Some(libc::SIGKILL)),
        "{error:?}"
    );
    assert!(fixture.supervisor.id().is_some_and(|new| Some(new) != pid));
    assert_eq!(fixture.live_file(), render(&wanted).ok());

    fs::remove_dir(&blocker).expect("removed");
    reload(&mut fixture, &accepted, status(&first, 0, "null"));
    assert_eq!(fixture.live_file(), render(&accepted).ok());
}
