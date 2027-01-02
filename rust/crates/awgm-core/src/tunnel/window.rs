//! Своё окно задачи туннеля и переключатель не от нас (задача 13): чистый автомат без
//! ввода-вывода. Задача сообщает ему отчёты шагов, хуки `conf` своего интерфейса и итог
//! пробы в конце окна, а сама только исполняет вердикты.
//!
//! `cmd` — последняя наша команда `up`/`down`, которая могла примениться (`Sent::updown`).
//! **Подтверждена** — её уровень пришёл хуком `conf` или показан пробой. **Ушла** — после
//! подтверждения хук `conf` против намерения: интерфейс покинул заданное командой состояние.
//! «В силе» — есть и не ушла. Без `cmd`: **встречный хук** — `conf disabled` при включённом
//! намерении; **встречный подъём** — хук `conf running` при выключенном, кроме эха нашего
//! неподтверждённого `down`; **W выдана** — подъём не нами уже отмечен в журнале.
//!
//! Включение не нами (решения владельца 21.12 (а) и (б), пересмотр Р5; Go `decide.go`
//! #183) — симметрично Р25, доказательство — хук NDMS `conf running`: встречный подъём и
//! проба через `CONF_SETTLE` всё ещё `running` → намерение «включён». Подъём, найденный
//! только пробой, без хука — не доказательство: W и `external`.
//!
//! Своё окно — только ожидание подтверждения нашей `up`/`down` (стенд 21.12 08:41, решение
//! владельца): до подтверждения встречный хук — запоздавшее прежнее состояние, решит проба
//! в конце окна; после подтверждения любой хук `conf` в любую сторону — факт не от нас
//! (Р25 / включение не нами, проба через `CONF_SETTLE`). Подавления после подтверждения
//! нет: F1023 у NDMS не доказан.

use std::time::Duration;

use tokio::time::Instant;

use super::task::OWN_WINDOW;
use super::world::Sent;

/// Пауза от встречного хука `conf` вне своего окна до пробы: NDMS после `conf disabled`
/// сам поднимает интерфейс обратно (B20, стенд: строки 23 → 27 захвата — 3 с); та же
/// пауза — и для встречного подъёма (решение владельца 21.12).
pub const CONF_SETTLE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cmd {
    up: bool,
    confirmed: bool,
    gone: bool,
}

#[derive(Debug, Default)]
pub struct Window {
    generation: u64,
    until: Option<Instant>,
    cmd: Option<Cmd>,
    counter: bool,
    counter_up: bool,
    warned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookVerdict {
    Nothing,
    /// Хук подтвердил нашу команду впервые.
    Confirmed,
    /// Решит проба в конце окна.
    Absorbed,
    /// Проба через срок с этим поколением.
    SettleAfter(Duration, u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    Stale,
    Agreed,
    /// Интерфейс в состоянии нашей команды против намерения (`Suspend`, `down` шага 3
    /// старта, отклонённый `down`) — ничего.
    Own,
    NotApplied,
    ExternalDown,
    /// Встречный подъём устоял — намерение «включён».
    ExternalEnable,
    ExternalUp,
    /// Подъём не нами уже отмечен.
    Seen,
    /// Проба не удалась, фактов нет.
    Unknown,
}

impl Window {
    /// Отчёт шага. Ушла хоть одна команда — окно с этого момента и новое поколение: `Settle`
    /// заказывается в конце каждого окна (ревью T2: выключение не нами после `syncconf`
    /// иначе поглотилось бы и не было бы разобрано).
    pub fn stepped(&mut self, sent: Sent, now: Instant) -> Option<u64> {
        if !sent.any {
            return None;
        }
        self.until = Some(now + OWN_WINDOW);
        if let Some(up) = sent.updown {
            self.cmd = Some(Cmd { up, confirmed: false, gone: false });
            // Наш `up`/`down` после встречного хука — решение пользователя сильнее.
            self.counter = false;
            self.counter_up = false;
        }
        Some(self.next())
    }

    /// Конец окна неподтверждённой команды в силе.
    pub fn unconfirmed(&self) -> Option<Instant> {
        self.cmd.filter(|c| !c.confirmed && !c.gone).and(self.until)
    }

    /// Направление неподтверждённой команды (`unconfirmed`).
    pub fn unconfirmed_up(&self) -> Option<bool> {
        self.unconfirmed().and(self.cmd).map(|c| c.up)
    }

    /// Встречный подъём ждёт пробы — наблюдение показывает `starting` (решение 21.12 (б)).
    pub fn raising(&self) -> bool {
        self.counter_up
    }

    /// Встречное выключение ещё не решено.
    pub fn falling(&self) -> bool {
        self.counter
    }

    pub fn busy(&self, now: Instant) -> bool {
        self.until.is_some_and(|u| now < u)
    }

    /// Поколение уже не последнее — проба не нужна.
    pub fn stale(&self, generation: u64) -> bool {
        generation != self.generation
    }

    fn next(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    /// `cmd` в силе с этим направлением.
    fn in_force(&mut self, up: bool) -> Option<&mut Cmd> {
        self.cmd.as_mut().filter(|c| !c.gone && c.up == up)
    }

    /// Уровень `conf` увиден (хуком или пробой).
    fn level(&mut self, running: bool) {
        if running {
            self.counter = false;
        } else {
            self.counter_up = false;
            self.warned = false;
        }
    }

    /// Хук слоя `conf` своего интерфейса.
    pub fn conf_hook(&mut self, running: bool, enabled: bool, now: Instant) -> HookVerdict {
        // 1. Эхо нашей команды — подтверждение независимо от намерения (`Suspend`, `down`
        // шага 3 старта).
        if let Some(c) = self.in_force(running) {
            let first = !c.confirmed;
            c.confirmed = true;
            self.level(running);
            return if first { HookVerdict::Confirmed } else { HookVerdict::Nothing };
        }
        let busy = self.busy(now);
        // 2. Вне своего окна подтверждённая команда в другую сторону сменена не нами: её эха больше не
        // ждём. В окне это может быть запоздалый хук нашей же прежней команды (две правки подряд). Цена:
        // включили и снова выключили из веб-морды в первые `OWN_WINDOW` после нашего `down` — выключение
        // примется за эхо.
        if running == enabled {
            if let Some(c) = self.cmd.as_mut().filter(|c| c.confirmed && !busy) {
                c.gone = true;
            }
            self.level(running);
            return HookVerdict::Nothing;
        }
        if running {
            match &mut self.cmd {
                // 4. Запоздалый хук прежнего подъёма — решит проба.
                Some(c) if !c.confirmed && busy => return HookVerdict::Absorbed,
                // 5.
                Some(c) if !c.confirmed => {
                    c.confirmed = true;
                    c.gone = true;
                }
                // 3.
                Some(c) => c.gone = true,
                None => {}
            }
            // Встречный подъём (решение владельца 21.12 (б)): решит проба через срок.
            self.counter_up = true;
            return HookVerdict::SettleAfter(CONF_SETTLE, self.next());
        }
        // 6–7. Выключен при включённом намерении.
        self.counter = true;
        if let Some(c) = self.cmd.as_mut().filter(|c| c.confirmed) {
            c.gone = true;
        }
        if busy && self.cmd.is_some_and(|c| !c.confirmed) {
            // Наш `up` ещё не подтверждён (B20) — решит проба в конце окна.
            HookVerdict::Absorbed
        } else {
            HookVerdict::SettleAfter(CONF_SETTLE, self.next())
        }
    }

    /// Проба `conf == running` своего интерфейса (`None` — не удалась) на поколение.
    pub fn settle(&mut self, generation: u64, enabled: bool, probe: Option<bool>) -> Settled {
        // 1.
        if self.stale(generation) {
            return Settled::Stale;
        }
        // Встречный подъём расходуется любой пробой: не устоял или проба не удалась — не
        // доказательство (иначе `starting` висел бы до следующей пробы).
        let raised = std::mem::take(&mut self.counter_up);
        let settled = self.cmd.is_none_or(|c| c.confirmed);
        let Some(running) = probe else {
            // 2. «Грань в силе» (B20): встречный хук без пробы.
            if enabled && self.counter && settled {
                return self.external_down();
            }
            // 3.
            return Settled::Unknown;
        };
        // 4. Хук подтверждения мог потеряться.
        if running == enabled {
            if let Some(c) = self.in_force(running) {
                c.confirmed = true;
            }
            self.level(running);
            return Settled::Agreed;
        }
        // 5.
        if let Some(c) = self.in_force(running) {
            c.confirmed = true;
            return Settled::Own;
        }
        // 7, 9: неподтверждённая команда в сторону намерения не применилась (B12).
        if !settled {
            return Settled::NotApplied;
        }
        if enabled {
            // 6. Отступление от брифа: без `cmd` и без встречного хука выключенный интерфейс
            // ничем не доказывает выключение не нами — так выглядит и старт, отказавший до
            // `up` (после рестарта ядра `cmd` нет). Иначе отказ старта снимал бы намерение.
            if self.cmd.is_none() && !self.counter {
                return Settled::Unknown;
            }
            return self.external_down();
        }
        // 8.
        self.cmd = None;
        if raised {
            return Settled::ExternalEnable;
        }
        let first = !self.warned;
        self.warned = true;
        if first { Settled::ExternalUp } else { Settled::Seen }
    }

    fn external_down(&mut self) -> Settled {
        self.cmd = None;
        // Отступление от брифа: встречный хук израсходован — иначе после повторного
        // включения отказ старта до `up` снова дал бы `ExternalDown` по старому хуку.
        self.counter = false;
        Settled::ExternalDown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPDOWN: [Option<bool>; 3] = [None, Some(true), Some(false)];

    /// Все состояния памяти: `cmd` (нет / `up` / `down`) × подтверждена × ушла (только у
    /// подтверждённой) × встречный хук × встречный подъём × W выдана.
    fn states() -> Vec<(Option<Cmd>, bool, bool, bool)> {
        let mut cmds = vec![None];
        for up in [true, false] {
            for (confirmed, gone) in [(false, false), (true, false), (true, true)] {
                cmds.push(Some(Cmd { up, confirmed, gone }));
            }
        }
        let mut out = Vec::new();
        for cmd in cmds {
            for counter in [false, true] {
                for counter_up in [false, true] {
                    for warned in [false, true] {
                        out.push((cmd, counter, counter_up, warned));
                    }
                }
            }
        }
        out
    }

    fn window(cmd: Option<Cmd>, counter: bool, counter_up: bool, warned: bool, busy: bool, now: Instant) -> Window {
        let until = if busy { now + Duration::from_secs(1) } else { now - Duration::from_secs(1) };
        Window { generation: 7, until: Some(until), cmd, counter, counter_up, warned }
    }

    /// Номер строки таблицы `conf_hook` брифа — по её условиям, сверху вниз.
    fn hook_row(cmd: Option<Cmd>, running: bool, enabled: bool, busy: bool) -> u8 {
        let in_force = cmd.filter(|c| !c.gone);
        match () {
            () if in_force.is_some_and(|c| c.up == running) => 1,
            () if running == enabled => 2,
            () if running && cmd.is_none_or(|c| c.confirmed) => 3,
            () if running && busy => 4,
            () if running => 5,
            () if busy && cmd.is_some_and(|c| !c.confirmed) => 6,
            () => 7,
        }
    }

    /// Номер строки таблицы `settle` (с отступлением в строке 6: `cmd` нет и нет
    /// встречного хука — `Unknown`, строка «6u»).
    fn settle_row(cmd: Option<Cmd>, counter: bool, counter_up: bool, enabled: bool, probe: Option<bool>) -> &'static str {
        let in_force = cmd.filter(|c| !c.gone);
        let settled = cmd.is_none_or(|c| c.confirmed);
        match probe {
            None if enabled && counter && settled => "2",
            None => "3",
            Some(p) if p == enabled => "4",
            Some(p) if in_force.is_some_and(|c| c.up == p) => "5",
            Some(_) if enabled && !settled => "7",
            Some(_) if enabled && cmd.is_none() && !counter => "6u",
            Some(_) if enabled => "6",
            Some(_) if settled && counter_up => "8e",
            Some(_) if settled => "8",
            Some(_) => "9",
        }
    }

    // Полный перебор (бриф): вердикт и память — по номеру строки. Мутация любой клетки
    // автомата → красный; непокрытое сочетание — паника оракула (`unreachable!`).
    #[test]
    fn tunnels_window_truth_table() {
        let now = Instant::now();
        let mut rows_hook = std::collections::BTreeSet::new();
        let mut rows_settle = std::collections::BTreeSet::new();
        for (cmd, counter, counter_up, warned) in states() {
            for enabled in [false, true] {
                for busy in [false, true] {
                    for running in [false, true] {
                        let mut w = window(cmd, counter, counter_up, warned, busy, now);
                        let v = w.conf_hook(running, enabled, now);
                        let row = hook_row(cmd, running, enabled, busy);
                        rows_hook.insert(row);
                        let ctx = format!("hook row {row}: {cmd:?} counter={counter} counter_up={counter_up} warned={warned} en={enabled} busy={busy} run={running}");
                        // Память после строки.
                        let mut c = cmd;
                        let (mut ctr, mut ctr_up, mut wrn) = (counter, counter_up, warned);
                        let seen = |ctr: &mut bool, ctr_up: &mut bool, wrn: &mut bool| {
                            if running {
                                *ctr = false;
                            } else {
                                *ctr_up = false;
                                *wrn = false;
                            }
                        };
                        // Подъём (строки 3, 5) — встречный, в окне и вне его: проба через срок.
                        let raised = |_: &mut bool, ctr_up: &mut bool| {
                            *ctr_up = true;
                            HookVerdict::SettleAfter(CONF_SETTLE, 8)
                        };
                        let want = match row {
                            1 => {
                                let first = !cmd.unwrap().confirmed;
                                c.as_mut().unwrap().confirmed = true;
                                seen(&mut ctr, &mut ctr_up, &mut wrn);
                                if first { HookVerdict::Confirmed } else { HookVerdict::Nothing }
                            }
                            2 => {
                                if let Some(c) = c.as_mut().filter(|c| c.confirmed && !busy) {
                                    c.gone = true;
                                }
                                seen(&mut ctr, &mut ctr_up, &mut wrn);
                                HookVerdict::Nothing
                            }
                            3 => {
                                if let Some(c) = c.as_mut() {
                                    c.gone = true;
                                }
                                raised(&mut wrn, &mut ctr_up)
                            }
                            4 => HookVerdict::Absorbed,
                            5 => {
                                let c = c.as_mut().unwrap();
                                c.confirmed = true;
                                c.gone = true;
                                raised(&mut wrn, &mut ctr_up)
                            }
                            6 | 7 => {
                                ctr = true;
                                if let Some(c) = c.as_mut().filter(|c| c.confirmed) {
                                    c.gone = true;
                                }
                                if row == 6 { HookVerdict::Absorbed } else { HookVerdict::SettleAfter(CONF_SETTLE, 8) }
                            }
                            _ => unreachable!("{ctx}"),
                        };
                        assert_eq!(v, want, "{ctx}");
                        assert_eq!((w.cmd, w.counter, w.counter_up, w.warned), (c, ctr, ctr_up, wrn), "{ctx}");
                        let next = matches!(row, 3 | 5 | 7);
                        assert_eq!(w.generation, if next { 8 } else { 7 }, "{ctx}");
                    }
                    for probe in [None, Some(false), Some(true)] {
                        // Окно на пробу не влияет.
                        let mut w = window(cmd, counter, counter_up, warned, busy, now);
                        assert_eq!(w.settle(6, enabled, probe), Settled::Stale);
                        assert_eq!((w.cmd, w.counter, w.counter_up, w.warned), (cmd, counter, counter_up, warned));
                        let v = w.settle(7, enabled, probe);
                        let row = settle_row(cmd, counter, counter_up, enabled, probe);
                        rows_settle.insert(row);
                        let ctx = format!("settle row {row}: {cmd:?} counter={counter} counter_up={counter_up} warned={warned} en={enabled} probe={probe:?}");
                        // Встречный подъём расходуется любой не устаревшей пробой.
                        let (mut c, mut ctr, ctr_up, mut wrn) = (cmd, counter, false, warned);
                        let want = match row {
                            "2" | "6" => {
                                c = None;
                                ctr = false;
                                Settled::ExternalDown
                            }
                            "3" | "6u" => Settled::Unknown,
                            "4" => {
                                let p = probe.unwrap();
                                if let Some(c) = c.as_mut().filter(|c| !c.gone && c.up == p) {
                                    c.confirmed = true;
                                }
                                if p {
                                    ctr = false;
                                } else {
                                    wrn = false;
                                }
                                Settled::Agreed
                            }
                            "5" => {
                                c.as_mut().unwrap().confirmed = true;
                                Settled::Own
                            }
                            "7" | "9" => Settled::NotApplied,
                            "8e" => {
                                c = None;
                                Settled::ExternalEnable
                            }
                            "8" => {
                                c = None;
                                wrn = true;
                                if warned { Settled::Seen } else { Settled::ExternalUp }
                            }
                            _ => unreachable!("{ctx}"),
                        };
                        assert_eq!(v, want, "{ctx}");
                        assert_eq!((w.cmd, w.counter, w.counter_up, w.warned), (c, ctr, ctr_up, wrn), "{ctx}");
                    }
                }
            }
        }
        // Каждая строка таблиц достижима.
        assert_eq!(rows_hook.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(rows_settle.into_iter().collect::<Vec<_>>(), ["2", "3", "4", "5", "6", "6u", "7", "8", "8e", "9"]);
    }

    // `stepped`: окно и поколение — на каждый шаг с командами; `cmd` — только по `updown`.
    #[test]
    fn tunnels_window_stepped() {
        let now = Instant::now();
        for updown in UPDOWN {
            let mut w = Window { counter: true, counter_up: true, ..Window::default() };
            assert_eq!(w.stepped(Sent { any: false, updown, lost: false, mtu: false }, now), None);
            assert!(!w.busy(now) && w.counter && w.counter_up);
            assert_eq!(w.stepped(Sent { any: true, updown, lost: false, mtu: false }, now), Some(1));
            assert!(w.busy(now) && !w.busy(now + OWN_WINDOW));
            assert_eq!(w.cmd, updown.map(|up| Cmd { up, confirmed: false, gone: false }));
            assert_eq!((w.counter, w.counter_up), (updown.is_none(), updown.is_none()));
            assert_eq!(w.stepped(Sent { any: true, updown: None, lost: false, mtu: false }, now), Some(2));
            assert!(w.stale(1) && !w.stale(2));
        }
    }
}
