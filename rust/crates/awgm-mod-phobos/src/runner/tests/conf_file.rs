//! Файл запуска (R136): живёт, пока есть процесс.

use super::*;

// B41, B47, B50. Мутации: файл не убирается у выключенного, удалённого или отказавшего; убирается у работающего
// после «Запустить» → красный.
#[tokio::test]
async fn phobos_r136_no_process_no_conf_file() {
    let mut f = fleet("r136", "run", &[tunnel(MINE, true)]).await;
    let file = f.conf_path(MINE);
    f.running().await;
    f.button().await;
    f.running().await;
    f.h.heard().await;
    assert!(file.exists(), "у нового запуска файл свой");

    f.core(tunnel(MINE, false));
    f.until(MINE, "stopped").await;
    f.h.heard().await;
    assert!(!file.exists(), "выключен");

    f.mode("bad");
    f.core(tunnel(MINE, true));
    f.run().await;
    f.until(MINE, "error").await;
    f.h.heard().await;
    assert!(!file.exists(), "отказ");

    f.mode("run");
    f.button().await;
    f.running().await;
    f.h.tunnels(&[]);
    f.h.rig.fake.emit(CoreEvent::TunnelDeleted { id: MINE.parse().unwrap() });
    f.h.heard().await;
    assert!(!file.exists(), "удалён");
    f.stop().await;
}

// B61. Мутация: остановка модуля оставляет файл → красный.
#[tokio::test]
async fn phobos_r136_module_stop_takes_the_conf_file() {
    let mut f = fleet("r136stop", "run", &[tunnel(MINE, true)]).await;
    let file = f.conf_path(MINE);
    f.running().await;
    assert!(file.exists());
    // Не `Fleet::stop`: с ним исчез бы и весь каталог стенда.
    assert_eq!(f.m.stop().await, exit::OK);
    assert!(!file.exists());
}

// Мутации: ошибка удаления молчит; «файла нет» пишется как ошибка → красный.
#[tokio::test]
async fn phobos_r136_failed_removal_is_logged() {
    let f = fleet("r136log", "run", &[tunnel(MINE, false)]).await;
    awgm_proto::log::take_lines();
    f.h.heard().await;
    assert!(awgm_proto::log::take_lines().iter().all(|l| !l.contains("файл запуска")));
    std::fs::create_dir(f.conf_path(MINE)).unwrap();
    f.h.heard().await;
    let log = awgm_proto::log::take_lines();
    assert!(log.iter().any(|l| l.starts_with("W ") && l.contains("файл запуска")), "{log:?}");
    f.stop().await;
}
