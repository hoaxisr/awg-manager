//! Хук удаления модуля (`MODULES.md` §9): `awgm-mod-freevpn uninstall` завершается с кодом 0,
//! не открывает сокет, не обращается к ядру и не трогает файл данных/туннели пользователя.

use std::process::{Command, Stdio};
use std::time::Duration;

use awgm_devkit::{TmpDir, exit_within};
use awgm_proto::VERSION;
use awgm_proto::env as ev;
use awgm_proto::testkit::FakeCore;

// Мутация: аргумент `uninstall` игнорируется -> обычный старт и код 78 на негодном файле данных.
#[tokio::test]
async fn freevpn_uninstall_exits_zero_without_socket_or_data_changes() {
    let d = TmpDir::new("freevpn-uninst");
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let (sock, data) = (d.join("m.sock"), d.join("freevpn.json"));
    std::fs::write(&data, "чужое").unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_awgm-mod-freevpn"))
        .arg("uninstall")
        .env_clear()
        .env(ev::CORE_SOCK, d.join("c.sock"))
        .env(ev::MODULE_SOCK, &sock)
        .env(ev::MODULE_DIR, d.join("mod"))
        .env(ev::DATA_FILE, &data)
        .env(ev::RUN_DIR, d.join("run"))
        .env(ev::CORE_VERSION, VERSION)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let status = tokio::task::spawn_blocking(move || exit_within(child, Duration::from_secs(60)))
        .await
        .unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!sock.exists());
    assert_eq!(fake.requests(), []);
    assert_eq!(std::fs::read_to_string(&data).unwrap(), "чужое");
}
