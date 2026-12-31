use std::io;
use std::net::UdpSocket;
use std::path::PathBuf;

use awgm_proto::fetch::file::{Fail, FileError, FileErrorKind};
use serde_json::{Value, json};

use super::*;
use crate::module::tests::{MINE, Stand, sum, tunnel};
use crate::pins::Pin;

fn code(c: Cause) -> Value {
    serde_json::to_value(c).unwrap()
}

// B66. Мутации: перепутать коды загрузчика; «нет места» при записи не отличать → красный.
#[test]
fn phobos_b66_codes_come_from_the_error_kind() {
    let failed = |fail| {
        use std::os::unix::process::ExitStatusExt;
        let status = std::process::ExitStatus::from_raw(0x100);
        code(download(FileError { kind: FileErrorKind::Failed { fail, status }, stderr: Vec::new() }).0)
    };
    for (fail, want) in [
        (Fail::Download, "phobos.download_failed"),
        (Fail::Hash, "phobos.hash_mismatch"),
        (Fail::NoSpace, "phobos.no_space"),
        (Fail::Tls, "phobos.download_cert"),
        (Fail::Usage, "phobos.loader_failed"),
        (Fail::Other, "phobos.loader_failed"),
    ] {
        assert_eq!(failed(fail), want, "{fail:?}");
    }
    let lost = FileError { kind: FileErrorKind::Io(io::ErrorKind::NotFound.into()), stderr: Vec::new() };
    assert_eq!(code(download(lost).0), "phobos.loader_failed");
    let full = io::Error::from(io::ErrorKind::StorageFull);
    assert_eq!(code(write(&full, Cause::StartFailed)), "phobos.no_space");
    assert_eq!(code(write(&io::ErrorKind::PermissionDenied.into(), Cause::StartFailed)), "phobos.start_failed");
    let stored_full: UpdateError<()> = UpdateError::Io(StoreError::Io { path: PathBuf::new(), source: full });
    assert_eq!(code(stored(&stored_full)), "phobos.no_space");
}

/// Модуль с одним включённым туннелем, `engine` на месте движка; туннель на странице, когда отказал.
async fn failed(name: &str, engine: &str, key: &str, port: u16) -> Value {
    let h = Stand::new(name).await;
    let mut t = tunnel(MINE, true);
    t["relayPort"] = json!(port);
    h.write_data(json!({MINE: {"key": key}}), json!({}));
    h.tunnels(&[t]);
    std::fs::create_dir_all(&h.dir).unwrap();
    awgm_devkit::executable(&h.dir.join("wg-obfuscator-9.9"), engine);
    let mut told = h.rig.hits_where("POST", "/events", |r| r.body["resource"] == "phobos.state");
    let pin = Pin { version: "9.9", url: "https://h/engine", size: engine.len() as u64, sha256: sum(engine) };
    let m = h.started(pin).await;
    let t = awgm_devkit::within("отказ процесса", async {
        loop {
            let t = h.state().await["tunnels"][0].clone();
            if t["state"] == "error" {
                return t;
            }
            told.recv().await.unwrap();
        }
    })
    .await;
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
    t
}

// B66. Движок жалуется на порт, а порт свободен: код — по виду отказа, не по его словам. Мутации: код из текста
// жалобы; не пробовать порт; любой выход — `port_busy` → красный.
#[tokio::test]
async fn phobos_b66_process_failures_have_their_codes() {
    const BAD: &str = "#!/bin/sh\necho '[main][E] Failed to bind listen socket to 127.0.0.1:1 - Address in use' >&2\nexit 1\n";
    let free = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert_eq!(failed("cause-crash", BAD, "к", free).await["reasonCode"], "phobos.engine_crashed");
    let held = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    assert_eq!(failed("cause-port", BAD, "к", port).await["reasonCode"], "phobos.port_busy");
    // Заголовок ELF без процессора, под который он собран.
    assert_eq!(failed("cause-arch", "\u{7f}ELF\u{2}\u{1}\u{1}чужой", "к", free).await["reasonCode"], "phobos.no_build");
    assert_eq!(failed("cause-start", "#!/нет/такого\n", "к", free).await["reasonCode"], "phobos.start_failed");
    assert_eq!(failed("cause-key", BAD, " к", free).await["reasonCode"], "phobos.key_invalid");
}
