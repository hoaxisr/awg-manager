//! Инструменты разработки модулей и тестов: временный каталог, модуль под фейком ядра, фейк RCI роутера, spool хуков.
//! Крейт — только для тестов и devkit; в выпуск ядра не входит. /tmp здесь — RAM: брошенные
//! каталоги копятся, поэтому `TmpDir` удаляется вместе с содержимым и при панике (Drop на раскрутке).

mod archive;
mod fake;
mod http;
mod spool;

pub use archive::{tar_zst, zstd};
pub use fake::*;
pub use http::*;
pub use spool::*;

pub mod auth;
pub mod fetch;
mod host;
#[cfg(feature = "rig")]
pub mod rig;
mod tmp;
mod wait;
#[cfg(feature = "rig")]
pub mod wired;

use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::Instant;

pub use auth::seed_key;
pub use host::{free_port, spawn_lines};
pub use tmp::{TmpDir, executable, fifo, pipe, pipe_line};
pub use wait::{LIMIT, assert_reaped, by_itself, exit_within, soon, within};

/// Список интерфейсов KN-1810 (`show/interface/`) — фикстура ядра.
pub const KN1810: &str = include_str!("../../awgm-core/src/ndms/testdata/show_interface_kn1810.json");

/// Имя файла spool в каталоге хуков; совпадение с ядром держит тест ядра
/// `testutil_spool_file_name_matches_core`.
pub const SPOOL_FILE: &str = "ndm-hooks";

/// `interface` тела создания туннеля.
pub fn tunnel_interface(private_key: &str) -> Value {
    json!({"privateKey": private_key, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
        "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0,
                "h1": "", "h2": "", "h3": "", "h4": ""}})
}

/// Строка списка `acl`, открывающая tcp-порт `n` модулю, — как её отдаёт роутер.
pub fn port_line(acl: &str, module: &str, n: u16) -> Value {
    json!({"acl": acl, "action": "permit", "protocol": "tcp", "source": "0.0.0.0", "source-mask": "0.0.0.0", "destination": "0.0.0.0",
        "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": n.to_string(), "description": format!("{module}: порт {n} [awgm:{module}/port-tcp-{n}]")})
}

/// Отказ внутри ответа 200 на чтение настроек: так `show/rc/ip/route` отвечает сразу после сноса интерфейса (KN-1810,
/// 5.02.C.2, 02.01.2027).
pub const UNREAD: &str =
    r#"{"route":[],"status":[{"status":"error","code":"5046282","message":"unable to resolve interface names."}]}"#;

/// [`UNREAD`] разобранным.
pub fn unread() -> Value {
    serde_json::from_str(UNREAD).expect("JSON")
}

/// Команда сохранения конфигурации NDMS.
pub fn is_save(v: &Value) -> bool {
    *v == json!({"system": {"configuration": {"save": {}}}})
}

/// Шина ndm: на каждое сохранение, принятое фейком, — `ConfigurationSaved` (кадр — из
/// `rci_bus_leaf_event_parsed`), время заведомо позже запроса.
/// Без неё конец сохранения ядро ждёт по своей границе (10 с).
pub fn ndm_bus(path: &Path, f: Arc<FakeNdms>) {
    const SAVED: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x01\x00\x00\x00\x05event\x00\x00\x00\x00\
        \x40\x00\x00\x00\x05class\x00\x00\x00\x1fEvent::Type::ConfigurationSaved\
        \x40\x00\x00\x00\x0araise_time\x00\x00\x00\x0d999999999.000\xc0";
    let l = tokio::net::UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            let f = f.clone();
            tokio::spawn(async move {
                let saves = |r: &[Req]| r.iter().filter(|r| is_save(&r.body)).count();
                let mut n = saves(&f.requests());
                loop {
                    n += 1;
                    f.wait_reqs(|r| saves(r) >= n).await;
                    if c.write_all(SAVED).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
