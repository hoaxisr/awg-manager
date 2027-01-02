//! Память задачи и запись: причина, применённое, `stale`, сохранение в core.json.

use super::*;

impl Task {
    pub(super) fn busy(&self) -> bool {
        self.window.busy(Instant::now())
    }

    /// Отчёт шага: ушла хоть одна команда — своё окно с этого момента и проба в его конце.
    pub(super) fn stepped(&mut self, sent: Sent, t: &Tunnel) {
        let now = Instant::now();
        self.prebound &= !sent.any;
        if let Some(g) = self.window.stepped(sent, now) {
            self.rev = t.intent_rev();
            self.settle_at = Some((now + OWN_WINDOW, g));
            self.settle_by_hooks = false;
        }
        if sent.mtu {
            // Само по себе это не перемена туннеля: сообщать не о чем.
            self.change_mem(|m| {
                m.mtu_sent = Some(now);
                false
            });
        }
        self.show_unconfirmed();
    }

    /// Запись памяти: `f` отвечает, изменила ли она что-нибудь; изменила — `tunnel.changed`
    /// (П2). Других путей записи `mem` нет.
    pub(super) fn change_mem(&mut self, f: impl FnOnce(&mut Mem) -> bool) {
        if self.mem.send_if_modified(f) {
            let _ = self.notify.send(Notice::Changed(self.id.clone()));
        }
    }

    /// Туннель поднят, как видит его задача в конце окна: хук об этом мог потеряться либо прийти раньше, чем
    /// устройство приняло маршрут ребёнка (B18). Кому подъём не нужен, ничего не шлёт.
    pub(super) fn say_up(&self, t: &Tunnel) {
        if t.enabled() {
            let _ = self.notify.send(Notice::Up(self.id.clone()));
        }
    }

    /// `was` — запись до события: своего маршрута, что был в ней, больше нет — сказать тем, кому он мешал.
    pub(super) fn route_freed(&self, was: &Tunnel) {
        let Some(old) = was.endpoint_route() else { return };
        let snap = self.w.store.get();
        let now = snap.tunnels.get(&self.id).and_then(Tunnel::endpoint_route);
        if now.is_none_or(|n| (n.ip, &n.dev) != (old.ip, &old.dev)) {
            let _ = self.notify.send(Notice::RouteFreed(self.id.clone()));
        }
    }

    /// Неподтверждённая наша команда — в память для наблюдения (приёмка задачи 17).
    pub(super) fn show_unconfirmed(&mut self) {
        let (u, raising) = (self.window.unconfirmed(), self.window.raising());
        self.change_mem(|m| {
            let changed = m.unconfirmed != u || m.raising != raising;
            m.unconfirmed = u;
            m.raising = raising;
            changed
        });
    }

    /// Причина — отказ шага с отчётом `sent`: обрыв самой команды `up`/`down` помечается.
    pub(super) fn step_failed(&mut self, r: Option<Reason>, sent: Sent) {
        let on_cmd = if matches!(r, Some(Reason::Ndms(_))) && sent.lost { sent.updown } else { None };
        self.set_reason(r);
        self.on_cmd = on_cmd;
    }

    /// Команда `up` (`true`) / `down` (`false`) применилась: её обрыв — не причина.
    pub(super) fn applied(&mut self, up: bool) {
        if self.on_cmd == Some(up) {
            self.set_reason(None);
        }
    }

    pub(super) fn set_reason(&mut self, r: Option<Reason>) {
        self.on_cmd = None;
        self.before_repair = None;
        if self.mem.borrow().reason != r {
            self.unproven = matches!(r, Some(Reason::Kernel(_)));
        }
        self.change_mem(|m| {
            let changed = m.reason != r;
            m.reason = r;
            changed
        });
    }

    pub(super) fn dev(&self, t: &Tunnel) -> DevKind {
        t.link().map_or(DevKind::Absent, |l| netdev::kind(&self.w.sysfs, l.kernel()))
    }

    pub(super) async fn set_stale(&self, on: bool) {
        self.save("признак «не применено» не записан", move |d, id| record::set_stale(d, id, on)).await;
    }

    /// Запись своего раздела; отказ — W `what` и `false`.
    pub(super) async fn save(&self, what: &str, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) -> bool {
        let id = self.id.clone();
        let r = self.w.store.update(move |d| f(d, &id)).await;
        r.inspect_err(|e| crate::log::warn(format_args!("туннель {}: {what}: {e}", self.id))).is_ok()
    }
}
