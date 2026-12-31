//! Настоящий бинарь: B7/B39 — остановка, B39/B41 — хук удаления без изменений у user, B30 — `backup-scope`.

use std::fs;

use awgm_devkit::rig::{Rig, exited};
use awgm_devkit::wired::sigterm;

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-firc");

#[tokio::test]
async fn firc_b39_sigterm_real_binary() {
    sigterm(&Rig::new("sigterm", "firc").await, BIN).await;
}

// B39/B41: owner=user без незавершённой смены — хук выходит 0, не читает сокет и
// не меняет файл данных (в отличие от uninstall_is_idle, данные здесь читаются по
// B13/B41: битый файл — 78, проверяется в uninstall::tests).
#[tokio::test]
async fn firc_b41_uninstall_user_owner_exits_zero_without_socket() {
    let h = Rig::new("uninst", "firc").await;
    let data = h.data();
    let before = br#"{"schema":1,"owner":"user"}"#;
    fs::write(&data, before).unwrap();
    let status = exited(h.command(BIN).arg("uninstall").spawn().unwrap()).await;
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!h.sock().exists());
    assert_eq!(h.requests(), Vec::<String>::new());
    assert_eq!(fs::read(&data).unwrap(), before);
}

// B30. Мутации: аргумент не разбирается → модуль работает, тест ждёт; отказ с кодом 0 → красный.
#[tokio::test]
async fn firc_b30_backup_scope_refuses_a_standalone_firc() {
    let h = Rig::new("scope", "firc").await;
    fs::write(h.data(), br#"{"schema":1,"owner":"user"}"#).unwrap();
    let status = exited(h.command(BIN).arg("backup-scope").spawn().unwrap()).await;
    assert_eq!((status.code(), h.sock().exists()), (Some(1), false));
    assert_eq!(h.requests(), Vec::<String>::new());
}
