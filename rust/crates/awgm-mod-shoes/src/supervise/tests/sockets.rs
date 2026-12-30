//! The sockets an earlier run of shoes left (B93).

use super::*;

/// What the next start found in the run directory. Its stdout and the end of
/// the start come on their own and may be ahead of these two lines.
fn found(fixture: &Fixture) -> Vec<String> {
    fixture
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Line(line) => line.strip_prefix("I shoes: ").map(str::to_owned),
            _ => None,
        })
        .filter(|line| ["free", "occupied", "kept", "lost"].contains(&line.as_str()))
        .take(2)
        .collect()
}

// B93: a socket left in the run directory is gone before shoes starts, the
// first time and after a crash; a file of the same name that is no socket
// stays.
#[test]
fn b93_stale_sockets_are_removed_before_a_start() {
    // The stand-in tells what it found when it started.
    let run = format!(
        "d=\"${{0%/*}}\"\n[ -e \"$d/judge.sock\" ] && echo occupied >&2 || echo free >&2\n\
         [ -f \"$d/fake.sock\" ] && echo kept >&2 || echo lost >&2\n{SERVING}"
    );
    let mut fixture = Fixture::new("", &run);
    let config = fixture.config();
    let dir = config.controller.socket.parent().expect("a directory").to_owned();
    let judge = dir.join("judge.sock");
    drop(UnixListener::bind(&judge).expect("a socket of an earlier run"));
    fs::write(dir.join("fake.sock"), "not ours").expect("a file");
    fixture.supervisor.apply(config).expect("applies");
    assert_eq!(found(&fixture), ["free", "kept"]);

    // As a killed shoes leaves it.
    drop(UnixListener::bind(&judge).expect("a socket of the run"));
    fixture.kill();
    assert!(matches!(fixture.exited(), Exited::Restarted(_)));
    assert_eq!(found(&fixture), ["free", "kept"]);
    assert_eq!(fs::read_to_string(dir.join("fake.sock")).expect("kept"), "not ours");
}
