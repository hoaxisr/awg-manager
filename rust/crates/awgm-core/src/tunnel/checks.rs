//! Книга проверок (pingcheck B16, B19): состояние по туннелям и журнал. Только память: перезапуск ядра
//! стирает и то и другое.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use awgm_proto::check::{CheckCause, CheckState, TunnelCheck};
use serde::Serialize;
use tokio::time::Instant;

use super::record::TunnelId;

pub const LOG_AGE: Duration = Duration::from_secs(2 * 3600);
pub const LOG_MAX: usize = 4000;

/// Запись журнала: проба либо пауза.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// Номер растёт и после очистки: по нему панель спрашивает новое.
    pub n: u64,
    pub id: TunnelId,
    /// Секунды Unix.
    pub at: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub colo: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub loc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<CheckCause>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// Провалов подряд `fails` из `threshold`; у паузы без пробы — нули.
    pub fails: u32,
    pub threshold: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
    /// Первая засчитанная проба нового сервера.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub server_changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transition {
    Failed,
    Recovered,
    Paused,
    Resumed,
}

/// Пишут задачи туннелей, читают ручки и задачи туннелей-детей.
#[derive(Clone, Default)]
pub struct Checks(Arc<Mutex<Book>>);

#[derive(Default)]
struct Book {
    checks: BTreeMap<TunnelId, TunnelCheck>,
    /// Возраст — по монотонным часам: время роутера прыгает при синхронизации.
    log: VecDeque<(Instant, LogEntry)>,
    n: u64,
}

impl Book {
    /// Фоновой уборки нет: зовут добавление и чтение (B16).
    fn trim(&mut self) {
        while self.log.front().is_some_and(|(t, _)| self.log.len() > LOG_MAX || t.elapsed() > LOG_AGE) {
            self.log.pop_front();
        }
    }
}

impl Checks {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Запись в журнал; ответ — она же с номером и временем `at`.
    pub fn push(&self, at: u64, mut e: LogEntry) -> LogEntry {
        let mut b = self.book();
        b.n += 1;
        (e.n, e.at) = (b.n, at);
        b.log.push_back((Instant::now(), e.clone()));
        b.trim();
        e
    }

    pub fn set(&self, id: &TunnelId, c: TunnelCheck) {
        self.book().checks.insert(id.clone(), c);
    }

    pub fn view(&self, id: &TunnelId) -> Option<TunnelCheck> {
        self.book().checks.get(id).cloned()
    }

    /// Можно ли винить в провале не этот туннель, а то, что за ним (П4). До первого успеха решает последняя
    /// проба: после старта ядра порог у родителя и ребёнка набирается одновременно. О ком записи нет — не
    /// проверяется, как и выключенный.
    pub fn healthy(&self, id: &TunnelId) -> bool {
        self.book().checks.get(id).is_none_or(|c| match c.state {
            CheckState::Off | CheckState::Ok => true,
            CheckState::Waiting => c.last.as_ref().is_none_or(|p| p.ok),
            CheckState::Paused | CheckState::Failing | CheckState::Down => false,
        })
    }

    /// Записи с номером больше `after`, старые — первыми; `id` — только этого туннеля.
    pub fn log(&self, id: Option<&TunnelId>, after: u64) -> Vec<LogEntry> {
        let mut b = self.book();
        b.trim();
        b.log.iter().map(|(_, e)| e).filter(|e| e.n > after && id.is_none_or(|i| *i == e.id)).cloned().collect()
    }

    /// Очистка журнала; состояния и нумерация остаются.
    pub fn clear(&self) {
        self.book().log.clear();
    }

    /// Туннель удалён: его состояние и записи журнала больше некому показывать.
    pub fn forget(&self, id: &TunnelId) {
        let mut b = self.book();
        b.checks.remove(id);
        b.log.retain(|(_, e)| e.id != *id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::check::Checker;
    use awgm_proto::check::{CheckProbe, CheckSettings};

    fn id(n: u32) -> TunnelId {
        TunnelId::from_u30(n)
    }

    fn entry(i: u32) -> LogEntry {
        let mut c = Checker::new(id(i));
        c.reset(false);
        c.pause().unwrap()
    }

    fn numbers(c: &Checks, i: Option<&TunnelId>, after: u64) -> Vec<u64> {
        c.log(i, after).iter().map(|e| e.n).collect()
    }

    // B16. Мутации: без обрезки по числу; без обрезки по возрасту при чтении → красный.
    #[tokio::test(start_paused = true)]
    async fn log_bounded_by_age_and_count() {
        let c = Checks::default();
        for _ in 0..LOG_MAX + 3 {
            c.push(1, entry(0));
        }
        let got = numbers(&c, None, 0);
        assert_eq!((got.len(), got[0]), (LOG_MAX, 4));
        tokio::time::advance(LOG_AGE - Duration::from_secs(1)).await;
        let fresh = c.push(2, entry(0)).n;
        tokio::time::advance(Duration::from_secs(2)).await;
        // Обрезает и чтение: новых записей нет.
        assert_eq!(numbers(&c, None, 0), [fresh]);
        tokio::time::advance(LOG_AGE).await;
        c.push(3, entry(0));
        assert_eq!(c.book().log.len(), 1);
    }

    // Мутации: `>=` вместо `>`; выборка без `id` → красный.
    #[tokio::test]
    async fn log_after_and_by_id() {
        let c = Checks::default();
        for (at, i) in [(10, 0), (11, 1), (12, 0)] {
            c.push(at, entry(i));
        }
        assert_eq!(numbers(&c, None, 0), [1, 2, 3]);
        assert_eq!(numbers(&c, None, 2), [3]);
        assert_eq!(numbers(&c, Some(&id(0)), 0), [1, 3]);
        assert_eq!(numbers(&c, Some(&id(9)), 0), [0u64; 0]);
        assert_eq!(c.log(None, 1).iter().map(|e| e.at).collect::<Vec<_>>(), [11, 12]);
        c.clear();
        assert_eq!(numbers(&c, None, 0), [0u64; 0]);
        // Панель с номером 3 увидит следующую и после очистки.
        c.push(13, entry(0));
        assert_eq!(numbers(&c, None, 3), [4]);
    }

    fn state(state: CheckState, ok: Option<bool>) -> TunnelCheck {
        let probe = |ok| CheckProbe { at: 1, ok, latency_ms: None, colo: String::new(), loc: String::new(), cause: None, error: String::new() };
        TunnelCheck { state, last: ok.map(probe), ..Checker::new(id(0)).view(&CheckSettings::default()) }
    }

    // П4. Мутация: `waiting` здоров при проваленной пробе → красный.
    #[test]
    fn healthy_by_state_and_last_probe() {
        let c = Checks::default();
        assert!(c.healthy(&id(0)));
        for (s, ok, want) in [
            (CheckState::Off, Some(false), true),
            (CheckState::Ok, Some(true), true),
            (CheckState::Waiting, None, true),
            (CheckState::Waiting, Some(false), false),
            (CheckState::Paused, Some(true), false),
            (CheckState::Failing, Some(false), false),
            (CheckState::Down, Some(true), false),
        ] {
            c.set(&id(0), state(s, ok));
            assert_eq!(c.healthy(&id(0)), want, "{s:?} {ok:?}");
        }
    }

    // Мутация: журнал удалённого остаётся → красный.
    #[tokio::test]
    async fn forget_drops_state_and_log() {
        let c = Checks::default();
        for i in [0, 1] {
            c.set(&id(i), state(CheckState::Ok, None));
            c.push(1, entry(i));
        }
        c.forget(&id(0));
        assert_eq!((c.view(&id(0)), numbers(&c, None, 0)), (None, vec![2]));
        assert_eq!(c.view(&id(1)), Some(state(CheckState::Ok, None)));
    }

    // Форма записи для панели. Мутация: пустые поля пишутся → красный.
    #[tokio::test]
    async fn log_entry_bytes() {
        let e = Checks::default().push(7, entry(0));
        let want = r#"{"n":1,"id":"t-aaaaaa","at":7,"ok":false,"fails":0,"threshold":0,"transition":"paused"}"#;
        assert_eq!(serde_json::to_string(&e).unwrap(), want);
        let e = LogEntry {
            latency_ms: Some(41),
            colo: "DME".into(),
            loc: "RU".into(),
            cause: Some(CheckCause::SkippedPlace),
            error: "e".into(),
            transition: Some(Transition::Failed),
            server_changed: true,
            ..e
        };
        let want = concat!(
            r#"{"n":1,"id":"t-aaaaaa","at":7,"ok":false,"latencyMs":41,"colo":"DME","loc":"RU","cause":"skipped_place","#,
            r#""error":"e","fails":0,"threshold":0,"transition":"failed","serverChanged":true}"#
        );
        assert_eq!(serde_json::to_string(&e).unwrap(), want);
    }
}
