//! Туннель выключили не мы, а проба ещё не решила (`CONF_SETTLE`): правка и поводы повтора ждут её, иначе подняли бы
//! его против человека или своими командами отодвинули бы саму пробу (Р25, R074). Действия в панели и хуки своего
//! интерфейса не ждут: «Включить» сильнее, а хук `conf running` и есть ответ.

use super::*;

impl Task {
    /// Выключение не нами ждёт решения, и намерения с тех пор не меняли. Срок разобран — решено.
    pub(super) fn falling(&self, t: &Tunnel) -> bool {
        self.settle_at.is_some() && self.settle_by_hooks && self.window.falling() && self.rev == t.intent_rev()
    }

    /// Отложить ли `ev` до решения. `World` и хуки своего интерфейса не копятся, а пропускаются (`handle`): при
    /// подъёме обратно повтор даст сам его хук.
    pub(super) fn waits_decision(&self, ev: &Event, t: &Tunnel) -> bool {
        let defers = matches!(
            ev,
            Event::Edited(_)
                | Event::Wan(_)
                | Event::ParentUp(_)
                | Event::Parent(..)
                | Event::ParentLost(_)
                | Event::RouteFreed
                | Event::KmodLoaded
        );
        defers && self.falling(t)
    }

    /// Отложенное по порядку, когда решилось; снова в счёте работы.
    pub(super) fn released(&mut self) -> Option<Event> {
        if self.held.is_empty() || self.w.store.get().tunnels.get(&self.id).is_some_and(|t| self.falling(t)) {
            return None;
        }
        if self.load.enter() {
            self.load.changed();
        }
        self.held.pop_front()
    }
}
