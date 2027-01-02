//! Правка nativewg. Интерфейс, пир и WAN меняются целиком или никак (R092): роутер отверг — ему возвращается
//! прежнее, туннель работает на нём, а запись ждёт повтора с причиной отказа. Прежнее записано вместе с
//! правкой (`owned.working`). Поводы повтора — таблица причин, как у ждущей правки kernel.

use super::*;

impl Task {
    /// Запись, которую держит роутер: различия правки — с ней, а не с прежней из события. Пока `Edited`
    /// стояло в очереди, эту правку могло поставить полное применение или соседнее `Edited` — `peer no`
    /// снятому ключу ушёл бы впустую. У первой правки это сама прежняя запись, и имя у неё верное.
    fn base(&self, old: &Tunnel, t: &Tunnel) -> Tunnel {
        let known = self.applied.clone().or_else(|| old.on_router().map(|o| t.on_router().unwrap_or(o)));
        known.unwrap_or_else(|| old.clone())
    }

    /// Правка одного имени: запись NDMS — она и есть конфигурация nativewg, правится и у
    /// выключенного. `confirm` → `prove` — внутри `apply_edit`, до первой команды (ревью I4).
    pub(super) async fn native_edit(&mut self, old: &Tunnel, t: &Tunnel) -> Result<(), Reason> {
        let from = self.base(old, t);
        let known = self.known_endpoint(t).await;
        let r = self.send(&from, t, known, false).await;
        self.put(&from, t, r).await.result
    }

    /// Правка `from` → `t` — роутеру.
    async fn send(&self, from: &Tunnel, t: &Tunnel, known: Option<SocketAddr>, again: bool) -> Report<Option<SocketAddr>> {
        let tg = self.exit_of(t).await;
        native::apply_edit(&self.w, &self.id, from, t, known, tg.as_ref().and_then(Target::wan), again).await
    }

    /// Путь записи `t` по карте; неизвестен — правку он не держит.
    async fn exit_of(&self, t: &Tunnel) -> Option<Target> {
        let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.ok()?;
        self.target(t, &map).ok()
    }

    /// Итог постановки `t` вместо `from`.
    async fn put(&mut self, from: &Tunnel, t: &Tunnel, r: Report<Option<SocketAddr>>) -> Report<()> {
        self.stepped(r.sent, t);
        if let Ok(ep) = r.result {
            if t.wan() != from.wan() {
                self.bound = via_of(&self.w.store.get(), t).ok().flatten();
            }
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

    /// Смена интерфейса, пира или WAN — по правке и по поводу повтора (`again`) отвергнутой. `None` — менять
    /// нечего либо записи на роутере нет: обычный шаг. `Some(false)` — не применена: причина показана,
    /// событие поднятого туннеля разобрано.
    pub(super) async fn swap(&mut self, ev: &Event, t: &Tunnel, again: bool) -> Option<bool> {
        // `first` — роутеру эта правка ещё не уходила.
        let (from, first) = match ev {
            _ if t.backend() == Backend::Kernel => return None,
            // Запись вернули к прежнему серверу (`on_router` есть у прежней) — ожидание снимается здесь же.
            Event::Edited(old) if t.on_router().is_some() || old.on_router().is_some() => {
                (self.base(old, t), old.on_router().is_none() && self.refusal.is_none())
            }
            // У выключенного — тоже: включат и в веб-морде. Но пока он не погашен, раньше правки — «Стоп».
            _ if again && t.on_router().is_some() && (t.enabled() || self.raised(t).await == Some(false)) => (self.base(t, t), false),
            _ => return None,
        };
        // Одно на смену и возврат: между ними пир стоит без сетей.
        let _hold = self.w.ndms.saver().hold_for_edit().await;
        let was = self.old_endpoint(&from, t).await;
        let ready = if self.leads_nowhere(t).await { Err(Reason::ParentGone) } else { self.relay_ready(ev, &from, t).await };
        let (r, ip) = match ready {
            Ok(ip) => (self.send(&from, t, was, !first).await, ip),
            Err(e) => (Report { result: Err(e), sent: Sent::default() }, None),
        };
        let r = self.put(&from, t, r).await;
        let refused = match r.result {
            Ok(()) => {
                // Запись могли сменить, пока шёл повтор: тогда прежняя для неё — эта.
                let now = t.config();
                self.save("ожидание правки не снято", move |d, id| record::set_working(d, id, Some(now))).await;
                if self.refusal.take().is_some() {
                    self.set_reason(None);
                }
                self.relay_edited(t, ip).await;
                return Some(true);
            }
            Err(Reason::RemovedExternally) => return None,
            Err(e) => e,
        };
        let (mut shown, mut retry) = (refused.clone(), refused);
        // Не ушло ничего (DNS, чужая запись) — прежний на месте. Нет ответа — возврат: он верен, что бы
        // роутер ни успел применить.
        if r.sent.any || t.stale() {
            let Some(back) = self.w.store.get().tunnels.get(&self.id).map(|t| t.with(&from.config())) else { return Some(false) };
            let tg = self.exit_of(&back).await;
            let r = native::restore(&self.w, &self.id, t, &back, was, tg.as_ref().and_then(Target::wan)).await;
            let mut done = self.put(t, &back, r).await.result;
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
        if let Ok(map) = self.labelled(&now, self.w.ndms.ifaces().snapshot(Duration::MAX).await).await
            && admin_up(&now, now.link().and_then(|l| map.get(l.ndms())), &self.dev(&now))
        {
            self.running(ev, &now, &map).await;
        }
        Some(false)
    }

    /// Адрес прежнего сервера. Из устройства — только если пир там прежний: прерванная правка с тем же
    /// ключом могла уже поставить ему адрес нового сервера.
    async fn old_endpoint(&self, from: &Tunnel, t: &Tunnel) -> Option<SocketAddr> {
        let (p, now) = (from.peer(), t.peer());
        if t.stale() && p.public_key == now.public_key && from.peer_endpoint() != t.peer_endpoint() {
            return self.remembered_endpoint(from);
        }
        self.known_endpoint(from).await
    }
}
