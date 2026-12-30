//! Автоподмена сервера своих туннелей: когда нужен новый и каким поиском (B66, B82).

use std::collections::{BTreeMap, VecDeque};

use awgm_proto::check::{CheckCause, CheckState};
use awgm_proto::log;
use awgm_proto::tunnel::{Tunnel, TunnelState, WanRef};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};

use crate::api::St;
use crate::data::{ModuleData, Verdict};
use crate::error::FreeVpnError;
use crate::runtime::SnapshotDir;
use crate::scanner_exec::unix_now;

mod book;
mod limit;
mod rekey;
pub use book::{Book, Ended, Search};
pub(crate) use limit::TRIES_MAX;
pub(crate) use rekey::has_link;
#[cfg(test)]
use book::{BAD_SWAPS_MAX, SPARSE_EVERY};

// ── Исполнитель ──

/// Что разбудило исполнителя. Удалённый туннель — тоже `Changed`: решает снимок ядра.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Signal {
    /// Серия провалов (`tunnel.check`, `failed`).
    Failed(String),
    /// Туннель снова отвечает (`tunnel.check`, `recovered`).
    Recovered(String),
    Changed,
    /// Старт либо переподключение к `/events`: события могли пройти мимо.
    Sync,
}

/// Чем кончилась последняя попытка, не поставившая работающего сервера.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastAttempt {
    /// Секунды Unix.
    pub at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<CheckCause>,
    #[serde(rename = "result")]
    pub ended: Ended,
    pub error_code: String,
}

/// Автоподмена в памяти: счёт обрывов и вход исполнителя.
#[derive(Default)]
pub(crate) struct Auto {
    pub book: Book,
    pub last: BTreeMap<String, LastAttempt>,
    /// Свои туннели WARP и ProtonVPN и адреса их серверов — по последнему сведению с ядром.
    pub own: BTreeMap<String, String>,
    /// Списки городов, которые ядро не приняло; `true` — отвергло, а не промолчало: повторять незачем.
    pub refused: BTreeMap<String, (Vec<String>, bool)>,
    /// Последнее чтение туннелей не удалось, и об этом сказано.
    unread: bool,
    pub tx: Option<mpsc::UnboundedSender<Signal>>,
}

/// Одна автоподмена: каким поиском искать, каких серверов не брать и почему понадобилась.
#[derive(Debug, Clone)]
pub(crate) struct AutoRun {
    pub search: Search,
    pub tried: Vec<String>,
    pub cause: Option<CheckCause>,
    /// Город, куда сервер переехал, — при `SkippedPlace`.
    pub moved_to: Option<String>,
    /// Туннель ProtonVPN: серверы — из списка учётной записи.
    pub proton: bool,
}

/// Итог операции автоподмены.
#[derive(Debug)]
pub(crate) struct AutoEnd {
    pub ended: Ended,
    pub error_code: String,
}

impl AutoEnd {
    pub fn cancelled() -> Self {
        Self { ended: Ended::Cancelled, error_code: String::new() }
    }

    pub fn failed(e: &FreeVpnError) -> Self {
        let ended = match e {
            FreeVpnError::NoWorkingAttempt(_) | FreeVpnError::NotConnected(_) => Ended::Empty,
            FreeVpnError::KeyNotRenewed(_) => Ended::NoKey,
            // Сервер, может быть, сменён: скажет проверка.
            FreeVpnError::OutcomeUnknown(_) => Ended::Swapped,
            // Поиском занят пользователь.
            FreeVpnError::ScannerBusy(_) => Ended::Cancelled,
            _ => Ended::Failed,
        };
        Self { ended, error_code: e.code().to_owned() }
    }
}

/// Нужна ли туннелю автоподмена: он включён, она не выключена, и туннель лежит. `down` с удачной
/// последней пробой — первая удача из двух: сервер отвечает, менять его незачем. Дальше первой записи
/// (`placed`) проверка говорит уже о новом сервере, и её состояние не спрашивается. Дело в дороге — не нужна
/// никогда; у ProtonVPN — и когда сервер отвечает, а не нравится проверке, которую выбрал человек.
pub(crate) fn wanted(d: &ModuleData, s: &SnapshotDir, t: &Tunnel, placed: bool) -> bool {
    let last = t.check.last.as_ref();
    let down = t.check.state == CheckState::Down
        && last.is_none_or(|l| !(l.ok || has_link(l.cause) && s.is_proton(&t.id)));
    t.enabled
        && !d.autoswap_off.contains(&t.id.to_string())
        && limit::path_ok(s, t)
        && (placed || down)
}

/// Подменяет серверы по одному туннелю; кончается вместе с `Auto::tx`.
pub(crate) async fn run_worker(st: St, mut rx: mpsc::UnboundedReceiver<Signal>) {
    while let Some(sig) = rx.recv().await {
        let mut seen = look(&st, &sig).await;
        loop {
            let next = st.auto().book.start_next();
            let Some((id, search, tried)) = next else {
                break;
            };
            // Пока туннель ждал очереди, его проверка могла встать на паузу: упал WAN, сменили сервер.
            let now = seen.as_ref().and_then(|s| {
                let t = s.own_auto().find(|t| t.id.to_string() == id)?;
                wanted(&st.data(), s, t, false).then(|| (t, s.is_proton(&t.id)))
            });
            if let Some((now, proton)) = now {
                swap(&st, &mut rx, &id, search, tried, now, proton).await;
            } else {
                st.auto().book.ended(&id, Ended::Cancelled);
                st.publish("autoswap").await;
            }
            // Что сказала проверка за время операции, видно по её состоянию.
            seen = look(&st, &Signal::Changed).await;
        }
    }
}

/// Перечитывает туннели, сводит с ними обрывы и ставит итоги прежних подмен. Событие `failed` —
/// провал, только если туннель лежит и сейчас: оно могло прийти уже после смены сервера.
///
/// Порядок чтений важен: пока модуль пишет, адрес в снимке — ещё не окончательный.
async fn look(st: &St, sig: &Signal) -> Option<SnapshotDir> {
    let writing = st.scanner.is_create_in_flight();
    let mut data = st.data();
    // `tunnel.changed` приходит на каждый хук интерфейса: ждать нечего — читать незачем.
    if *sig == Signal::Changed && st.auto().book.is_empty() && !data.awaits_verdict() && data.renewed_keys.is_empty() {
        return None;
    }
    let snapshot = match st.snapshot(&data).await {
        Ok(s) => s,
        Err(e) => {
            if !std::mem::replace(&mut st.auto().unread, true) && !st.fetch.is_stopped() {
                log::warn(format_args!("автоподмена: туннели не прочитаны: {e}"));
            }
            return None;
        }
    };
    let mut verdicts = Vec::new();
    let mut settled = Vec::new();
    let mut closed = Vec::new();
    // Обрывы, кончившиеся у туннелей с новым ключом: следующему обрыву он снова положен.
    let mut over = Vec::new();
    let changed = {
        let mut auto = st.auto();
        auto.unread = false;
        let before = auto.book.clone();
        let own: Vec<&Tunnel> = snapshot.own_auto().collect();
        let alive = |id: &str| own.iter().any(|t| t.id.to_string() == id);
        auto.book.retain(alive);
        let limited = own.iter().filter(|t| snapshot.is_proton(&t.id));
        auto.book.limit(limited.map(|t| (t.id.to_string(), t.public_key.clone().unwrap_or_default())).collect());
        auto.last.retain(|id, _| alive(id));
        for t in own {
            let id = t.id.to_string();
            let server = &t.peer.endpoint;
            let state = t.check.state;
            let idle = !writing && !auto.book.is_active(&id);
            if data.settle_swap(&id, server) {
                settled.push((id.clone(), server.clone()));
            }
            let moved = !auto.book.follow(&id, server, idle);
            if moved {
                // Сервер сменил пользователь: прежний обрыв о новом ничего не говорит.
                auto.book.forget(&id);
                auto.last.remove(&id);
            }
            // Провалы, пока дорога стояла, о сервере ничего не говорят.
            if limit::path_down(&snapshot, t) {
                auto.book.renew(&id);
            }
            let awaits = data.awaits_verdict_of(&id, server);
            let off = !t.enabled || data.autoswap_off.contains(&id) || state == CheckState::Off;
            let back = matches!((state, sig), (CheckState::Ok, _))
                || matches!((state, sig), (CheckState::Failing, Signal::Recovered(s)) if *s == id);
            if (moved || off || back) && data.renewed_keys.contains(&id) {
                over.push(id.clone());
            }
            // Проверка выключена — обрыв кончился, как у выключенного туннеля.
            let verdict = if off {
                auto.book.forget(&id);
                match state {
                    CheckState::Ok if awaits => Some(Verdict::Works),
                    CheckState::Down if awaits => Some(Verdict::NotWorking),
                    // Туннель или проверка выключены до итога: его не будет, а запись, что ждёт его, читала бы
                    // туннели вечно.
                    _ => {
                        if awaits && (!t.enabled || state == CheckState::Off) {
                            closed.push((id.clone(), server.clone()));
                        }
                        None
                    }
                }
            } else {
                let fresh = !auto.book.has_episode(&id);
                if awaits {
                    auto.book.awaits(&id, server);
                }
                match (state, sig) {
                    _ if back => auto.book.recovered(&id),
                    (CheckState::Down, Signal::Failed(s)) if *s == id => {
                        if rekey::is_deaf(t) {
                            auto.book.deaf(&id, server);
                        }
                        auto.book.failed(&id, server)
                    }
                    (CheckState::Down, Signal::Sync) if fresh => auto.book.failed(&id, server),
                    _ => None,
                }
            };
            verdicts.extend(verdict.map(|v| (id, server.clone(), v)));
        }
        before != auto.book
    };
    let write = !verdicts.is_empty() || !settled.is_empty() || !closed.is_empty() || !over.is_empty();
    if write {
        let saved = st
            .update(move |d| {
                for (id, server) in settled {
                    d.settle_swap(&id, &server);
                }
                for (id, server, verdict) in verdicts {
                    d.set_verdict(&id, &server, verdict);
                }
                for (id, server) in closed {
                    d.close_swap(&id, &server);
                }
                for id in over {
                    d.renewed_keys.remove(&id);
                }
                Ok(())
            })
            .await;
        if let Err(e) = saved {
            log::warn(format_args!("итог автоподмены не записан: {e}"));
        }
    }
    if changed || write {
        st.publish("autoswap").await;
    }
    Some(snapshot)
}

/// Одна операция: запускает её, следит за сигналами и записывает, чем кончилась.
async fn swap(
    st: &St,
    rx: &mut mpsc::UnboundedReceiver<Signal>,
    id: &str,
    search: Search,
    tried: Vec<String>,
    now: &Tunnel,
    proton: bool,
) {
    let last = now.check.last.as_ref();
    let cause = last.and_then(|l| l.cause);
    let moved_to = last
        .filter(|l| l.cause == Some(CheckCause::SkippedPlace) && !l.colo.is_empty())
        .map(|l| l.colo.clone());
    let run = AutoRun { search, tried, cause, moved_to, proton };
    let end = match st.scanner.start_auto_swap(st.clone(), id, run, unix_now()).await {
        Ok(done) => watch_over(st, rx, id, done).await,
        Err(e) => {
            if st.auto().book.is_news(id, e.code()) {
                log::warn(format_args!("автоподмена сервера туннеля {id} не началась: {e}"));
            }
            AutoEnd::failed(&e)
        }
    };
    {
        let mut auto = st.auto();
        if end.ended == Ended::Swapped {
            auto.last.remove(id);
        } else if auto.book.is_active(id) {
            let last = LastAttempt {
                at: unix_now() as u64,
                cause,
                ended: end.ended,
                error_code: end.error_code,
            };
            auto.last.insert(id.to_owned(), last);
        }
        auto.book.ended(id, end.ended);
    }
    st.publish("autoswap").await;
}

/// Ждёт конца операции и отменяет её, если подмена больше не нужна.
async fn watch_over(
    st: &St,
    rx: &mut mpsc::UnboundedReceiver<Signal>,
    id: &str,
    mut done: oneshot::Receiver<AutoEnd>,
) -> AutoEnd {
    let mut open = true;
    loop {
        tokio::select! {
            biased;
            end = &mut done => return end.unwrap_or_else(|_| AutoEnd::cancelled()),
            sig = rx.recv(), if open => {
                let Some(sig) = sig else {
                    open = false;
                    continue;
                };
                let Some(snapshot) = look(st, &sig).await else {
                    continue;
                };
                let data = st.data();
                let (active, placed) = {
                    let auto = st.auto();
                    (auto.book.is_active(id), auto.book.is_placed(id))
                };
                let still = active
                    && snapshot
                        .own_auto()
                        .any(|t| t.id.to_string() == id && wanted(&data, &snapshot, t, placed));
                if !still {
                    st.scanner.stop_auto().await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
