//! Книга проверок (pingcheck B16, B19): состояние по туннелям и журнал. Только память: перезапуск ядра
//! стирает и то и другое.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, VecDeque};
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use awgm_proto::check::{CheckCause, CheckState, TunnelCheck};
use awgm_proto::tunnel::AnyTunnelId;
use serde::Serialize;
use tokio::time::Instant;

use super::check::idle;
use super::probe::effective_target;
use super::record::{Probe, Tunnel, TunnelId};
use crate::bus::{Bus, Event};

pub const LOG_AGE: Duration = Duration::from_secs(2 * 3600);
pub const LOG_MAX: usize = 4000;

/// Запись журнала: проба либо пауза.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// Номер растёт и после очистки: по нему панель спрашивает новое. Начало — своё у каждого запуска ядра.
    pub n: u64,
    pub id: AnyTunnelId,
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

/// Пишут задачи туннелей и проверка туннелей модулей, читают ручки и задачи туннелей-детей.
#[derive(Clone, Default)]
pub struct Checks(Arc<Mutex<Book>>);

struct Book {
    /// Состояние и то, о чём оно; туннелей модулей здесь нет — детей у них не бывает.
    checks: BTreeMap<TunnelId, (Probe, TunnelCheck)>,
    /// Возраст — по монотонным часам: время роутера прыгает при синхронизации.
    log: VecDeque<(Instant, LogEntry)>,
    /// Последний выданный номер.
    n: u64,
}

impl Default for Book {
    /// Начало нумерации случайно: вкладка с номером от прошлого запуска попадёт либо ниже первого нового, либо
    /// выше последнего, и `log` отдаст ей всё. С единицы новые номера догнали бы старый, и записи до него
    /// пропали бы молча. 52 бита — число без потерь и в JS.
    fn default() -> Self {
        Book { checks: BTreeMap::new(), log: VecDeque::new(), n: RandomState::new().hash_one(0) >> 12 }
    }
}

impl Book {
    /// Фоновой уборки нет: зовут добавление и чтение (B16).
    fn trim(&mut self) {
        while self.log.front().is_some_and(|(t, _)| self.log.len() > LOG_MAX || t.elapsed() > LOG_AGE) {
            self.log.pop_front();
        }
    }
}

/// Состояние проверки записи `t`; `common` — общий адрес: его меняют и между пробами. `counted` — счёт и то,
/// о чём он: он показан, только если запись с его начала не правили; иначе последняя проба о прежнем сервере,
/// и видны настройки записи и «не идёт».
pub fn shown(t: &Tunnel, common: &str, counted: Option<(&Probe, TunnelCheck)>) -> TunnelCheck {
    let holds = t.holds().iter().map(|h| h.name.clone()).collect();
    let check = match counted {
        Some((of, c)) if *of == t.probe() => TunnelCheck { target: effective_target(t.check(), common), ..c },
        _ => idle(t.check(), common),
    };
    TunnelCheck { holds, ..check }
}

impl Checks {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Запись в журнал; ответ — она же с номером.
    pub fn push(&self, mut e: LogEntry) -> LogEntry {
        let mut b = self.book();
        b.n += 1;
        e.n = b.n;
        b.log.push_back((Instant::now(), e.clone()));
        b.trim();
        e
    }

    /// Запись — в журнал и, пока есть зритель, в поток панели вместе с состоянием `check` (pingcheck B18).
    pub fn publish(&self, bus: &Bus, e: LogEntry, check: &TunnelCheck) {
        let entry = self.push(e);
        if bus.viewers() {
            let data = serde_json::json!({ "entry": entry, "check": check });
            bus.publish(Event::Stream { name: "pingcheck".to_owned(), data });
        }
    }

    pub fn set(&self, id: &TunnelId, of: Probe, c: TunnelCheck) {
        self.book().checks.insert(id.clone(), (of, c));
    }

    pub fn view(&self, id: &TunnelId) -> Option<(Probe, TunnelCheck)> {
        self.book().checks.get(id).cloned()
    }

    /// Работает ли путь через этот туннель (П4): не на паузе и последняя проба связь нашла. Порога не ждём:
    /// у родителя и ребёнка он набирается одновременно. `skipped_place` и `not_warp` путь не портят — трафик
    /// через туннель идёт. О ком записи нет — не проверяется, как и выключенный.
    pub fn healthy(&self, id: &TunnelId) -> bool {
        self.book().checks.get(id).is_none_or(|(_, c)| match c.state {
            CheckState::Off => true,
            CheckState::Paused => false,
            _ => c.last.as_ref().is_none_or(|p| p.cause != Some(CheckCause::NoLink)),
        })
    }

    /// Записи с номером больше `after`, старые — первыми; `id` — только этого туннеля; `last` — не больше стольких
    /// последних у каждого. `after`, которого этот
    /// запуск ядра не выдавал, — от прошлого: отдаётся всё. Второе — последний выданный номер, под тем же захватом:
    /// запись, добавленная следом, в следующий ответ попадёт.
    pub fn log(&self, id: Option<&AnyTunnelId>, after: u64, last: usize) -> (Vec<LogEntry>, u64) {
        let mut b = self.book();
        b.trim();
        let after = if after > b.n { 0 } else { after };
        let mut taken = BTreeMap::new();
        let entries = b.log.iter().rev().map(|(_, e)| e).filter(|e| e.n > after && id.is_none_or(|i| *i == e.id)).filter(|e| {
            let n = taken.entry(&e.id).or_insert(0);
            *n += 1;
            *n <= last
        });
        let mut entries: Vec<_> = entries.cloned().collect();
        entries.reverse();
        (entries, b.n)
    }

    /// Очистка журнала — туннеля `id` или всего; состояния и нумерация остаются.
    pub fn clear(&self, id: Option<&AnyTunnelId>) {
        self.book().log.retain(|(_, e)| id.is_some_and(|i| *i != e.id));
    }

    /// Туннель удалён: его состояние и записи журнала больше некому показывать.
    pub fn forget(&self, id: &TunnelId) {
        self.book().checks.remove(id);
        self.clear(Some(&id.clone().into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::check::Checker;
    use crate::tunnel::record;
    use awgm_proto::check::{CheckProbe, CheckSettings};

    fn id(n: u32) -> TunnelId {
        TunnelId::from_u30(n)
    }

    /// Книга с нумерацией от единицы.
    fn checks() -> Checks {
        let c = Checks::default();
        c.book().n = 0;
        c
    }

    fn entry(i: u32) -> LogEntry {
        entry_at(i, 7)
    }

    fn entry_at(i: u32, at: u64) -> LogEntry {
        let mut c = Checker::new(id(i));
        c.reset(false);
        c.pause(at).unwrap()
    }

    // B18. Мутации: поток и без зрителя; состояние не вложено → красный.
    #[tokio::test]
    async fn stream_only_with_viewer() {
        let (c, bus) = (checks(), Bus::new("x".into()));
        let mut tap = bus.tap();
        let check = state(CheckState::Paused, None);
        c.publish(&bus, entry(0), &check);
        assert!(tap.try_recv().is_err());
        let _panel = bus.subscribe(crate::bus::SubKind::Panel);
        c.publish(&bus, entry(0), &check);
        let sent = std::iter::from_fn(|| tap.try_recv().ok()).find_map(|e| match &*e {
            Event::Stream { name, data } => Some((name.clone(), data.clone())),
            _ => None,
        });
        let last = &c.log(None, 0, usize::MAX).0[1];
        assert_eq!(sent, Some(("pingcheck".to_owned(), serde_json::json!({ "entry": last, "check": check }))));
    }

    fn numbers(c: &Checks, i: Option<&AnyTunnelId>, after: u64) -> Vec<u64> {
        c.log(i, after, usize::MAX).0.iter().map(|e| e.n).collect()
    }

    // B16. Мутации: без обрезки по числу; без обрезки по возрасту при чтении → красный.
    #[tokio::test(start_paused = true)]
    async fn log_bounded_by_age_and_count() {
        let c = checks();
        for _ in 0..LOG_MAX + 3 {
            c.push(entry(0));
        }
        let got = numbers(&c, None, 0);
        assert_eq!((got.len(), got[0]), (LOG_MAX, 4));
        tokio::time::advance(LOG_AGE - Duration::from_secs(1)).await;
        let fresh = c.push(entry(0)).n;
        tokio::time::advance(Duration::from_secs(2)).await;
        // Обрезает и чтение: новых записей нет.
        assert_eq!(numbers(&c, None, 0), [fresh]);
        tokio::time::advance(LOG_AGE).await;
        c.push(entry(0));
        assert_eq!(c.book().log.len(), 1);
    }

    // Мутации: `>=` вместо `>`; выборка без `id` → красный.
    #[tokio::test]
    async fn log_after_and_by_id() {
        let c = checks();
        for (at, i) in [(10, 0), (11, 1), (12, 0)] {
            c.push(entry_at(i, at));
        }
        assert_eq!(numbers(&c, None, 0), [1, 2, 3]);
        assert_eq!(numbers(&c, None, 2), [3]);
        assert_eq!(numbers(&c, Some(&id(0).into()), 0), [1, 3]);
        assert_eq!(numbers(&c, Some(&id(9).into()), 0), [0u64; 0]);
        assert_eq!(c.log(None, 1, usize::MAX).0.iter().map(|e| e.at).collect::<Vec<_>>(), [11, 12]);
        // Мутация: `id` не учтён → красный.
        c.clear(Some(&id(0).into()));
        assert_eq!(numbers(&c, None, 0), [2]);
        c.clear(None);
        assert_eq!(numbers(&c, None, 0), [0u64; 0]);
        // Панель с номером 3 увидит следующую и после очистки.
        c.push(entry(0));
        assert_eq!(numbers(&c, None, 3), [4]);
    }

    // Мутации: первые вместо последних; один счёт на все туннели; порядок не возвращён → красный.
    #[tokio::test]
    async fn log_last_of_each_tunnel() {
        let c = checks();
        for i in [1, 0, 0, 0] {
            c.push(entry(i));
        }
        let numbers = |i, after, last| c.log(i, after, last).0.iter().map(|e| e.n).collect::<Vec<_>>();
        assert_eq!(numbers(None, 0, 2), [1, 3, 4]);
        assert_eq!(numbers(Some(&id(0).into()), 3, 2), [4]);
        assert_eq!(c.log(None, 0, 0), (vec![], 4));
    }

    // Открытая вкладка помнит номер прошлого запуска ядра. Мутации: номер выше последнего — «нового нет»;
    // нумерация с единицы → красный.
    #[tokio::test]
    async fn log_after_core_restart_loses_nothing() {
        let c = checks();
        c.push(entry(0));
        c.push(entry(1));
        assert_eq!(numbers(&c, None, 2), [0u64; 0]);
        assert_eq!(numbers(&c, None, 3), [1, 2]);
        assert_eq!(numbers(&c, Some(&id(1).into()), 3), [2]);
        let [old, new] = [Checks::default(), Checks::default()].map(|c| c.push(entry(0)).n);
        assert!(old.abs_diff(new) > LOG_MAX as u64 && old.max(new) < 1 << 53, "{old} {new}");
    }

    fn tunnel() -> Tunnel {
        let mut d = crate::data::CoreData::default();
        record::create(&mut d, id(0), record::sample("tun"), None, 1).unwrap();
        d.tunnels.get(&id(0)).unwrap().clone()
    }

    /// `last` — причина провала последней пробы; `None` внутри — успех.
    fn state(state: CheckState, last: Option<Option<CheckCause>>) -> TunnelCheck {
        let probe = |cause: Option<CheckCause>| CheckProbe { at: 1, ok: cause.is_none(), latency_ms: None, colo: String::new(), loc: String::new(), cause, error: String::new() };
        TunnelCheck { state, last: last.map(probe), ..Checker::new(id(0)).view(&CheckSettings::default(), "", 0) }
    }

    // П4. Мутации: здоровье по одному состоянию (`waiting` здоров всегда); нездоров при любом провале → красный.
    #[test]
    fn healthy_by_state_and_last_probe() {
        let c = Checks::default();
        assert!(c.healthy(&id(0)));
        let [no_link, skipped, not_warp] = [CheckCause::NoLink, CheckCause::SkippedPlace, CheckCause::NotWarp].map(|c| Some(Some(c)));
        for (s, last, want) in [
            (CheckState::Off, no_link, true),
            (CheckState::Ok, Some(None), true),
            (CheckState::Waiting, None, true),
            (CheckState::Waiting, no_link, false),
            (CheckState::Waiting, skipped, true),
            (CheckState::Paused, None, false),
            (CheckState::Paused, Some(None), false),
            (CheckState::Paused, skipped, false),
            (CheckState::Failing, no_link, false),
            (CheckState::Failing, not_warp, true),
            (CheckState::Down, no_link, false),
            (CheckState::Down, skipped, true),
            (CheckState::Down, not_warp, true),
            // Первый успех из двух: связь через туннель уже есть.
            (CheckState::Down, Some(None), true),
        ] {
            c.set(&id(0), tunnel().probe(), state(s, last));
            assert_eq!(c.healthy(&id(0)), want, "{s:?} {last:?}");
        }
    }

    // Мутация: журнал удалённого остаётся → красный.
    #[tokio::test]
    async fn forget_drops_state_and_log() {
        let c = checks();
        for i in [0, 1] {
            c.set(&id(i), tunnel().probe(), state(CheckState::Ok, None));
            c.push(entry(i));
        }
        c.forget(&id(0));
        assert_eq!((c.view(&id(0)), numbers(&c, None, 0)), (None, vec![2]));
        assert_eq!(c.view(&id(1)), Some((tunnel().probe(), state(CheckState::Ok, None))));
    }

    // Удержания берутся из записи — и со счётом, и без него (после перезапуска, после правки). Мутация: брать из
    // счёта → красный.
    #[tokio::test]
    async fn shown_names_held_policies_of_record() {
        let mut d = crate::data::CoreData::default();
        record::create(&mut d, id(0), record::sample("tun"), None, 1).unwrap();
        let hold = record::PolicyHold { policy: "Policy0".into(), name: "Гости".into(), order: 1 };
        record::set_holds(&mut d, &id(0), vec![hold]).unwrap();
        let t = d.tunnels.get(&id(0)).unwrap();
        let (of, counted) = (t.probe(), state(CheckState::Ok, None));
        for counted in [None, Some((&of, counted))] {
            assert_eq!(shown(t, "http://a/", counted).holds, ["Гости"]);
        }
    }

    // Форма записи для панели. Мутация: пустые поля пишутся → красный.
    #[tokio::test]
    async fn log_entry_bytes() {
        let e = checks().push(entry(0));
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
