//! Полное применение записи: неприменённая правка (`stale`) и пир nativewg, оставшийся в устройстве без
//! сетей между двумя запросами постановки (R062).

use super::*;

impl Task {
    /// Поднят ли пир без сетей: ядро упало между запросами постановки, а у поднятой записи сетей не
    /// досылает никто — ни старт, ни перенацеливание. Смотрят старт ядра и «Включить». Устройства на
    /// старте ядра ещё нет — один раз по хуку своего интерфейса, когда оно появится, и в своём окне
    /// тоже: команду мог послать сам старт ядра. Признак — до применения: его отказ оставит повтор.
    pub(super) async fn bare(&mut self, ev: &Event, t: &Tunnel) -> bool {
        let boot = matches!(ev, Event::Boot) || (matches!(ev, Event::Hook(_)) && self.unseen == Some(t.intent_rev()));
        if t.backend() == Backend::Kernel || !t.enabled() || t.stale() || !(boot || matches!(ev, Event::Enable)) {
            return false;
        }
        let peer = self.live_peer(t).await;
        if boot {
            // Лежащую поднимет старт, он сети ставит сам.
            let wait = peer.is_none() && self.conf_up(t).await == Some(true);
            self.unseen = wait.then(|| t.intent_rev());
        }
        let bare = peer.is_some_and(|p| p.allowed_ips.is_empty());
        if bare {
            crate::log::warn(format_args!("туннель {}: пир без сетей — применяю запись заново", self.id));
            self.set_stale(true).await;
        }
        bare
    }

    /// Применить запись целиком. Это попытка: отказ — причина и W, шаг он не держит.
    pub(super) async fn reapplied(&mut self, t: &Tunnel) -> bool {
        match self.reapply(t).await {
            Ok(()) => true,
            Err(r) => {
                crate::log::warn(format_args!("туннель {}: запись не применена заново: {r}", self.id));
                self.set_reason(Some(r));
                false
            }
        }
    }

    /// Полное применение записи (`stale`): всё из хранилища, без прежней записи. Применено —
    /// `stale` снят.
    async fn reapply(&mut self, t: &Tunnel) -> Result<(), Reason> {
        let r = match t.backend() {
            // kernel: в NDMS только описание и маршрут по умолчанию; конфигурацию устройства
            // у поднятого применит приём (`syncconf`) шага, у лежащего — старт.
            Backend::Kernel => match t.link() {
                None => Ok(()),
                Some(l) => match self.kernel_own(t, l).await {
                    Ok((own, up)) => self.kernel_record(t, &own, up, true, true).await,
                    Err(e) => Err(e),
                },
            },
            Backend::NativeWg => {
                let r = native::reapply(&self.w, &self.id, self.known_endpoint(t).await).await;
                self.stepped(r.sent, t);
                r.result
            }
        };
        if r.is_ok() {
            self.set_stale(false).await;
        }
        r
    }
}
