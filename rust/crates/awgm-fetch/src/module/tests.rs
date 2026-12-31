use super::*;
use crate::testkit::{Act, Tmp, Validity, ok, pki, serve_once};
use crate::unpack::tests::{archive, file, rnd};
use awgm_proto::fetch::{Progress, Source};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

mod install;
mod progress;
mod refusals;
mod resume;
mod stdout;

const HELLO_SHA: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

/// Архив с одним файлом, из `n` несжимаемых байт.
fn pack(n: usize) -> Vec<u8> {
    archive(&[file("manifest.json", &rnd(n, 5))])
}

fn with_dir(mut r: Request, d: &Tmp) -> Request {
    r.dir = d.0.clone();
    r
}

fn hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn body(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 % 251) as u8).collect()
}

fn req(source: Source, archive: &Tmp, sha: Option<String>, size: Option<u64>) -> Request {
    Request {
        source,
        archive: archive.0.clone(),
        dir: PathBuf::from("/nonexistent/dir"),
        sha256: sha,
        size,
        max_archive: 1 << 20 << 2,
        max_unpacked: 1 << 30,
        interface: None,
        dns: None,
    }
}

fn url(port: u16) -> Source {
    Source::Url(format!("https://localhost:{port}/p/a.tar.zst?key=SECRET"))
}

fn lines(out: &[u8]) -> Vec<Progress> {
    String::from_utf8(out.to_vec()).unwrap().lines().map(|l| l.parse().unwrap()).collect()
}
