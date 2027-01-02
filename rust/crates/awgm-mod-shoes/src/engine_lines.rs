//! What shoes of the pinned release prints, recorded by
//! `scripts/record-shoes-lines.sh`: a refused and an applied reload, a start that
//! cannot fetch a list for the route. A line the module looks for and shoes does
//! not print is missing here.

use crate::config::Secret;
use crate::engine::{EngineInfo, MINIMUM_VERSION};
use crate::manager::{Msg, test_host};
use crate::process::{ConfigFile, LaunchSpec, ShoesProcess};
use crate::rulelist::route_refused;
use awgm_devkit::TmpDir;
use std::sync::{Arc, mpsc};

const RECORD: &str = include_str!("engine_lines.txt");

// B9: the record is of the release the package takes.
#[test]
fn b9_the_record_is_of_the_pinned_release() {
    let pin = include_str!("../../../../scripts/fetch-shoes.sh");
    let tag = pin.lines().find_map(|l| l.strip_prefix("TAG=awgm-")).expect("a tag");
    let (version, build) = tag.rsplit_once('-').expect("version-build");
    let first = RECORD.lines().next().expect("a header");
    assert!(
        first.starts_with(&format!("# shoes {version}-awgm.{build}+")),
        "{first}: run scripts/record-shoes-lines.sh with the shoes of {tag}"
    );
}

// B9, B37, B48: every line the module waits for reaches it.
#[test]
fn b9_the_lines_of_shoes_are_heard() {
    let dir = TmpDir::new("engine-lines");
    std::fs::write(dir.join("record"), RECORD).expect("written");
    let script = dir.script("shoes", "cat \"$(dirname \"$0\")/record\"");
    let engine = EngineInfo::Ready { version: MINIMUM_VERSION, build: String::new() };
    let spec = LaunchSpec::authorize(script, ConfigFile::in_dir(&dir), &engine).expect("ready");
    let (tx, rx) = mpsc::channel();
    let shoes = ShoesProcess::spawn(&spec, Secret::new("controller-secret"), 7, Arc::new(test_host(tx, &[])));
    shoes.expect("the script runs").wait().expect("it ends");
    let heard: Vec<String> = rx
        .iter()
        .map(|msg| match msg {
            Msg::ListFailed { name, error } => format!("{name} failed, route {}", route_refused(&error)),
            Msg::LastWords(words) => format!("last words: …{}", words.rsplit("; ").next().unwrap_or(&words)),
            Msg::Rejected(words) => format!("rejected: …{}", words.rsplit(": ").next().unwrap_or(&words)),
            Msg::Settled(run) => format!("settled {run}"),
            Msg::Exited(run) => format!("exited {run}"),
            _ => panic!("not of a line"),
        })
        .collect();
    assert_eq!(
        heard,
        [
            // The refused reload, then the applied one; the first `Servers
            // ready` is of the start. What ends a start is its last words (B104).
            "rejected: …HTTP status 404 rejected; no direct fallback",
            "missing failed, route false",
            "settled 7",
            "settled 7",
            "last words: …no direct fallback",
            "refused failed, route true",
            "last words: …no direct fallback",
            "looped failed, route true",
            "exited 7",
        ]
    );
}
