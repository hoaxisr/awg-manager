//! Удержание сохранения: пока оно живо, новый полёт не стартует. Два повода — снос записи (rci B9) и
//! правка в два запроса (пир nativewg, R062); различаются ожиданием полёта и паузой после.

use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use super::{Cmd, SAVE_AFTER_REMOVAL, Saver};

/// Сторож удержания: `drop` снимает его, следующее сохранение — не раньше чем через `pause`.
struct Guard {
    cmds: mpsc::UnboundedSender<Cmd>,
    pause: Duration,
}

impl Drop for Guard {
    fn drop(&mut self) {
        // Задача-владелец живёт, пока жив хоть один отправитель, — включая этот.
        let _ = self.cmds.send(Cmd::Release(self.pause));
    }
}

/// Удержание сохранения на время сноса записи: пока живо, полёт не стартует; после
/// `drop` — пауза `SAVE_AFTER_REMOVAL` до следующего сохранения.
///
/// Контракт для P3: `drop` значит «снос состоялся» — пауза берётся на каждом `drop`,
/// даже если `no interface` не ушёл (удержание этого не знает; ошибиться в эту сторону
/// безопасно — D-N3). Держать удержание только на время сноса: пока оно живо, и
/// `flush()` при остановке ждёт.
pub struct RemovalHold {
    _guard: Guard,
}

/// Удержание сохранения, пока запись NDMS стоит в промежуточном виде (новый пир без сетей): новое
/// сохранение ждёт. Паузы после него нет. Идущее могло застать запись на середине — следующее, его
/// заказал сам второй запрос, перепишет флеш.
pub struct EditHold {
    _guard: Guard,
}

impl Saver {
    /// Ждёт конца текущего полёта; новый полёт не стартует, пока жив `RemovalHold`.
    pub async fn hold_for_removal(&self) -> RemovalHold {
        RemovalHold { _guard: self.hold(true, SAVE_AFTER_REMOVAL).await }
    }

    /// Идущего полёта не ждёт.
    pub async fn hold_for_edit(&self) -> EditHold {
        EditHold { _guard: self.hold(false, Duration::ZERO).await }
    }

    async fn hold(&self, idle: bool, pause: Duration) -> Guard {
        let (reply, taken) = oneshot::channel();
        let _ = self.cmds.send(Cmd::Hold { reply, idle });
        // Удержание создано до ожидания: отменённый вызов снимает его своим `drop`.
        let guard = Guard { cmds: self.cmds.clone(), pause };
        let _ = taken.await;
        guard
    }
}

#[cfg(test)]
mod tests {
    use awgm_devkit::soon as within;
    use tokio::time::Instant;

    use super::super::tests::{Reply, down_bus, fake_rci, up};
    use super::super::{SAVE_FALLBACK, spawn};
    use super::*;

    // Удержание правки: нового полёта нет, пока оно живо; после — обычное окно, паузы сноса нет, а чужую
    // оно не обрывает. Идущего полёта не ждёт, но следующий держит и после его конца. Мутация: без
    // удержания / ждёт полёт / пауза сноса / пауза не максимум → красный.
    #[tokio::test(start_paused = true)]
    async fn rci_b11_edit_hold_defers_save_and_does_not_wait_for_flight() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let hold = within(saver.hold_for_edit()).await;
        saver.request();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "POST при живом удержании");
        saver.request();
        let released = Instant::now();
        drop(hold);
        let flight = within(f.posts.recv()).await.unwrap();
        assert_eq!(flight - released, Duration::ZERO, "срок окна вышел под удержанием");
        let hold = within(saver.hold_for_edit()).await;
        assert!(flight.elapsed() < SAVE_FALLBACK, "ждали конца полёта");
        saver.request();
        tokio::time::sleep(SAVE_FALLBACK * 3).await;
        assert!(f.posts.try_recv().is_err(), "полёт кончился, удержание живо");
        drop(hold);
        within(f.posts.recv()).await.expect("заказ под удержанием потерян");
        saver.flush().await.unwrap();
        saver.request();
        let removed = Instant::now();
        drop(within(saver.hold_for_removal()).await);
        drop(within(saver.hold_for_edit()).await);
        assert_eq!(within(f.posts.recv()).await.unwrap() - removed, SAVE_AFTER_REMOVAL);
    }
}
