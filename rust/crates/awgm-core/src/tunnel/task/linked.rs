//! Ошибка и работающий туннель (R057): отказ `Kernel` снимает повтор по доказанной связи; переходы в ошибку и
//! обратно — в журнал.

use super::*;

impl Task {
    /// Проба нашла связь, а показан отказ ядра — чаще всего маршрут до сервера не встал, и туннель идёт мимо него.
    /// Ещё одна попытка, как по смене WAN: удалась — ошибки нет, нет — она остаётся, и следующие пробы не повторяют.
    pub(super) async fn linked(&mut self) {
        if !std::mem::take(&mut self.unproven) || !matches!(self.mem.borrow().reason, Some(Reason::Kernel(_))) {
            return;
        }
        let Some(t) = self.still_checked() else { return };
        self.step(&Event::Linked, &t).await;
        // Отказ этой попытки — не новый, каким бы ни был его текст.
        self.unproven = false;
    }

    /// Маршрут до сервера ведём мы, а его нет: прежний снят, новый не встал.
    pub(super) fn lost_route(&self) -> bool {
        let snap = self.w.store.get();
        let led = |t: &Tunnel| t.backend() == Backend::Kernel || t.relay_port().is_some();
        snap.tunnels.get(&self.id).is_some_and(|t| led(t) && t.endpoint_route().is_none())
    }

    /// Строка на переход в ошибку и обратно, по итогу события: отказ, снятый и поставленный снова тем же шагом, не
    /// переход.
    pub(super) fn tell_error(&mut self) {
        let text = self.mem.borrow().reason.as_ref().map(Reason::for_log);
        if text.is_some() == self.told_error {
            return;
        }
        self.told_error = text.is_some();
        match text {
            Some(why) => crate::log::warn(format_args!("туннель {}: ошибка: {why}", self.id)),
            None => crate::log::info(format_args!("туннель {}: ошибки больше нет", self.id)),
        }
    }
}
