//! Обрывы, на которые отпущено не больше трёх серверов (B82): у ProtonVPN список готовый, и перебирать
//! его по кругу — рвать связь там, где виноват не сервер.

use super::*;
use super::book::Episode;

/// Серверов за один обрыв. Дальше автоподмена ждёт нового повода.
pub(crate) const TRIES_MAX: usize = 3;

impl Episode {
    /// Поставлено три сервера, либо больше ставить нечего.
    pub(super) fn is_spent(&self) -> bool {
        self.empty > 0 || self.tried.len() >= TRIES_MAX
    }
}

impl Book {
    /// Туннели с пределом попыток и их ключи — по последнему чтению. Новый ключ — новый повод.
    pub(super) fn limit(&mut self, now: BTreeMap<String, String>) {
        let was = std::mem::replace(&mut self.limited, now);
        for (id, key) in was {
            if self.limited.get(&id).is_some_and(|k| *k != key) && !self.is_active(&id) {
                self.forget(&id);
            }
        }
    }

    /// Попытки обрыва кончились.
    pub(super) fn is_spent(&self, id: &str) -> bool {
        self.limited.contains_key(id) && self.episodes.get(id).is_some_and(Episode::is_spent)
    }

    /// Дорога туннеля стояла (проверка на паузе): провалы до паузы о сервере ничего не говорят.
    pub(super) fn path_was_down(&mut self, id: &str) {
        if self.limited.contains_key(id) && !self.is_active(id) {
            self.forget(id);
        }
    }

    /// Список серверов новый: кончившимся попыткам есть что поставить.
    pub fn servers_renewed(&mut self) {
        let spent: Vec<String> = self.limited.keys().filter(|id| self.is_exhausted(id)).cloned().collect();
        for id in spent {
            self.forget(&id);
        }
    }

    /// Автоподмена остановилась до нового повода: и последний сервер не заработал.
    pub fn is_exhausted(&self, id: &str) -> bool {
        self.is_spent(id) && !self.is_busy(id) && self.episodes.get(id).is_some_and(|ep| !ep.awaiting)
    }
}

/// Не в дороге ли дело. Туннель идёт через другой, а тот удалён, выключен, не поднят или сам без связи
/// (последняя проба; порога не ждём — у обоих он набирается одновременно) — новый сервер не поможет.
/// `placed` — операция уже пишет туннель: об отказе ядра она узнаёт сама.
pub(super) fn path_ok(s: &SnapshotDir, t: &Tunnel, placed: bool) -> bool {
    let failed = !placed && t.state == TunnelState::Error;
    let WanRef::Tunnel(id) = &t.wan else {
        // Роутер не поднял туннель ProtonVPN: сервер тут ни при чём.
        return !(failed && s.is_proton(&t.id));
    };
    let parent = s.raw_tunnels().iter().find(|p| p.id == *id);
    !failed
        && parent.is_some_and(|p| {
            let link = match p.check.state {
                CheckState::Off => true,
                CheckState::Paused => false,
                _ => p.check.last.as_ref().is_none_or(|l| l.cause != Some(CheckCause::NoLink)),
            };
            p.enabled && p.state != TunnelState::Error && link
        })
}
