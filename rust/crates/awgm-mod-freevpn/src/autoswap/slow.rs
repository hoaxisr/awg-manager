//! Смена сервера у работающего туннеля из-за задержки (B87). Поиск — тот же, что у обрыва, а обрыва нет: счёт
//! провалов отсюда не растёт.

use std::time::Duration;

use tokio::time::Instant;

use super::book::Episode;
use super::*;

/// Чаще туннелю сервер быстрее не ищется.
const SLOW_EVERY: Duration = Duration::from_secs(3600);

impl Book {
    /// Серия ответов медленнее предела, последний — за `ms`.
    pub(super) fn slow(&mut self, id: &str, server: &str, ms: u32) {
        if self.is_busy(id) || self.has_episode(id) {
            return;
        }
        let mut ep = Episode::at(server);
        ep.slow = Some(ms);
        self.episodes.insert(id.to_owned(), ep);
        self.queue.push_back(id.to_owned());
    }

    /// Задержка, из-за которой туннелю ищется сервер быстрее либо поставлен нынешний.
    pub fn slow_ms(&self, id: &str) -> Option<u32> {
        self.episodes.get(id)?.slow
    }

    /// Сервер быстрее ещё ищется: туннель на прежнем.
    pub(super) fn is_seeking_faster(&self, id: &str) -> bool {
        self.slow_ms(id).is_some() && self.is_busy(id) && !self.is_placed(id)
    }
}

impl Auto {
    /// Серия медленных ответов туннеля `t`: начинает поиск, если прошлый был больше часа назад.
    pub(super) fn slow_series(&mut self, t: &Tunnel) {
        let id = t.id.to_string();
        let due = self.slow_at.get(&id).is_none_or(|at| at.elapsed() >= SLOW_EVERY);
        let ms = t.check.last.as_ref().and_then(|l| l.latency_ms);
        if due && t.check.slow && let Some(ms) = ms {
            self.book.slow(&id, &t.peer.endpoint, ms);
        }
    }

    /// Поиск по задержке начат: следующий — не раньше чем через час, чем бы этот ни кончился.
    pub(super) fn slow_started(&mut self, id: &str) {
        self.slow_at.insert(id.to_owned(), Instant::now());
    }
}
