use super::*;
use std::fs;
use std::path::Path;
use awgm_devkit::{TmpDir, assert_reaped};
use crate::engine::{MINIMUM_VERSION, UnsupportedReason};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::sync::mpsc::Receiver;

use crate::testdir::{DAEMON, Event, TestHost};

const SECRET: &str = "controller-secret";

fn ready() -> EngineInfo {
    EngineInfo::Ready {
        version: MINIMUM_VERSION,
        build: "0.3.8-awgm.8".to_owned(),
    }
}

fn spec(dir: &TmpDir, script: &Path) -> LaunchSpec {
    LaunchSpec::authorize(script, ConfigFile::in_dir(dir), &ready())
        .expect("a ready engine is authorized")
}

fn start(spec: &LaunchSpec) -> (ShoesProcess, Receiver<Event>) {
    let (host, events) = TestHost::new();
    let process =
        ShoesProcess::spawn(spec, Secret::new(SECRET), 7, host).expect("the script runs");
    (process, events)
}

fn line(text: &str) -> Event {
    Event::Line(format!("I shoes: {text}"))
}

fn not_ready() -> Event {
    Event::Line("W shoes ended without saying that it was ready".to_owned())
}

// B5: only a ready engine may be started.
#[test]
fn b5_authorize_requires_a_ready_engine() {
    let dir = TmpDir::new("process");
    for engine in [
        EngineInfo::Absent,
        EngineInfo::Unsupported(UnsupportedReason::UnrecognizedVersion),
    ] {
        let refused =
            LaunchSpec::authorize("/x/shoes", ConfigFile::in_dir(&dir), &engine)
                .expect_err("not ready");
        assert_eq!(refused, LaunchRefused(engine));
    }
}

// B6: staging writes a 0600 candidate and leaves the live file alone;
// commit replaces the live file with it.
#[test]
fn b6_stage_then_commit_replaces_the_live_file() {
    let dir = TmpDir::new("process");
    let file = ConfigFile::in_dir(&dir);
    fs::write(file.path(), "live").expect("the live file is written");
    // A leftover candidate with a wide mode must not keep that mode.
    fs::write(file.candidate(), "stale").expect("a leftover is written");
    fs::set_permissions(file.candidate(), fs::Permissions::from_mode(0o644)).expect("mode");

    file.stage("next").expect("staging works");
    assert_eq!(fs::read_to_string(file.path()).expect("live"), "live");
    assert_eq!(fs::read_to_string(file.candidate()).expect("next"), "next");
    let mode = fs::metadata(file.candidate())
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    file.commit().expect("commit works");
    assert_eq!(fs::read_to_string(file.path()).expect("live"), "next");
    assert!(!file.candidate().exists());
    let mode = fs::metadata(file.path())
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

// B7: the check runs `shoes check <candidate>` and passes on status 0.
#[test]
fn b7_check_passes_the_candidate_to_shoes() {
    let dir = TmpDir::new("process");
    let script = dir.script(
        "shoes",
        "[ \"$1\" = check ] && [ \"$2\" = \"$EXPECTED\" ] && [ -f \"$2\" ]",
    );
    let spec = spec(&dir, &script);
    spec.config().stage("- x: 1\n").expect("staging works");
    // The script compares its argument with the path baked into it.
    let script = dir.script(
        "shoes",
        &format!(
            "EXPECTED='{}'\n[ \"$1\" = check ] && [ \"$2\" = \"$EXPECTED\" ] && [ -f \"$2\" ]",
            spec.config().candidate().display()
        ),
    );
    assert_eq!(spec.executable, script);
    spec.check(&Secret::new(SECRET)).expect("status 0 passes");
}

// B7: a refused candidate yields shoes' own words, without the secret and
// bounded to the last lines.
#[test]
fn b7_check_reports_the_diagnostic_without_the_secret() {
    let dir = TmpDir::new("process");
    let script = dir.script(
        "shoes",
        &format!(
            "i=0; while [ $i -lt 30 ]; do echo \"noise $i\" >&2; i=$((i+1)); done\n\
             echo 'ignored stdout'\n\
             echo 'shoes: bad secret {SECRET} in config[0]' >&2\nexit 1"
        ),
    );
    let spec = spec(&dir, &script);
    let error = spec.check(&Secret::new(SECRET)).expect_err("status 1");
    let CheckError::Rejected { diagnostic } = error else {
        panic!("expected a rejection, got {error:?}");
    };
    assert_eq!(diagnostic.len(), DIAGNOSTIC_LINES);
    assert_eq!(diagnostic[0], "noise 11");
    assert_eq!(
        diagnostic.last().map(String::as_str),
        Some("shoes: bad secret *** in config[0]")
    );
}

// B7: a binary that cannot run is an I/O error, not a rejection.
#[test]
fn b7_check_reports_a_missing_binary_as_io() {
    let dir = TmpDir::new("process");
    let spec = spec(&dir, &dir.join("missing"));
    assert!(matches!(
        spec.check(&Secret::new(SECRET)),
        Err(CheckError::Io(_))
    ));
}

// B58: the byte `1` is the readiness, whatever is printed; a pipe closed
// without it, or with another byte, is a failed start.
#[test]
fn b58_only_the_byte_ends_a_start() {
    for (run, told) in [
        ("printf 1 >\"/dev/fd/$3\"", Event::Settled(7)),
        ("printf 0 >\"/dev/fd/$3\"", not_ready()),
        (":", not_ready()),
    ] {
        let dir = TmpDir::new("process");
        let script = dir.script("shoes", run);
        let (process, events) = start(&spec(&dir, &script));
        process.wait().expect("wait works");
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [told, Event::Exited(7)],
            "{run}"
        );
    }
}

// B58: the descriptor is a pipe in shoes, and another child of the module
// does not have it.
#[test]
fn b58_only_shoes_gets_the_descriptor() {
    let dir = TmpDir::new("process");
    let script = dir.script("shoes", &format!("readlink \"/proc/$$/fd/$3\"\n{DAEMON}"));
    let (process, events) = start(&spec(&dir, &script));
    let Ok(Event::Line(pipe)) = events.recv() else {
        panic!("shoes says what the descriptor is");
    };
    let pipe = pipe.trim_start_matches("I shoes: ").to_owned();
    assert!(pipe.starts_with("pipe:["), "{pipe}");
    let other = Command::new("ls")
        .args(["-l", "/proc/self/fd"])
        .output()
        .expect("ls runs");
    let held = String::from_utf8_lossy(&other.stdout);
    assert!(!held.contains(&pipe), "{held}");
    process.shutdown().expect("stops");
}

// B8, B9, B58: shoes gets `--no-reload --ready-fd <fd> <config>`; stdout and stderr both reach
// the host as `I shoes: ...` lines; the secret is cut out; the exit is told
// once, after the last line, and before wait returns the status.
#[test]
fn b8_b9_spawn_arguments_and_output() {
    let dir = TmpDir::new("process");
    let script = dir.script(
        "shoes",
        &format!(
            "[ \"$3\" -ge 3 ] && echo \"args: $1 $2 $4\"\necho 'to stderr {SECRET}' >&2\nexit 7"
        ),
    );
    let spec = spec(&dir, &script);
    let (process, events) = start(&spec);
    let pid = process.id();
    let status = process.wait().expect("wait works");
    assert_eq!(status.code(), Some(7));
    assert_reaped(pid);
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            line(&format!(
                "args: --no-reload --ready-fd {}",
                spec.config().path().display()
            )),
            line("to stderr ***"),
            not_ready(),
            Event::Exited(7),
        ]
    );
}

// B37, B58: the first `Servers ready` belongs to the start and is not told;
// the lines that end a reload are, after the line itself; a deferred reload
// is not over.
#[test]
fn b37_b58_the_line_that_ends_a_reload_is_told() {
    let dir = TmpDir::new("process");
    let script = dir.script(
        "shoes",
        "echo 'Servers ready'\necho 'Reload deferred until network recovery: x'\n\
         echo 'not Servers ready'\necho 'Servers ready'\n\
         echo 'Reload rejected; current servers retained: x' >&2",
    );
    let (process, events) = start(&spec(&dir, &script));
    process.wait().expect("wait works");
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            line("Servers ready"),
            line("Reload deferred until network recovery: x"),
            line("not Servers ready"),
            line("Servers ready"),
            Event::Settled(7),
            Event::Line("W shoes: Reload rejected; current servers retained: x".to_owned()),
            Event::Settled(7),
            not_ready(),
            Event::Exited(7),
        ]
    );
}

// B107: that a site does not open is the answer of a check, not news of shoes, and
// the journal is not told which site it was.
#[test]
fn b107_a_failed_check_is_not_in_the_journal() {
    let dir = TmpDir::new("process");
    let script = dir.script(
        "shoes",
        "echo '[t ERROR shoes::tcp::tcp_server] 127.0.0.1:50000 finished with error: Custom { error: \"a.example\" }'\n\
         echo '[t ERROR shoes::tcp::tcp_server] 192.168.1.2:50000 finished with error: x'\n\
         echo '[t ERROR shoes::dns] 127.0.0.1:53 did not answer'",
    );
    let (process, events) = start(&spec(&dir, &script));
    process.wait().expect("wait works");
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            Event::Line("E shoes: [t ERROR shoes::tcp::tcp_server] 192.168.1.2:50000 finished with error: x".to_owned()),
            Event::Line("E shoes: [t ERROR shoes::dns] 127.0.0.1:53 did not answer".to_owned()),
            not_ready(),
            Event::Exited(7),
        ]
    );
}

// B8: a missing binary is a spawn error naming the path.
#[test]
fn b8_spawn_reports_a_missing_binary() {
    let dir = TmpDir::new("process");
    let missing = dir.join("missing");
    let spec = spec(&dir, &missing);
    let error = ShoesProcess::spawn(&spec, Secret::new(SECRET), 7, TestHost::new().0)
        .expect_err("nothing to run");
    assert!(error.to_string().contains("missing"));
}

// B10, B11: reload delivers SIGHUP and the process keeps running;
// shutdown delivers SIGTERM, waits and reaps.
#[test]
fn b10_b11_reload_then_shutdown() {
    let dir = TmpDir::new("process");
    let script = dir.script("shoes", DAEMON);
    let (mut process, events) = start(&spec(&dir, &script));
    let pid = process.id();
    assert_eq!(events.recv().expect("first line"), line("ready"));
    process.reload().expect("SIGHUP is sent");
    assert_eq!(events.recv().expect("second line"), line("reloaded"));
    let status = process.shutdown().expect("shutdown works");
    assert_eq!(status.code(), Some(0));
    assert_reaped(pid);
}

// B11: a shoes that ignores SIGTERM is killed, and what it left running is
// not waited for. Without the SIGKILL the stop takes as long as the
// stand-in lives and ends with status 0: red.
#[test]
fn b11_a_shoes_that_stays_is_killed() {
    let dir = TmpDir::new("process");
    let script = dir.script("shoes", "trap '' TERM; sleep 30 & echo ready; wait; exit 0");
    let (process, events) = start(&spec(&dir, &script));
    let pid = process.id();
    assert_eq!(events.recv().expect("first line"), line("ready"));
    let status = process.shutdown().expect("shutdown works");
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert_reaped(pid);
    assert!(
        events.try_iter().all(|e| e != Event::Exited(7)),
        "the output was waited for"
    );
}

// B12: an exit nobody asked for is visible to wait with its cause.
#[test]
fn b12_wait_reports_a_crash() {
    let dir = TmpDir::new("process");
    let script = dir.script("shoes", "kill -KILL $$");
    let (process, _events) = start(&spec(&dir, &script));
    let status = process.wait().expect("wait works");
    assert_eq!(status.signal(), Some(libc::SIGKILL));
}

// B11: dropping the owner without wait stops the process.
#[test]
fn b11_drop_terminates_the_process() {
    let dir = TmpDir::new("process");
    let script = dir.script("shoes", DAEMON);
    let (process, events) = start(&spec(&dir, &script));
    assert_eq!(events.recv().expect("first line"), line("ready"));
    drop(process);
    assert_eq!(events.recv().expect("the report"), not_ready());
    assert_eq!(events.recv().expect("the exit"), Event::Exited(7));
}
