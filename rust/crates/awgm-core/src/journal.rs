//! Журнал приложения (system B1–B9): строки ядра и модулей в памяти. На флеш не пишется, перезапуск ядра
//! его стирает. У каждого источника свой предел: шумный модуль строк ядра не вытесняет. Записи ведёт
//! `log`; панель читает журнал целиком (`/api/logs`), дальше — потоком `log`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::bus::{Bus, Event};
use crate::sys::clock::unix_now;
use crate::sys::sync::lock;

/// Источник строк ядра; имя модуля им быть не может — это проверяет `source_core_is_not_a_module`.
pub const CORE: &str = "core";
const CORE_MAX: usize = 2000;
const MODULE_MAX: usize = 500;
/// Байт в тексте записи ядра; строку модуля раньше режет чтение трубы (`sys::lines`).
const TEXT_MAX: usize = 1024;
/// Повтор ищется среди стольких последних записей источника и не старше стольких минут.
const REPEAT_DEPTH: usize = 64;
const REPEAT_AGE: Duration = Duration::from_secs(5 * 60);
/// Строки, пришедшие за это время, уходят панели одним событием: модуль, пишущий сотню строк разом,
/// переполнил бы буфер подписчика (`EVENTS_CAP`) и оборвал панели поток.
const BATCH: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Level {
    #[serde(rename = "E")]
    Error,
    #[serde(rename = "W")]
    Warn,
    #[serde(rename = "I")]
    Info,
}

impl Level {
    pub fn letter(self) -> char {
        match self {
            Level::Error => 'E',
            Level::Warn => 'W',
            Level::Info => 'I',
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Номер: с повтором не меняется.
    pub id: u64,
    /// Номер последней правки журнала, коснувшейся записи.
    pub rev: u64,
    /// Секунды Unix: первое появление и последний повтор.
    pub at: u64,
    pub last_at: u64,
    pub count: u32,
    pub level: Level,
    pub source: String,
    /// Подсистема ядра; у модулей её нет.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub area: &'static str,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Journal {
    book: Mutex<Book>,
    changed: Notify,
}

#[derive(Debug, Default)]
struct Book {
    rev: u64,
    /// Правка, до которой включительно панели всё сказано.
    sent: u64,
    /// Журнал стёрли, а панели об этом ещё не сказали.
    cleared: bool,
    /// Время последнего повтора — по монотонным часам: время роутера прыгает при синхронизации.
    sources: BTreeMap<String, VecDeque<(Instant, Entry)>>,
}

/// Журнал процесса: пишут в него свободные функции `log`.
pub fn journal() -> &'static Journal {
    static JOURNAL: LazyLock<Journal> = LazyLock::new(Journal::default);
    &JOURNAL
}

impl Journal {
    pub fn push(&self, level: Level, source: &str, area: &'static str, mut text: String) {
        if source == CORE {
            text.truncate(text.floor_char_boundary(TEXT_MAX));
        }
        let (now, at) = (Instant::now(), unix_now());
        let mut b = lock(&self.book);
        b.rev += 1;
        let rev = b.rev;
        let list = b.sources.entry(source.to_owned()).or_default();
        let same = |(seen, e): &&mut (Instant, Entry)| {
            e.level == level && e.area == area && e.text == text && now.duration_since(*seen) <= REPEAT_AGE
        };
        if let Some((seen, e)) = list.iter_mut().rev().take(REPEAT_DEPTH).find(same) {
            (*seen, e.last_at, e.rev) = (now, at, rev);
            e.count = e.count.saturating_add(1);
        } else {
            if list.len() == if source == CORE { CORE_MAX } else { MODULE_MAX } {
                list.pop_front();
            }
            let e = Entry { id: rev, rev, at, last_at: at, count: 1, level, source: source.to_owned(), area, text };
            list.push_back((now, e));
        }
        drop(b);
        self.changed.notify_one();
    }

    /// Последняя правка и все записи, новые сверху.
    pub fn read(&self) -> (u64, Vec<Entry>) {
        let b = lock(&self.book);
        let mut all = b.after(0);
        all.reverse();
        (b.rev, all)
    }

    pub fn clear(&self) {
        let mut b = lock(&self.book);
        b.sources.clear();
        b.rev += 1;
        b.cleared = true;
        drop(b);
        self.changed.notify_one();
    }

    /// Поток `log`: `{"rev","cleared","entries"}` — всё, что изменилось с прошлого события, старое первым. Без
    /// зрителя не собирается: открывшаяся панель читает журнал целиком.
    pub async fn stream(&self, bus: Bus) {
        loop {
            self.changed.notified().await;
            tokio::time::sleep(BATCH).await;
            let viewers = bus.viewers();
            let data = {
                let mut b = lock(&self.book);
                let (from, cleared) = (b.sent, std::mem::take(&mut b.cleared));
                b.sent = b.rev;
                viewers.then(|| serde_json::json!({ "rev": b.rev, "cleared": cleared, "entries": b.after(from) }))
            };
            if let Some(data) = data {
                bus.publish(Event::Stream { name: "log".to_owned(), data });
            }
        }
    }
}

impl Book {
    /// Записи с правкой новее `rev`, по порядку появления.
    fn after(&self, rev: u64) -> Vec<Entry> {
        let mut out: Vec<Entry> = self.sources.values().flatten().map(|(_, e)| e).filter(|e| e.rev > rev).cloned().collect();
        out.sort_unstable_by_key(|e| e.id);
        out
    }
}

#[cfg(test)]
mod tests;
