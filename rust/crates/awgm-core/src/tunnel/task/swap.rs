//! Правка nativewg. Сервер, ключ пира и WAN меняются целиком или никак (R092): роутер отверг — ему
//! возвращается прежнее, туннель работает на нём, а запись ждёт повтора с причиной отказа. Поводы повтора —
//! таблица причин, как у ждущей правки kernel.

use super::*;

impl Task {
    /// Запись, которую держит роутер: различия правки — с ней, а не с прежней из события. Пока `Edited`
    /// стояло в очереди, эту правку могло поставить полное применение или соседнее `Edited` — `peer no`
    /// снятому ключу дал бы отказ.
    fn base(&self, old: &Tunnel, t: &Tunnel) -> Tunnel {
        let known = self.applied.clone().or_else(|| t.on_router()).or_else(|| old.on_router());
        known.unwrap_or_else(|| old.clone())
    }

    /// Правка без смены сервера: запись NDMS — она и есть конфигурация nativewg, правится и у
    /// выключенного. `confirm` → `prove` — внутри `apply_edit`, до первой команды (ревью I4).
    pub(super) async fn native_edit(&mut self, old: &Tunnel, t: &Tunnel) -> Result<(), Reason> {
        let from = self.base(old, t);
        let known = self.known_endpoint(t).await;
        self.put(&from, t, known, false).await.result
    }

    /// `t` вместо `from`; `back` — возврат.
    async fn put(&mut self, from: &Tunnel, t: &Tunnel, known: Option<SocketAddr>, back: bool) -> Report<()> {
        self.applied = None;
        let r = if back {
            native::restore(&self.w, &self.id, from, t, known).await
        } else {
            native::apply_edit(&self.w, &self.id, from, t, known).await
        };
        self.stepped(r.sent, t);
        if let Ok(ep) = r.result {
            // Новый адрес — в память: прежний сравнивал бы перерезолв не с тем (minor).
            if let Some(ep) = ep {
                self.change_mem(|m| m.endpoint.replace(ep) != Some(ep));
            }
            if t.wan() != from.wan() && self.conf_up(t).await == Some(true) {
                self.rebound(t);
            }
            self.applied = Some(t.clone());
        }
        Report { result: r.result.map(drop), sent: r.sent }
    }

    /// Смена сервера, ключа или WAN — по правке и по поводу повтора (`again`) отвергнутой. `None` — менять
    /// нечего либо записи на роутере нет: обычный шаг. `Some(false)` — не применена: причина показана,
    /// событие поднятого туннеля разобрано.
    pub(super) async fn swap(&mut self, ev: &Event, t: &Tunnel, again: bool) -> Option<bool> {
        let from = match ev {
            _ if t.backend() == Backend::Kernel => return None,
            Event::Edited(old) => self.base(old, t),
            _ if again && t.restart_pending() => self.base(t, t),
            _ => return None,
        };
        // Запись вернули к прежнему серверу — ждать больше нечего, и причины нет.
        let waited = t.on_router().is_some() || matches!(ev, Event::Edited(old) if old.on_router().is_some());
        if !waited && !native::renews(&from, t) {
            return None;
        }
        // Одно на смену и возврат: между ними пир стоит без сетей.
        let _hold = self.w.ndms.saver().hold_for_edit().await;
        let was = self.known_endpoint(&from).await;
        let r = self.put(&from, t, was, false).await;
        let refused = match r.result {
            Ok(()) => {
                self.refusal = None;
                if waited {
                    let now = t.config();
                    self.save("ожидание правки не снято", move |d, id| record::set_working(d, id, Some(now))).await;
                    self.set_reason(None);
                }
                return Some(true);
            }
            Err(Reason::RemovedExternally) => return None,
            Err(e) => e,
        };
        // До возврата: ядро, упавшее посреди него, прежний сервер иначе не узнало бы.
        let config = from.config();
        self.save("прежний сервер не записан", move |d, id| record::set_working(d, id, Some(config))).await;
        let (mut shown, mut retry) = (refused.clone(), refused);
        // Не ушло ничего (DNS, чужая запись) — прежний на месте. Нет ответа — возврат: он верен, что бы
        // роутер ни успел применить.
        if r.sent.any || t.stale() {
            let Some(back) = self.w.store.get().tunnels.get(&self.id).map(|t| t.with(&from.config())) else { return Some(false) };
            let mut done = self.put(t, &back, was, true).await.result;
            // Остатки прошлого неудавшегося возврата — не только в различиях этой правки.
            if done.is_ok() && t.stale() {
                done = self.reapply(&back).await;
            }
            if let Err(e) = done {
                self.set_stale(true).await;
                shown = shown.and(&format!("; прежний сервер не возвращён: {e}"));
                retry = e;
            }
        }
        // Повтор по хукам приносит тот же отказ: строка одна.
        if self.mem.borrow().reason.as_ref() != Some(&shown) {
            crate::log::warn(format_args!("туннель {}: правка не применена: {shown}", self.id));
        }
        self.refusal = Some(retry);
        self.set_reason(Some(shown));
        let Some(now) = self.w.store.get().tunnels.get(&self.id).cloned() else { return Some(false) };
        if let Ok(map) = self.w.ndms.ifaces().snapshot(Duration::MAX).await
            && now.enabled()
            && admin_up(&now, now.link().and_then(|l| map.get(l.ndms())), &self.dev(&now))
        {
            self.running(ev, &now, &map).await;
        }
        Some(false)
    }
}
