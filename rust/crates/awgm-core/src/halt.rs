//! Остановка ядра: пределы ожидания HTTP, core.sock и модулей.

use super::*;

/// Срок дренажа HTTP после сигнала: зависшее соединение не должно съесть время сохранения
/// (потоки событий кончаются раньше — по закрытию шины). Остановка целиком:
/// HTTP_DRAIN_BOUND 10 с + TUNNELS_STOP_BOUND 15 с + SHUTDOWN_FLUSH_BOUND 60 с = 85 с <
/// `STOP_WAIT` 90 с команды `stop` (`run/stop.rs`, там сумма проверяется при сборке), после
/// которого SIGKILL: сохранение успевает закончиться или упасть по своей границе. Сигнал во
/// время старта канала (первый список ждёт до 45 + 30 с) старт бросает сразу — время старта
/// в эту сумму не входит. П10: остановка модулей идёт одновременно с дренажем и в том же окне:
/// через `STOP_BOUND` 5 с — SIGKILL, не вышедших и после него (процесс завис в ядре ОС) не ждём
/// дольше `MODULES_DOWN_BOUND`. Сервер `core.sock` останавливается после них — тоже в окне от
/// сигнала: сумма не растёт. Не растёт она и от входов паролем роутера: `Access::settle` закрывает их по
/// сигналу и ждёт начатые не дольше 2 × `ROUTER_BOUND` = 20 с от него, рядом с остальным.
pub(super) const HTTP_DRAIN_BOUND: Duration = Duration::from_secs(10);

/// Срок модулей от сигнала: остаток окна `HTTP_DRAIN_BOUND` — серверу `core.sock`, чтобы он
/// успел закрыть простаивающие соединения и предупреждал только о незакрытых.
pub(super) const MODULES_DOWN_BOUND: Duration = Duration::from_secs(9);

/// Остановка серверов, установщика и модулей по причине (сигнал, конец читателя spool).
/// Установщику и модулям — команда сразу обоим и общее окно: идущий хук удаления снимает
/// владелец модуля. Затем закрытие шины: потоки событий (панель, модули) кончаются по ней, и
/// плавная остановка не ждёт их до границы. Дренаж HTTP — одновременно с остановкой модулей и,
/// после них, `core.sock` (П10): всё в одном окне `HTTP_DRAIN_BOUND` от причины; затем — снятие
/// файла `core.sock`. Модуль, не вышедший за `MODULES_DOWN_BOUND`, остановку туннелей и сохранение конфигурации не держит.
pub(super) async fn halt(bus: &bus::Bus, http: (Server, &str), installer: Installer, modules: Modules, cs: Server, cs_path: &Path) -> Result<(), String> {
    let now = Instant::now();
    let deadline = now + HTTP_DRAIN_BOUND;
    // `Shutdown` владельцам — до закрытия шины (см. `Modules::shutdown`).
    let (installer_down, modules_down) = (installer.shutdown(), modules.shutdown());
    bus.close();
    let modules_then_cs = async {
        let bound = now + MODULES_DOWN_BOUND;
        let (i, m) = tokio::join!(tokio::time::timeout_at(bound, installer_down), tokio::time::timeout_at(bound, modules_down));
        if i.is_err() {
            log::warn(format_args!("остановка: установка, удаление или резервная копия не закончились за {MODULES_DOWN_BOUND:?} — не ждём"));
        }
        if m.is_err() {
            log::warn(format_args!("остановка: модули не вышли за {MODULES_DOWN_BOUND:?} — их не ждём"));
        }
        stop_core_sock(cs, cs_path, deadline).await
    };
    let (served, cs) = tokio::join!(http.0.stop_logged(deadline, http.1), modules_then_cs);
    served.and(cs)
}

/// Остановка сервера `core.sock` и снятие файла сокета.
pub(super) async fn stop_core_sock(cs: Server, path: &Path, deadline: Instant) -> Result<(), String> {
    let r = cs.stop_logged(deadline, &format!("core.sock {}", path.display())).await;
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != ErrorKind::NotFound
    {
        log::warn(format_args!("остановка: {}: {e}", path.display()));
    }
    r
}
