//! Удержание сохранения на время правки в два запроса (пир nativewg, R062).

use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use super::{Cmd, Saver};

/// Удержание сохранения, пока запись NDMS стоит в промежуточном виде (новый пир без сетей): во флеш
/// он попасть не должен. Паузы после него нет.
pub struct EditHold {
    cmds: mpsc::UnboundedSender<Cmd>,
}

impl Drop for EditHold {
    fn drop(&mut self) {
        let _ = self.cmds.send(Cmd::Release(Duration::ZERO));
    }
}

impl Saver {
    /// Не ждёт. `None` — сохранение уже в полёте: оно могло бы застать правку на середине.
    pub async fn try_hold(&self) -> Option<EditHold> {
        let (reply, free) = oneshot::channel();
        let _ = self.cmds.send(Cmd::TryHold(reply));
        // До ожидания — как в `hold_for_removal`.
        let hold = EditHold { cmds: self.cmds.clone() };
        free.await.unwrap_or(false).then_some(hold)
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::Instant;

    use super::super::tests::{Reply, down_bus, fake_rci, up, within};
    use super::super::{SAVE_AFTER_REMOVAL, spawn};
    use super::*;

    // Удержание правки: полёта нет, пока оно живо; после — обычное окно, паузы сноса нет, а чужую оно
    // не обрывает. Полёт идёт — удержания нет, и следующего сохранения отказ не держит. Мутация: без
    // удержания / пауза сноса / пауза не максимум / `Some` в полёте → красный.
    #[tokio::test(start_paused = true)]
    async fn rci_b11_edit_hold_defers_save_and_refuses_mid_flight() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let hold = within(saver.try_hold()).await.expect("полёта нет");
        saver.request();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "POST при живом удержании");
        saver.request();
        let released = Instant::now();
        drop(hold);
        assert_eq!(within(f.posts.recv()).await.unwrap() - released, Duration::ZERO, "срок окна вышел под удержанием");
        assert!(within(saver.try_hold()).await.is_none(), "полёт идёт");
        saver.request();
        within(f.posts.recv()).await.expect("отказ удержания держит сохранение");
        saver.flush().await.unwrap();
        saver.request();
        let removed = Instant::now();
        drop(within(saver.hold_for_removal()).await);
        drop(within(saver.try_hold()).await.expect("полёта нет"));
        assert_eq!(within(f.posts.recv()).await.unwrap() - removed, SAVE_AFTER_REMOVAL);
    }
}
