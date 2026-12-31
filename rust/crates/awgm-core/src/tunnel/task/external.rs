//! Переключатель не от нас, `Settle` и снос интерфейса.

use super::*;

impl Task {
    /// Р5: поднят не нами при намерении «выключен» — не трогаем, и полным применением тоже
    /// (`stale` остаётся). Карта не прочитана — тоже не трогаем.
    pub(super) async fn external(&self, t: &Tunnel) -> bool {
        !t.enabled() && t.link().is_some() && self.conf_up(t).await.unwrap_or(true)
    }

    /// Поднята ли запись, по карте; `None` — записи нет в `link` или карта не прочитана.
    pub(super) async fn conf_up(&self, t: &Tunnel) -> Option<bool> {
        let l = t.link()?;
        let map = self.w.ndms.ifaces().snapshot(Duration::MAX).await.ok()?;
        Some(map.get(l.ndms()).is_some_and(|i| i.conf == "running"))
    }

    /// Своё окно идёт, а хука нашей команды `up` ещё нет. После окна верят увиденному: хук мог потеряться.
    pub(super) fn awaits(&self, up: bool) -> bool {
        self.busy() && self.window.unconfirmed_up() == Some(up)
    }

    /// То же, но хук нашего `down` ещё в пути: карта от него отстаёт.
    pub(super) async fn raised(&self, t: &Tunnel) -> Option<bool> {
        if self.awaits(false) { Some(false) } else { self.conf_up(t).await }
    }

    /// Хук слоя `conf` своего интерфейса — в автомат окна.
    pub(super) fn conf_hook(&mut self, h: &Hook, t: &Tunnel) {
        let own = t.link().is_some_and(|l| l.ndms() == h.id);
        if h.kind != HookKind::IfLayerChanged || h.layer != "conf" || !own {
            return;
        }
        let running = h.level == "running";
        let verdict = self.window.conf_hook(running, t.enabled(), Instant::now());
        self.show_unconfirmed();
        match verdict {
            // Встречный хук (строки 6–7) — факт, по которому решится выключение не нами.
            HookVerdict::Absorbed if !running => self.rev = t.intent_rev(),
            HookVerdict::Nothing | HookVerdict::Absorbed => {}
            HookVerdict::Confirmed => self.applied(running),
            // Встречный хук вне окна (выключение или подъём) — факт для пробы.
            HookVerdict::SettleAfter(d, g) => {
                self.restarting = false;
                self.rev = t.intent_rev();
                self.settle_at = Some((Instant::now() + d, g));
                self.settle_by_hooks = true;
            }
        }
    }

    /// Р5: поднятый не нами при намерении «выключен» без доказательства — хука `conf running`
    /// (старт ядра: spool пропущенного не хранит; подъём, найденный только пробой) — одна W,
    /// ни команд, ни правки намерения. Доказанный — `external_enable`.
    pub(super) fn external_up(&self, ndms: &str) {
        crate::log::warn(format_args!("туннель {}: интерфейс {ndms} поднят не нами, намерение «выключен» не меняется", self.id));
    }

    /// Проба своего интерфейса на поколение окна. Встречный хук — по карте, которую ведут
    /// хуки: решает, не пришёл ли за `CONF_SETTLE` хук обратно (решение владельца 21.12;
    /// цена — потерянный встречный хук даёт неверное намерение, хуки идут через spool).
    /// Конец своего окна — свежий список (rci B12), и только пока наша `up`/`down` не
    /// подтверждена хуком (П2): подтверждённой проверять нечего.
    pub(super) async fn settle(&mut self, g: u64, t: &Tunnel) {
        if self.window.stale(g) {
            return;
        }
        // Записи нет (или `link` уже снят) — пробы нет вовсе: снос не нами разбирает B21, и
        // строка 2 не должна затирать его причину (ревью I2).
        let Some(ndms) = t.link().map(|l| l.ndms().to_owned()) else { return };
        let read = if self.settle_by_hooks {
            // Карта хуков; список — только если она грязная (хук существования) или ещё не
            // снята.
            self.w.ndms.ifaces().snapshot(Duration::MAX).await.map(|m| m.get(&ndms).cloned())
        } else if self.window.unconfirmed().is_some() {
            self.w.ndms.ifaces().confirm(&ndms).await
        } else {
            return self.say_up(t);
        };
        let probe = match read {
            Ok(Some(i)) => Some(i.conf == "running"),
            Ok(None) => return,
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: проба {ndms} не удалась: {e}", self.id));
                None
            }
        };
        let enabled = t.enabled();
        let settled = self.window.settle(g, enabled, probe);
        self.show_unconfirmed();
        match settled {
            Settled::Stale | Settled::Unknown | Settled::Own | Settled::Seen => {}
            Settled::Agreed => {
                self.applied(enabled);
                self.say_up(t);
            }
            // Намерение прежнее (ревью C2); повтор — по таблице причин.
            Settled::NotApplied => {
                let what = if enabled { "интерфейс не поднялся" } else { "интерфейс не остановился" };
                self.set_reason(Some(Reason::Ndms(what.into())));
            }
            Settled::ExternalDown => self.external_down(&ndms).await,
            Settled::ExternalEnable => self.external_enable(&ndms).await,
            Settled::ExternalUp => self.external_up(&ndms),
        }
    }

    /// Включён не нами (решение владельца 21.12, пересмотр Р5; Go `decide.go` #183): намерение
    /// «включён», затем приём — своё (маршрут, DNS, `syncconf`) без второго `up`. У kernel
    /// над `tun` (после нашего «Стоп») приёма нет: устройство amneziawg ставится холодным
    /// стартом, а он по B9 гасит и поднимает запись.
    async fn external_enable(&mut self, ndms: &str) {
        if !self.enabled_outside(ndms).await {
            return;
        }
        let Some(t) = self.w.store.get().tunnels.get(&self.id).cloned() else { return };
        let map = match self.w.ndms.ifaces().snapshot(Duration::MAX).await {
            Ok(m) => m,
            Err(e) => return self.set_reason(Some(Reason::Ndms(e.to_string()))),
        };
        // Карта (её ведут хуки) уже `disabled`: выключили после пробы — команд нет, решит
        // более новый хук (Р25), иначе приём послал бы `up:true` (ре-ревью).
        if t.link().and_then(|l| map.get(l.ndms())).is_some_and(|i| i.conf != "running") {
            return;
        }
        self.adopt_external(t, &map).await;
    }

    /// Включение не нами — в намерение; записано ли.
    pub(super) async fn enabled_outside(&self, ndms: &str) -> bool {
        let (id, rev) = (self.id.clone(), self.rev);
        match self.w.store.update(move |d| record::enable_external(d, &id, rev)).await {
            // Намерение сменили после факта (или уже включено) — их решение сильнее (I3).
            Ok(Changed::Unchanged) => false,
            Ok(Changed::Written) => {
                crate::log::info(format_args!("туннель {}: интерфейс {ndms} включён не нами — намерение «включён»", self.id));
                true
            }
            Err(e) => {
                crate::log::warn(format_args!("туннель {}: намерение «включён» не записано: {e}", self.id));
                false
            }
        }
    }

    /// Р25: выключен не нами — намерение «выключен», команд нет (у kernel устройство,
    /// маршрут и DNS остаются до явного «Стоп»/«Старт»/удаления).
    async fn external_down(&mut self, ndms: &str) {
        let (id, rev) = (self.id.clone(), self.rev);
        match self.w.store.update(move |d| record::disable_external(d, &id, rev)).await {
            // Намерение сменили после факта (или уже выключено) — их решение сильнее (I3).
            Ok(Changed::Unchanged) => {}
            Ok(Changed::Written) => {
                crate::log::info(format_args!("туннель {}: интерфейс {ndms} выключен не нами — намерение «выключен»", self.id));
                // Отступление от брифа: причина старта при выключенном намерении — не ошибка,
                // а её повтор по таблице послал бы «Стоп» с командами (Р25: команд нет).
                self.set_reason(None);
            }
            // Повторов нет (таймера нет): намерение остаётся «включён». Встречный хук автомат
            // уже израсходовал — это выключение заново не разбирается; разберётся только
            // следующее (новый хук `conf disabled`, строки 6–7) или действие пользователя.
            Err(e) => crate::log::warn(format_args!("туннель {}: намерение «выключен» не записано: {e}", self.id)),
        }
    }

    /// B21: свой интерфейс снесён не нами — свежая проверка; записи нет → своё (маршрут,
    /// серверы имён, живое устройство kernel) убирает бэкенд, затем `link` снят; причина
    /// `RemovedExternally`, пересоздания нет, намерение прежнее. Список не прочитан — ничего.
    pub(super) async fn destroyed(&mut self, t: &Tunnel, ndms: &str) {
        let Ok(None) = self.w.ndms.ifaces().confirm(ndms).await else { return };
        self.forget(t, ndms).await;
    }

    /// Записи `ndms` нет (проверено свежим списком): своё убирается, `link` снят, причина
    /// `RemovedExternally`.
    pub(super) async fn forget(&mut self, t: &Tunnel, ndms: &str) {
        let r = match t.backend() {
            Backend::Kernel => kernel::forget_link(&self.w, &self.id, ndms).await,
            Backend::NativeWg => native::forget_link(&self.w, &self.id, ndms).await,
        };
        self.stepped(r.sent, t);
        // Уборка не прошла — `link` на месте, остаток снимет следующий `stop`.
        self.set_reason(Some(r.result.err().unwrap_or(Reason::RemovedExternally)));
    }
}
