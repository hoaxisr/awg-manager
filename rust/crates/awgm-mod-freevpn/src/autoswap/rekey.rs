//! Когда туннелю нужен новый ключ: серверы отвечают поиску чужим ключом, а туннелю — нет (B68).

use super::*;
use super::book::BAD_SWAPS_MAX;

/// Счёт одного обрыва о ключе туннеля.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct KeyTrial {
    /// Открытый ключ туннеля, о котором счёт. Другой поставил человек либо сама автоподмена.
    key: String,
    /// Поиск идёт чужим ключом, а связи у туннеля нет: только такая находка что-то говорит о ключе.
    foreign: bool,
    /// Последняя такая находка, поставленная туннелю.
    placed: Option<String>,
    /// Разные серверы, ответившие поиску и не заработавшие у туннеля.
    deaf: Vec<String>,
    /// Новый ключ за этот обрыв уже получен: второго не будет.
    renewed: bool,
}

impl KeyTrial {
    /// Туннелю ставится находка `server`. Нашли её ключом самого туннеля либо связь у него была — ключ
    /// годен, и прежний счёт о нём неверен.
    pub(super) fn placing(&mut self, server: &str) {
        self.placed = self.foreign.then(|| server.to_owned());
        if !self.foreign {
            self.deaf.clear();
        }
    }
}

/// Сервер отвечает: переехал либо без WARP. Ключ туннеля Cloudflare принял.
pub(crate) fn has_link(cause: Option<CheckCause>) -> bool {
    matches!(cause, Some(CheckCause::SkippedPlace | CheckCause::NotWarp))
}

/// Серия провалов говорит о сервере, а не об отказе ядра его применить: связи нет, правка применена.
pub(super) fn is_deaf(t: &Tunnel) -> bool {
    !has_link(t.check.last.as_ref().and_then(|l| l.cause)) && !t.stale && t.state != TunnelState::Error
}

impl Book {
    /// Поиск выбрал ключ, у туннеля — `key`; `foreign` — ищут не им, и связи у туннеля нет.
    pub fn search_key(&mut self, id: &str, key: &str, foreign: bool) {
        let Some(ep) = self.episodes.get_mut(id) else {
            return;
        };
        if ep.trial.key != key {
            ep.trial = KeyTrial { key: key.to_owned(), renewed: ep.trial.renewed, ..KeyTrial::default() };
        }
        ep.trial.foreign = foreign;
    }

    /// Поставленный сервер `server` у туннеля не заработал: операция связи не дождалась либо проверка
    /// снова провалена.
    pub fn deaf(&mut self, id: &str, server: &str) {
        let Some(trial) = self.episodes.get_mut(id).map(|ep| &mut ep.trial) else {
            return;
        };
        if trial.placed.as_deref() == Some(server)
            && trial.deaf.len() < BAD_SWAPS_MAX as usize
            && !trial.deaf.iter().any(|s| s == server)
        {
            trial.deaf.push(server.to_owned());
        }
    }

    /// Пора ли операции получить туннелю новый ключ; ответ — нынешний, который Cloudflare не принимает.
    pub fn rekey_due(&self, id: &str) -> Option<String> {
        let trial = self.episodes.get(id).filter(|_| self.is_active(id)).map(|ep| &ep.trial)?;
        let due = trial.foreign
            && !trial.renewed
            && !trial.key.is_empty()
            && trial.deaf.len() >= BAD_SWAPS_MAX as usize;
        due.then(|| trial.key.clone())
    }

    /// Новый ключ зарегистрирован.
    pub fn renewed(&mut self, id: &str) {
        if let Some(ep) = self.episodes.get_mut(id) {
            ep.trial.renewed = true;
        }
    }
}
