//! Счёт проверок туннеля (pingcheck B6, B10–B13): автомат без ввода-вывода. Ведёт его задача туннеля,
//! итоги пробы приносит ей `probe`.

use awgm_proto::check::{CheckCause, CheckEvent, CheckProbe, CheckSettings, CheckState, TunnelCheck};
use awgm_proto::events::CoreEvent;
use awgm_proto::tunnel::AnyTunnelId;
use tokio::time::Instant;

use super::checks::{LogEntry, Transition};
use super::probe::{Outcome, effective_target};

/// Успехов подряд, чтобы выйти из `down` (B12).
const RECOVER: u32 = 2;

#[derive(Clone)]
pub struct Checker {
    id: AnyTunnelId,
    /// Номер поколения: итог пробы, начатой до смены сервера, настроек или паузы, не засчитывается (П2).
    generation: u64,
    state: CheckState,
    /// Провалов и успехов подряд.
    fails: u32,
    oks: u32,
    /// Ответов подряд дольше `maxLatencyMs`.
    slows: u32,
    /// Была их серия, а быстрого ответа после неё — нет. Туннель работает: `state` этого не знает.
    slow: bool,
    /// Последним модулям ушло `failed`. Сброс этого не касается: новый сервер отвечает — `recovered`.
    announced: bool,
    /// Сервер сменён, а засчитанной пробы ещё не было.
    changed: bool,
    /// В журнале «пауза», а «возобновлена» ещё нет.
    paused: bool,
    /// Первый провал серии — по монотонным часам: время роутера прыгает при синхронизации.
    failing_since: Option<Instant>,
    last: Option<CheckProbe>,
}

/// Итог засчитанной пробы: запись журнала и что из неё следует.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub entry: LogEntry,
    /// Действия порога и событие модулям.
    pub action: Option<CheckEvent>,
    pub state_changed: bool,
    /// В `down` ответ пробы сменился: первая удача, провал после неё, другая причина провала. Состояние то же, но
    /// о связи через туннель известно другое. Либо сменился признак `slow`.
    pub turned: bool,
}

impl Step {
    /// `tunnel.check` модулям; порога и восстановления не было — `None`.
    pub fn event(&self) -> Option<CoreEvent> {
        let LogEntry { id, cause, at, .. } = &self.entry;
        self.action.map(|state| CoreEvent::TunnelCheck { id: id.clone(), state, cause: *cause, at: Some(*at) })
    }
}

impl Checker {
    /// До первого `reset` проверка не идёт — это та же пауза, но без записи о ней.
    pub fn new(id: impl Into<AnyTunnelId>) -> Self {
        Checker {
            id: id.into(),
            generation: 0,
            state: CheckState::Paused,
            fails: 0,
            oks: 0,
            slows: 0,
            slow: false,
            announced: false,
            changed: false,
            paused: false,
            failing_since: None,
            last: None,
        }
    }

    /// Проверка начинается заново: старт, возобновление, смена сервера или настроек. Ответ — поколение
    /// новых проб.
    pub fn reset(&mut self, server_changed: bool) -> u64 {
        self.changed |= server_changed;
        self.last = None;
        self.clear(CheckState::Waiting);
        self.generation
    }

    /// Проверка остановлена в `at` (секунды Unix); `None` — уже на паузе. Номер записи ставит `Checks::push`.
    /// Прежняя проба забыта: `no_link` у паузы значит «путь не работает», а здесь туннель опущен.
    pub fn pause(&mut self, at: u64) -> Option<LogEntry> {
        let was = self.state;
        self.last = None;
        self.clear(CheckState::Paused);
        if was == CheckState::Paused {
            return None;
        }
        self.paused = true;
        Some(LogEntry { transition: Some(Transition::Paused), error: String::new(), ..self.skipped(at) })
    }

    /// Проверку попросили, а туннель не работает (B20): запись без счёта.
    pub fn skipped(&self, at: u64) -> LogEntry {
        LogEntry {
            n: 0,
            id: self.id.clone(),
            at,
            ok: false,
            latency_ms: None,
            colo: String::new(),
            loc: String::new(),
            cause: None,
            error: "пропущено: проверка сейчас не идёт".into(),
            fails: 0,
            threshold: 0,
            transition: None,
            server_changed: false,
        }
    }

    /// Новое поколение, счёт — с нуля.
    fn clear(&mut self, state: CheckState) {
        self.generation += 1;
        self.state = state;
        (self.fails, self.oks, self.slows, self.slow, self.failing_since) = (0, 0, 0, false, None);
    }

    /// Итог пробы поколения `generation`. `path_ok` — путь до сервера здоров (WAN есть, родитель отвечает): иначе
    /// `no_link` не засчитывается (П4). `skipped_place` и `not_warp` — всегда: ответ пришёл, путь работал. `None` —
    /// чужое поколение либо пауза уже записана.
    pub fn result(&mut self, generation: u64, o: Outcome, path_ok: bool, at: u64, s: &CheckSettings) -> Option<Step> {
        if generation != self.generation {
            return None;
        }
        let (was, was_slow, threshold) = (self.state, self.slow, s.fail_threshold);
        let mut action = None;
        let transition = if o.cause == Some(CheckCause::NoLink) && !path_ok {
            if was == CheckState::Paused {
                return None;
            }
            // Пробы идут дальше: поколение прежнее, конец паузы покажет следующая.
            (self.state, self.fails, self.oks, self.failing_since) = (CheckState::Paused, 0, 0, None);
            (self.slows, self.slow) = (0, false);
            self.paused = true;
            Some(Transition::Paused)
        } else {
            action = if o.ok { self.succeeded().or_else(|| self.timed(o.latency_ms, s)) } else { self.failed(threshold) };
            let resumed = std::mem::take(&mut self.paused);
            match action {
                Some(CheckEvent::Failed) => Some(Transition::Failed),
                Some(CheckEvent::Recovered) => Some(Transition::Recovered),
                Some(CheckEvent::Slow) | None => resumed.then_some(Transition::Resumed),
            }
        };
        let Outcome { ok, latency_ms, colo, loc, cause, error, date: _ } = o;
        let last = CheckProbe { at, ok, latency_ms, colo: colo.clone(), loc: loc.clone(), cause, error: error.clone() };
        let said = |p: &CheckProbe| (p.ok, p.cause);
        let new = self.last.as_ref().map(said) != Some(said(&last));
        self.last = Some(last);
        let server_changed = transition != Some(Transition::Paused) && std::mem::take(&mut self.changed);
        let (n, id, fails) = (0, self.id.clone(), self.fails);
        let entry = LogEntry { n, id, at, ok, latency_ms, colo, loc, cause, error, fails, threshold, transition, server_changed };
        let turned = self.slow != was_slow || new && was == CheckState::Down && self.state == CheckState::Down;
        Some(Step { entry, action, state_changed: self.state != was, turned })
    }

    fn succeeded(&mut self) -> Option<CheckEvent> {
        (self.fails, self.failing_since) = (0, None);
        self.oks = self.oks.saturating_add(1);
        if self.state == CheckState::Down && self.oks < RECOVER {
            return None;
        }
        self.state = CheckState::Ok;
        // Туннелю модуля обещаны две удачи и после перезапуска проверки (MODULES.md §2); свой на новом сервере ожил с
        // первой (П8).
        if matches!(self.id, AnyTunnelId::Guest(_)) && self.oks < RECOVER {
            return None;
        }
        std::mem::take(&mut self.announced).then_some(CheckEvent::Recovered)
    }

    /// Удача работающего туннеля: дольше ли предела. Серия — каждые `failThreshold`, как у провалов.
    fn timed(&mut self, latency_ms: Option<u32>, s: &CheckSettings) -> Option<CheckEvent> {
        if self.state == CheckState::Down {
            return None;
        }
        if !s.max_latency_ms.is_some_and(|max| latency_ms.is_some_and(|ms| ms > max)) {
            (self.slows, self.slow) = (0, false);
            return None;
        }
        self.slows = self.slows.saturating_add(1);
        let series = self.slows.is_multiple_of(s.fail_threshold);
        self.slow |= series;
        series.then_some(CheckEvent::Slow)
    }

    fn failed(&mut self, threshold: u32) -> Option<CheckEvent> {
        (self.oks, self.slows) = (0, 0);
        self.fails = self.fails.saturating_add(1);
        self.failing_since.get_or_insert_with(Instant::now);
        // Каждые `threshold` провалов — снова: лечение повторяет новая серия, а не таймер (B13).
        if self.fails.is_multiple_of(threshold) {
            self.state = CheckState::Down;
            self.slow = false;
            self.announced = true;
            return Some(CheckEvent::Failed);
        }
        self.state = match self.state {
            CheckState::Down => CheckState::Down,
            CheckState::Ok | CheckState::Failing => CheckState::Failing,
            // Успеха ещё не было: `failing` значило бы «работал и сломался».
            _ => CheckState::Waiting,
        };
        None
    }

    /// Связь держится: столько удач подряд, что из `down` вывели бы. Не `Recovered`: после перезапуска ядра и смены
    /// сервера он приходит с первой удачей или не приходит вовсе.
    pub fn steady(&self) -> bool {
        self.oks >= RECOVER
    }

    /// Последняя проба связи не нашла, засчитана она или нет.
    pub fn no_link(&self) -> bool {
        self.last.as_ref().is_some_and(|p| p.cause == Some(CheckCause::NoLink))
    }

    pub fn state(&self) -> CheckState {
        self.state
    }

    /// Блок `check` ответа туннеля; `common` — общий адрес проверки, `now` — секунды Unix.
    pub fn view(&self, s: &CheckSettings, common: &str, now: u64) -> TunnelCheck {
        TunnelCheck {
            state: if s.enabled { self.state } else { CheckState::Off },
            fails: self.fails,
            slow: self.slow,
            failing_since: self.failing_since.map(|t| now.saturating_sub(t.elapsed().as_secs())),
            last: self.last.clone(),
            ..idle(s, common)
        }
    }
}

/// Блок `check` туннеля, чья проверка не идёт. Удержания — в записи, не в счёте: их кладёт `checks::shown`.
pub fn idle(s: &CheckSettings, common: &str) -> TunnelCheck {
    TunnelCheck {
        settings: s.clone(),
        state: if s.enabled { CheckState::Paused } else { CheckState::Off },
        fails: 0,
        slow: false,
        failing_since: None,
        target: effective_target(s, common),
        last: None,
        holds: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_proto::check::CheckMethod;
    use crate::tunnel::probe::DEFAULT_URL;
    use crate::tunnel::record::TunnelId;
    use std::time::Duration;

    /// Порог — 3, предел задержки — 150 мс.
    const T: &CheckSettings = &CheckSettings {
        enabled: true,
        method: CheckMethod::Http,
        target: String::new(),
        interval_sec: 45,
        fail_threshold: 3,
        exclude_colos: Vec::new(),
        hold: false,
        max_latency_ms: Some(150),
    };

    fn checker() -> Checker {
        Checker::new(TunnelId::from_u30(0))
    }

    /// Проверка начата: первое поколение.
    fn started() -> (Checker, u64) {
        let mut c = checker();
        let g = c.reset(false);
        (c, g)
    }

    fn outcome(ok: bool) -> Outcome {
        let cause = (!ok).then_some(CheckCause::NoLink);
        Outcome { ok, latency_ms: ok.then_some(40), colo: "HEL".into(), loc: "FI".into(), cause, error: String::new(), date: None }
    }

    /// Итоги подряд (`+` успех, `~` он же за 151 мс, `-` провал) → действия каждого шага (`F`, `R`, `S`, `.`).
    fn feed(c: &mut Checker, g: u64, s: &str) -> String {
        s.chars()
            .map(|r| match c.result(g, if r == '~' { Outcome { latency_ms: Some(151), ..outcome(true) } } else { outcome(r == '+') }, true, 100, T).unwrap().action {
                Some(CheckEvent::Failed) => 'F',
                Some(CheckEvent::Recovered) => 'R',
                Some(CheckEvent::Slow) => 'S',
                None => '.',
            })
            .collect()
    }

    // B13. Мутация: `>=` порога вместо кратности → красный.
    #[test]
    fn threshold_fires_once_per_series() {
        let (mut c, g) = started();
        assert_eq!(feed(&mut c, g, "+-------"), "...F..F.");
        assert_eq!((c.state, c.fails), (CheckState::Down, 7));
    }

    // B10. Мутация: успех не обнуляет провалы → красный.
    #[test]
    fn success_resets_fails() {
        let (mut c, g) = started();
        assert_eq!(feed(&mut c, g, "+--"), "...");
        assert_eq!((c.state, c.fails), (CheckState::Failing, 2));
        assert_eq!(feed(&mut c, g, "+--"), "...");
        assert_eq!((c.state, c.fails), (CheckState::Failing, 2));
    }

    // B12. Мутация: хватает одного успеха → красный.
    #[test]
    fn down_needs_two_successes() {
        let (mut c, g) = started();
        assert_eq!(feed(&mut c, g, "---+-+"), "..F...");
        assert_eq!(c.state, CheckState::Down);
        assert_eq!(feed(&mut c, g, "+"), "R");
        assert_eq!(c.state, CheckState::Ok);
        assert_eq!(feed(&mut c, g, "+"), ".");
    }

    // Медленный туннель работает. Мутации: `>=` предела; `>=` порога; провал не обрывает серию; серия роняет `state`;
    // провалы на пороге не снимают признак; смена сервера — тоже → красный.
    #[test]
    fn slow_series_marks_but_never_fails() {
        let (mut c, g) = started();
        assert_eq!(feed(&mut c, g, "~~~~~~~"), "..S..S.");
        assert_eq!((c.state, c.fails, c.slow), (CheckState::Ok, 0, true));
        assert_eq!(feed(&mut c, g, "+~~-~~"), "......");
        assert_eq!((c.state, c.slow), (CheckState::Ok, false));
        assert_eq!(feed(&mut c, g, "~---"), "S..F");
        assert_eq!((c.state, c.slow), (CheckState::Down, false));
        // Пока связь не вернулась, задержка не в счёт; предел — ещё не медленно.
        assert_eq!(feed(&mut c, g, "~~~~~"), ".R..S");
        let g = c.reset(true);
        assert!(!c.slow);
        let at_limit = || Outcome { latency_ms: Some(150), ..outcome(true) };
        assert!((0..4).all(|_| c.result(g, at_limit(), true, 100, T).unwrap().action.is_none()));
        // Предела нет — и медленных нет.
        let free = CheckSettings { max_latency_ms: None, ..T.clone() };
        let long = || Outcome { latency_ms: Some(1900), ..outcome(true) };
        assert!((0..4).all(|_| c.result(g, long(), true, 100, &free).unwrap().action.is_none()));
    }

    // Панель и модуль узнают о признаке и о его снятии. Мутация: `turned` без `slow`; `view` без `slow` → красный.
    #[test]
    fn slow_change_is_told() {
        let (mut c, g) = started();
        feed(&mut c, g, "~~");
        let slow = || Outcome { latency_ms: Some(240), ..outcome(true) };
        let s = c.result(g, slow(), true, 100, T).unwrap();
        assert_eq!((s.turned, s.state_changed, s.entry.transition, c.view(T, DEFAULT_URL, 100).slow), (true, false, None, true));
        let Some(CoreEvent::TunnelCheck { state: CheckEvent::Slow, cause: None, at: Some(100), .. }) = s.event() else { panic!("{s:?}") };
        assert!(!c.result(g, slow(), true, 100, T).unwrap().turned);
        assert!(c.result(g, outcome(true), true, 100, T).unwrap().turned);
        assert!(!c.view(T, DEFAULT_URL, 100).slow);
    }

    // П8. Мутация: `announced` стирается в `reset` → красный.
    #[test]
    fn new_server_recovers_on_first_success() {
        let (mut c, g) = started();
        feed(&mut c, g, "---");
        let g = c.reset(true);
        let s = c.result(g, outcome(true), true, 100, T).unwrap();
        assert_eq!((s.action, s.entry.transition, s.entry.server_changed), (Some(CheckEvent::Recovered), Some(Transition::Recovered), true));
        // Признак — у одной записи.
        assert!(!c.result(g, outcome(true), true, 100, T).unwrap().entry.server_changed);
    }

    // П3. Мутация: счётчик не сброшен → красный.
    #[test]
    fn new_server_fails_after_full_series() {
        let (mut c, g) = started();
        // Не кратно порогу: иначе несброшенный счётчик дал бы `failed` там же.
        feed(&mut c, g, "----");
        let g = c.reset(true);
        assert_eq!(c.state, CheckState::Waiting);
        assert_eq!(feed(&mut c, g, "---"), "..F");
    }

    // П2. Мутация: сравнение поколений снято → красный.
    #[test]
    fn check_stale_generation_ignored() {
        let (mut c, old) = started();
        feed(&mut c, old, "+--");
        let g = c.reset(true);
        assert_eq!(c.result(old, outcome(false), true, 100, T), None);
        assert_eq!(c.result(old, outcome(true), true, 100, T), None);
        assert_eq!((c.state, c.fails, c.oks, c.last.is_none()), (CheckState::Waiting, 0, 0, true));
        // Пауза отбрасывает летящую пробу — и повторная, после паузы по пути.
        c.result(g, outcome(false), false, 100, T).unwrap();
        assert_eq!(c.pause(100), None);
        assert_eq!(c.result(g, outcome(true), true, 100, T), None);
    }

    // B10. Мутация: до первого успеха — `failing` → красный.
    #[test]
    fn waiting_until_first_success() {
        let (mut c, g) = started();
        feed(&mut c, g, "--");
        assert_eq!((c.state, c.fails), (CheckState::Waiting, 2));
        assert_eq!(feed(&mut c, g, "-"), "F");
        assert_eq!(c.state, CheckState::Down);
    }

    // П4, B3. Мутация: считать провал и при нездоровом пути → красный.
    #[test]
    fn unhealthy_path_pauses_once() {
        let (mut c, g) = started();
        feed(&mut c, g, "+-");
        let bad = |c: &mut Checker| c.result(g, outcome(false), false, 100, T);
        let s = bad(&mut c).unwrap();
        assert_eq!((s.action, s.entry.transition, s.entry.fails, s.state_changed), (None, Some(Transition::Paused), 0, true));
        assert_eq!((bad(&mut c), bad(&mut c)), (None, None));
        assert_eq!((c.state, c.fails, c.failing_since.is_none()), (CheckState::Paused, 0, true));
        // Путь здоров: счёт с нуля, запись «возобновлена» — одна.
        let s = c.result(g, outcome(false), true, 100, T).unwrap();
        assert_eq!((s.entry.transition, s.entry.fails, c.state), (Some(Transition::Resumed), 1, CheckState::Waiting));
        assert_eq!(c.result(g, outcome(false), true, 100, T).unwrap().entry.transition, None);
        // Успех путь не спрашивает.
        assert!(c.result(g, outcome(true), false, 100, T).unwrap().entry.ok);
        assert_eq!(c.state, CheckState::Ok);
    }

    // П4: ответ пришёл — путь ни при чём. Мутация: пауза при любом провале → красный.
    #[test]
    fn answered_failure_counts_on_unhealthy_path() {
        for cause in [CheckCause::SkippedPlace, CheckCause::NotWarp] {
            let (mut c, g) = started();
            let bad = |c: &mut Checker| c.result(g, Outcome { cause: Some(cause), ..outcome(false) }, false, 100, T).unwrap();
            assert_eq!((bad(&mut c).entry.transition, bad(&mut c).entry.fails), (None, 2), "{cause:?}");
            assert_eq!((bad(&mut c).action, c.state), (Some(CheckEvent::Failed), CheckState::Down), "{cause:?}");
        }
    }

    // Часы роутера до синхронизации показывают 1970 год. Мутации: время каждого провала; время по часам
    // роутера в миг провала → красный.
    #[tokio::test(start_paused = true)]
    async fn failing_since_is_first_fail_and_survives_clock_jump() {
        let s = CheckSettings::default();
        let (mut c, g) = started();
        for (at, now, since) in [(100, 100, 100), (110, 110, 100), (120, 1_800_000_020, 1_800_000_000)] {
            c.result(g, outcome(false), true, at, T).unwrap();
            assert_eq!(c.view(&s, DEFAULT_URL, now).failing_since, Some(since), "{at}");
            tokio::time::advance(Duration::from_secs(10)).await;
        }
        c.result(g, outcome(true), true, 130, T).unwrap();
        assert_eq!(c.view(&s, DEFAULT_URL, 130).failing_since, None);
    }

    // Мутация: `recovered` на каждом переходе в `ok` → красный.
    #[test]
    fn no_recovered_without_failed() {
        let (mut c, g) = started();
        let s = c.result(g, outcome(true), true, 100, T).unwrap();
        assert_eq!((s.action, s.entry.transition, s.state_changed), (None, None, true));
        assert_eq!(feed(&mut c, g, "--+"), "...");
    }

    // B4. Мутации: пауза без записи о ней; запись и до первого старта; прежняя проба остаётся → красный.
    #[test]
    fn pause_logged_once_and_resumed() {
        let mut c = checker();
        assert_eq!(c.pause(100), None);
        let g = c.reset(false);
        feed(&mut c, g, "+-");
        let e = c.pause(102).unwrap();
        assert_eq!((e.transition, e.at, e.fails, e.ok), (Some(Transition::Paused), 102, 0, false));
        assert_eq!((c.pause(103), c.state, c.fails, c.last.is_none()), (None, CheckState::Paused, 0, true));
        let g = c.reset(false);
        let s = c.result(g, outcome(true), true, 100, T).unwrap();
        assert_eq!((s.entry.transition, s.entry.server_changed), (Some(Transition::Resumed), false));
    }

    // B19. Мутация: состояние `off` не выводится из настроек → красный.
    #[test]
    fn view_shows_state_probe_and_target() {
        let s = CheckSettings { target: "8.8.8.8".into(), ..CheckSettings::default() };
        let (mut c, g) = started();
        assert_eq!((c.view(&s, DEFAULT_URL, 7).state, c.view(&s, DEFAULT_URL, 7).last), (CheckState::Waiting, None));
        c.result(g, outcome(false), true, 7, T).unwrap();
        let v = c.view(&s, DEFAULT_URL, 7);
        assert_eq!((v.settings, v.state, v.fails, v.failing_since), (s.clone(), CheckState::Waiting, 1, Some(7)));
        assert_eq!(v.target, DEFAULT_URL);
        let p = v.last.unwrap();
        assert_eq!((p.at, p.ok, p.latency_ms, p.colo.as_str(), p.loc.as_str(), p.cause), (7, false, None, "HEL", "FI", Some(CheckCause::NoLink)));
        let s = CheckSettings { enabled: false, method: CheckMethod::Warp, target: String::new(), ..s };
        assert_eq!((c.view(&s, DEFAULT_URL, 7).state, c.view(&s, DEFAULT_URL, 7).target.as_str()), (CheckState::Off, crate::tunnel::probe::TRACE_URL));
    }
}
