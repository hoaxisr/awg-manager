//! Обрывы, на которые отпущено не больше трёх серверов (B82): у ProtonVPN список готовый, и перебирать
//! его по кругу — рвать связь там, где виноват не сервер.

use super::*;
use super::book::Episode;

/// Серверов за один обрыв. Дальше автоподмена ждёт нового повода.
pub(crate) const TRIES_MAX: usize = 3;

impl Episode {
    /// Поставлено три сервера, либо больше ставить нечего.
    pub(super) fn is_spent(&self) -> bool {
        !self.renewed && (self.empty > 0 || self.tried.len() >= TRIES_MAX)
    }

    /// Начинает счёт заново, если повод был: прежние неудачи о нынешнем положении не говорят.
    pub(super) fn start_over(&mut self) {
        if self.renewed {
            let servers = std::mem::take(&mut self.servers);
            *self = Self::default();
            self.servers = servers;
        }
    }
}

impl Book {
    /// Туннели с пределом попыток и их ключи — по последнему чтению. Новый ключ — новый повод.
    pub(super) fn limit(&mut self, now: BTreeMap<String, String>) {
        let was = std::mem::replace(&mut self.limited, now);
        for (id, key) in was {
            if self.limited.get(&id).is_some_and(|k| *k != key) {
                self.renew(&id);
            }
        }
    }

    /// Новый повод у туннеля с пределом: ключ, список серверов, стоявшая дорога. Остальным он не нужен. Счёт
    /// начнётся заново со следующей серии: сейчас операция может ещё идти, а поставленный сервер — ждать итога.
    pub(super) fn renew(&mut self, id: &str) {
        if self.limited.contains_key(id)
            && let Some(ep) = self.episodes.get_mut(id)
        {
            ep.renewed = true;
        }
    }

    /// Попытки обрыва кончились.
    pub(super) fn is_spent(&self, id: &str) -> bool {
        self.limited.contains_key(id) && self.episodes.get(id).is_some_and(Episode::is_spent)
    }

    /// Список серверов новый: попыткам снова есть что ставить.
    pub fn servers_renewed(&mut self) {
        for id in self.limited.keys().cloned().collect::<Vec<_>>() {
            self.renew(&id);
        }
    }

    /// Автоподмена остановилась до нового повода: и последний сервер не заработал.
    pub fn is_exhausted(&self, id: &str) -> bool {
        self.is_spent(id) && !self.is_busy(id) && self.episodes.get(id).is_some_and(|ep| !ep.awaiting)
    }
}

/// Стоит ли туннель из-за дороги. Проверка на паузе и тогда, когда ядро ещё применяет правку: дорогу от неё
/// отличает причина последней пробы — у ждущей правки пробы нет.
pub(super) fn path_down(s: &SnapshotDir, t: &Tunnel) -> bool {
    let no_link = t.check.last.as_ref().is_some_and(|l| l.cause == Some(CheckCause::NoLink));
    t.check.state == CheckState::Paused && (no_link || !path_ok(s, t))
}

/// Не в дороге ли дело. Туннель идёт через другой, а тот удалён, выключен, не поднят или сам без связи
/// (последняя проба; порога не ждём — у обоих он набирается одновременно) — новый сервер не поможет. О самом
/// туннеле не спрашивается: неподнятый лежащим не бывает, проверка у него на паузе.
pub(super) fn path_ok(s: &SnapshotDir, t: &Tunnel) -> bool {
    let WanRef::Tunnel(id) = &t.wan else {
        return true;
    };
    s.raw_tunnels().iter().find(|p| p.id == *id).is_some_and(|p| {
        let link = match p.check.state {
            CheckState::Off => true,
            CheckState::Paused => false,
            _ => p.check.last.as_ref().is_none_or(|l| l.cause != Some(CheckCause::NoLink)),
        };
        p.enabled && p.state != TunnelState::Error && link
    })
}
