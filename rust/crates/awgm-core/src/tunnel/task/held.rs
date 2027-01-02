//! Туннель выключили или включили не мы, а проба ещё не решила (`CONF_SETTLE`): правка и поводы повтора ждут её, иначе
//! пошли бы против человека или своими командами отодвинули бы саму пробу (Р5, Р25, R074). Действия в панели и хуки
//! своего интерфейса не ждут: «Включить» и «Выключить» сильнее, а хук `conf` обратно и есть ответ.

use super::*;

impl Task {
    /// Переключение не нами ждёт решения, и намерения с тех пор не меняли. Срок разобран — решено.
    pub(super) fn undecided(&self, t: &Tunnel) -> bool {
        self.settle_at.is_some() && self.settle_by_hooks && (self.window.falling() || self.window.raising()) && self.rev == t.intent_rev()
    }

    /// Отложить ли `ev` до решения. `World` и хуки своего интерфейса не копятся, а пропускаются (`handle`): вернулось
    /// обратно — повтор даст сам этот хук, включение устояло — приём. Снос записи родителя не ждёт: без неё
    /// поднятый пошёл бы мимо (B18).
    pub(super) fn waits_decision(&self, ev: &Event, t: &Tunnel) -> bool {
        let defers = matches!(
            ev,
            Event::Edited(_)
                | Event::Wan(_)
                | Event::ParentUp(_)
                | Event::Parent(..)
                | Event::RouteFreed
                | Event::KmodLoaded
        );
        defers && self.undecided(t)
    }

    /// Отложенное по порядку, когда решилось; снова в счёте работы.
    pub(super) fn released(&mut self) -> Option<Event> {
        if self.held.is_empty() || self.w.store.get().tunnels.get(&self.id).is_some_and(|t| self.undecided(t)) {
            return None;
        }
        if self.load.enter() {
            self.load.changed();
        }
        self.held.pop_front()
    }
}
