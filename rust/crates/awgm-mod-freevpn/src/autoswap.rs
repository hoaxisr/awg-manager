//! Автоподмена сервера WARP: когда искать новый и каким поиском (B66).

use std::collections::{BTreeMap, VecDeque};

use awgm_proto::check::{CheckCause, CheckState};
use awgm_proto::log;
use awgm_proto::tunnel::Tunnel;
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};

use crate::api::St;
use crate::data::{ModuleData, Verdict};
use crate::error::FreeVpnError;
use crate::runtime::SnapshotDir;
use crate::scanner_exec::unix_now;

/// Редкий поиск — раз в столько серий провалов (≈ 9 минут при проверке раз в 30 с).
pub const SPARSE_EVERY: u32 = 6;
/// Столько поставленных и не заработавших серверов подряд — дальше поиск редкий.
pub const BAD_SWAPS_MAX: u32 = 3;
/// Столько пустых поисков подряд — дальше поиск редкий.
const EMPTY_MAX: u32 = 2;
/// Столько последних поставленных серверов помнит обрыв: за дни редких поисков их набрались бы сотни.
const TRIED_MAX: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Search {
    /// Первый поиск обрыва: короткий, чтобы связь вернулась быстрее.
    Fast,
    /// Короткий ничего не нашёл.
    Full,
    /// Редкий и маленький: серверов, похоже, нет ни одного.
    Short,
}

impl Search {
    /// Сколько серверов проверить.
    pub fn candidates(self) -> u32 {
        match self {
            Search::Fast => 400,
            Search::Full => 1500,
            Search::Short => 150,
        }
    }

    /// Подбирать ли маскировку, если с нынешней серверы не отвечают.
    pub fn masking(self) -> bool {
        self != Search::Short
    }
}

/// Чем кончилась операция автоподмены.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Ended {
    /// Сервер поставлен. Работает ли он, скажет проверка туннеля.
    Swapped,
    /// Ни одного годного сервера.
    Empty,
    Cancelled,
    /// Отказ процесса поиска или ядра — о серверах он ничего не говорит.
    Failed,
}

/// Обрыв одного туннеля: от первой серии провалов до успешной проверки.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Episode {
    /// Пустых поисков.
    empty: u32,
    /// Поставленных серверов, которые не заработали.
    bad_swaps: u32,
    /// Серий с последнего поиска — для редкого.
    skipped: u32,
    /// Последний из `servers` поставлен автоподменой, итога ещё нет.
    awaiting: bool,
    /// Сервер, о котором обрыв, и те, что операция ставит вместо него. Другого адреса у туннеля быть не
    /// может: его вписал человек.
    servers: Vec<String>,
    /// Серверы, которые за этот обрыв уже ставили.
    tried: Vec<String>,
    /// Код последней неудачи, о которой сказано в журнале.
    logged: Option<&'static str>,
    /// Ключом самого туннеля уже искали, пока связь была: этот поиск её рвёт.
    own_key: bool,
    /// Свободного ключа нет, а ключом туннеля искать больше нельзя: поисков не будет.
    halted: bool,
}

impl Episode {
    fn at(server: &str) -> Self {
        Self { servers: vec![server.to_owned()], ..Self::default() }
    }

    fn remember(&mut self, server: &str) {
        if !self.tried.iter().any(|t| t == server) {
            self.tried.push(server.to_owned());
            let extra = self.tried.len().saturating_sub(TRIED_MAX);
            self.tried.drain(..extra);
        }
    }

    /// `bad_swaps` — с учётом того сервера, чей итог сейчас решается.
    fn sparse(&self, bad_swaps: u32) -> bool {
        bad_swaps >= BAD_SWAPS_MAX || self.empty >= EMPTY_MAX
    }

    fn search(&self) -> Search {
        if self.sparse(self.bad_swaps) {
            Search::Short
        } else if self.empty > 0 {
            Search::Full
        } else {
            Search::Fast
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Active {
    id: String,
    /// Операция дошла до записи: состояние проверки — уже не о прежнем сервере.
    placed: bool,
    /// Ключ для поиска выбран.
    keyed: bool,
}

/// Обрывы и очередь туннелей: ищет один исполнитель, туннели — по одному. Счёт — по сериям провалов
/// из ядра, своих часов здесь нет.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    episodes: BTreeMap<String, Episode>,
    queue: VecDeque<String>,
    active: Option<Active>,
}

impl Book {
    fn is_busy(&self, id: &str) -> bool {
        self.is_active(id) || self.is_queued(id)
    }

    pub fn is_active(&self, id: &str) -> bool {
        self.active.as_ref().is_some_and(|a| a.id == id)
    }

    pub fn is_queued(&self, id: &str) -> bool {
        self.queue.iter().any(|q| q == id)
    }

    /// Обрывов нет.
    pub fn is_empty(&self) -> bool {
        self.episodes.is_empty()
    }

    pub fn has_episode(&self, id: &str) -> bool {
        self.episodes.contains_key(id)
    }

    /// Дошла ли операция туннеля до записи.
    fn is_placed(&self, id: &str) -> bool {
        self.active.as_ref().is_some_and(|a| a.id == id && a.placed)
    }

    /// Сверяет обрыв с нынешним сервером туннеля; `false` — такого модуль не ставил. `idle` — модуль ничего
    /// не пишет: адрес окончательный.
    pub fn follow(&mut self, id: &str, server: &str, idle: bool) -> bool {
        let Some(ep) = self.episodes.get_mut(id) else {
            return true;
        };
        if !ep.servers.iter().any(|s| s == server) {
            return false;
        }
        if idle {
            // Ждали итога другого сервера, а он не встал: смена негодная, но итога у неё не будет.
            if ep.awaiting && ep.servers.last().is_some_and(|s| s != server) {
                ep.awaiting = false;
                ep.bad_swaps += 1;
            }
            ep.servers = vec![server.to_owned()];
        }
        true
    }

    /// Операция сейчас сменит `old` на `new`. `false` — нельзя: обрыва больше нет либо сервер не тот, что
    /// она оставила, — его сменил человек.
    pub fn placing(&mut self, id: &str, old: &str, new: &str) -> bool {
        let Some(active) = self.active.as_mut().filter(|a| a.id == id) else {
            return false;
        };
        let Some(ep) = self.episodes.get_mut(id) else {
            return false;
        };
        if ep.servers.last().is_none_or(|s| s != old) {
            return false;
        }
        active.placed = true;
        ep.servers.push(new.to_owned());
        true
    }

    /// Ядро сервер не приняло: туннель на прежнем, а о новом это ничего не говорит.
    pub fn not_placed(&mut self, id: &str) {
        if self.is_active(id)
            && let Some(ep) = self.episodes.get_mut(id)
        {
            ep.servers.pop();
        }
    }

    /// Серия провалов туннеля с сервером `server`; ответ — итог прежней подмены, если он ждал. Уже ищется
    /// или ждёт очереди — не считается.
    pub fn failed(&mut self, id: &str, server: &str) -> Option<Verdict> {
        if self.is_busy(id) {
            return None;
        }
        let ep = self.episodes.entry(id.to_owned()).or_insert_with(|| Episode::at(server));
        let verdict = std::mem::take(&mut ep.awaiting).then_some(Verdict::NotWorking);
        if verdict.is_some() {
            ep.bad_swaps += 1;
        }
        ep.skipped = (ep.skipped + 1).min(SPARSE_EVERY);
        if !ep.sparse(ep.bad_swaps) || ep.skipped == SPARSE_EVERY {
            self.queue.push_back(id.to_owned());
        }
        verdict
    }

    /// Поиск выбрал ключ: `own` — самого туннеля, `link` — связь у обрыва есть (`skipped_place`,
    /// `not_warp`). Ключом туннеля связь рвётся, и за обрыв с рабочей связью так ищут один раз: `false` —
    /// уже искали, поиска нет. `next_in` пуст с этого единственного поиска, пока не найдётся свободный ключ.
    pub fn key_turn(&mut self, id: &str, own: bool, link: bool) -> bool {
        let Some(ep) = self.episodes.get_mut(id) else {
            return true;
        };
        ep.halted = own && link;
        let refused = ep.halted && ep.own_key;
        ep.own_key |= ep.halted;
        if let Some(active) = self.active.as_mut().filter(|a| a.id == id) {
            active.keyed = !refused;
        }
        !refused
    }

    /// Поиска, скорее всего, не будет: свободного ключа в прошлый раз не было, а нынешняя операция его ещё
    /// не нашла. Человеку о ней не говорят, иначе «ищем» мигало бы на каждой серии провалов.
    pub fn is_quiet(&self, id: &str) -> bool {
        self.episodes.get(id).is_some_and(|ep| ep.halted)
            && !self.active.as_ref().is_some_and(|a| a.id == id && a.keyed)
    }

    /// Проверка прошла: обрыв кончился.
    pub fn recovered(&mut self, id: &str) -> Option<Verdict> {
        self.queue.retain(|q| q != id);
        let ep = self.episodes.remove(id)?;
        ep.awaiting.then_some(Verdict::Works)
    }

    /// Следующий туннель на поиск: id, размер поиска, серверы, которых не брать.
    pub fn start_next(&mut self) -> Option<(String, Search, Vec<String>)> {
        if self.active.is_some() {
            return None;
        }
        let id = self.queue.pop_front()?;
        // Кого в очереди нет, у того нет и обрыва.
        let ep = self.episodes.get(&id)?;
        let next = (id.clone(), ep.search(), ep.tried.clone());
        self.active = Some(Active { id, placed: false, keyed: false });
        Some(next)
    }

    /// Поиск кончился. Отмена и отказ до записи счёта не меняют: следующая серия повторит тот же поиск.
    /// Отказ после записи — негодная смена, пока проверка не скажет обратного: ядро, которое не применяет
    /// ни одной правки, иначе получало бы новую с каждой серией.
    pub fn ended(&mut self, id: &str, e: Ended) {
        if !self.is_active(id) {
            return;
        }
        self.active = None;
        let Some(ep) = self.episodes.get_mut(id) else {
            return;
        };
        for server in ep.servers.clone().iter().skip(1) {
            ep.remember(server);
        }
        match e {
            Ended::Swapped | Ended::Failed if ep.servers.len() > 1 => {
                ep.awaiting = true;
                ep.skipped = 0;
            }
            Ended::Empty => {
                ep.empty += 1;
                ep.skipped = 0;
            }
            Ended::Swapped | Ended::Cancelled | Ended::Failed => {}
        }
    }

    /// Сервер `endpoint` поставлен автоподменой и ждёт итога. Говорит об этом история смен: операция
    /// могла не успеть — запись дошла уже после отмены, либо модуль перезапущен.
    pub fn awaits(&mut self, id: &str, endpoint: &str) {
        let ep = self.episodes.entry(id.to_owned()).or_insert_with(|| Episode::at(endpoint));
        ep.awaiting = true;
        ep.remember(endpoint);
    }

    /// Нужна ли строка журнала о неудаче: одна и та же повторяется с каждой серией провалов, пока
    /// туннель лежит.
    pub fn is_news(&mut self, id: &str, code: &'static str) -> bool {
        self.episodes.get_mut(id).is_none_or(|ep| ep.logged.replace(code) != Some(code))
    }

    /// Туннеля нет, он выключен, либо сервер сменил пользователь.
    pub fn forget(&mut self, id: &str) {
        self.queue.retain(|q| q != id);
        self.episodes.remove(id);
        if self.is_active(id) {
            self.active = None;
        }
    }

    /// Оставляет только туннели, для которых `keep` — `true`.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.queue.retain(|id| keep(id));
        self.episodes.retain(|id, _| keep(id));
        self.active = self.active.take().filter(|a| keep(&a.id));
    }

    /// Через сколько серий провалов начнётся следующий поиск; `None` — обрыва нет, поиск уже идёт или
    /// ждёт очереди либо искать нечем (`key_turn`).
    pub fn next_in(&self, id: &str) -> Option<u32> {
        if self.is_busy(id) {
            return None;
        }
        let ep = self.episodes.get(id).filter(|ep| !ep.halted)?;
        if ep.sparse(ep.bad_swaps + u32::from(ep.awaiting)) {
            Some((SPARSE_EVERY - ep.skipped).max(1))
        } else {
            Some(1)
        }
    }
}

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
    /// Свои туннели WARP и адреса их серверов — по последнему сведению с ядром.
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
/// (`placed`) проверка говорит уже о новом сервере, и её состояние не спрашивается.
pub(crate) fn wanted(d: &ModuleData, t: &Tunnel, placed: bool) -> bool {
    let down = t.check.state == CheckState::Down && t.check.last.as_ref().is_none_or(|l| !l.ok);
    t.enabled && !d.autoswap_off.contains(&t.id.to_string()) && (placed || down)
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
            let now = seen.iter().flat_map(|s| s.own_warp()).find(|t| t.id.to_string() == id);
            if let Some(now) = now.filter(|t| wanted(&st.data(), t, false)) {
                swap(&st, &mut rx, &id, search, tried, now).await;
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
    if *sig == Signal::Changed && st.auto().book.is_empty() && !data.awaits_verdict() {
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
    let changed = {
        let mut auto = st.auto();
        auto.unread = false;
        let before = auto.book.clone();
        let own: Vec<&Tunnel> = snapshot.own_warp().collect();
        let alive = |id: &str| own.iter().any(|t| t.id.to_string() == id);
        auto.book.retain(alive);
        auto.last.retain(|id, _| alive(id));
        for t in own {
            let id = t.id.to_string();
            let server = &t.peer.endpoint;
            let state = t.check.state;
            let idle = !writing && !auto.book.is_active(&id);
            if data.settle_swap(&id, server) {
                settled.push((id.clone(), server.clone()));
            }
            if !auto.book.follow(&id, server, idle) {
                // Сервер сменил пользователь: прежний обрыв о новом ничего не говорит.
                auto.book.forget(&id);
                auto.last.remove(&id);
            }
            let awaits = data.awaits_verdict_of(&id, server);
            // Проверка выключена — обрыв кончился, как у выключенного туннеля.
            let verdict = if !t.enabled || data.autoswap_off.contains(&id) || state == CheckState::Off {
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
                    (CheckState::Ok, _) => auto.book.recovered(&id),
                    (CheckState::Failing, Signal::Recovered(s)) if *s == id => {
                        auto.book.recovered(&id)
                    }
                    (CheckState::Down, Signal::Failed(s)) if *s == id => {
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
    let write = !verdicts.is_empty() || !settled.is_empty() || !closed.is_empty();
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
) {
    let last = now.check.last.as_ref();
    let cause = last.and_then(|l| l.cause);
    let moved_to = last
        .filter(|l| l.cause == Some(CheckCause::SkippedPlace) && !l.colo.is_empty())
        .map(|l| l.colo.clone());
    let run = AutoRun { search, tried, cause, moved_to };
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
                        .own_warp()
                        .any(|t| t.id.to_string() == id && wanted(&data, t, placed));
                if !still {
                    st.scanner.stop_auto().await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "t-a";
    const B: &str = "t-b";
    const S: &str = "s0";

    /// Операция туннеля `A` ставит `servers` один за другим.
    fn place(b: &mut Book, servers: &[&str]) {
        for new in servers {
            let old = b.episodes[A].servers.last().unwrap().clone();
            assert!(b.placing(A, &old, new));
        }
    }

    /// Серия провалов, начавшийся по ней поиск и его конец; `None` — поиска не было.
    fn round(b: &mut Book, e: Ended, placed: &[&str]) -> Option<Search> {
        b.failed(A, S);
        let (id, search, _) = b.start_next()?;
        assert_eq!(id, A);
        place(b, placed);
        b.ended(A, e);
        let now = b.episodes[A].servers.last().unwrap().clone();
        assert!(b.follow(A, &now, true));
        Some(search)
    }

    // B66, вопрос 1: WARP закрыт целиком. Мутация: `skipped` не считать / шаг растёт с каждым пустым
    // поиском → красный.
    #[test]
    fn closed_warp_search_sequence() {
        let mut b = Book::default();
        let got: Vec<(u32, Search)> = (1..=20)
            .filter_map(|n| Some((n, round(&mut b, Ended::Empty, &[])?)))
            .collect();
        assert_eq!(
            got,
            [
                (1, Search::Fast),
                (2, Search::Full),
                (8, Search::Short),
                (14, Search::Short),
                (20, Search::Short)
            ]
        );
    }

    // Мутация: перепутать размеры / подбор у короткого → красный.
    #[test]
    fn search_sizes() {
        let sizes = [Search::Fast, Search::Full, Search::Short].map(|s| (s.candidates(), s.masking()));
        assert_eq!(sizes, [(400, true), (1500, true), (150, false)]);
    }

    #[test]
    fn first_failed_queues_fast() {
        let mut b = Book::default();
        assert_eq!(b.failed(A, S), None);
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec![])));
    }

    // Мутация: без проверки очереди → туннель в ней дважды, красный.
    #[test]
    fn failed_twice_queues_once() {
        let mut b = Book::default();
        b.failed(A, S);
        b.failed(A, S);
        b.start_next().unwrap();
        b.ended(A, Ended::Cancelled);
        assert_eq!(b.start_next(), None);
    }

    // Мутация: считать серию во время поиска → следующий редкий поиск раньше, красный.
    #[test]
    fn failed_while_active_is_dropped() {
        let mut b = Book::default();
        round(&mut b, Ended::Empty, &[]);
        b.failed(A, S);
        b.start_next().unwrap();
        for _ in 0..4 {
            assert_eq!(b.failed(A, S), None);
        }
        b.ended(A, Ended::Empty);
        assert_eq!(b.start_next(), None);
        assert_eq!(b.next_in(A), Some(SPARSE_EVERY));
    }

    // Мутация: ждать `recovered` / не помнить поставленные → красный.
    #[test]
    fn bad_swap_replaces_again() {
        let mut b = Book::default();
        round(&mut b, Ended::Swapped, &["s1", "s2"]);
        assert_eq!(b.failed(A, S), Some(Verdict::NotWorking));
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec!["s1".to_owned(), "s2".to_owned()])));
    }

    // Мутация: хранить все / забывать новые → красный.
    #[test]
    fn tried_servers_are_bounded() {
        let mut b = Book::default();
        for n in 0..40 {
            round(&mut b, Ended::Cancelled, &[&n.to_string()]);
        }
        let want: Vec<String> = (8..40).map(|n| n.to_string()).collect();
        assert_eq!(b.episodes[A].tried, want);
    }

    // Мутация: порог 4 / `bad_swaps` не растёт → красный.
    #[test]
    fn three_bad_swaps_go_sparse() {
        let mut b = Book::default();
        for _ in 0..BAD_SWAPS_MAX {
            assert_eq!(round(&mut b, Ended::Swapped, &["s"]), Some(Search::Fast));
        }
        assert_eq!(b.next_in(A), Some(SPARSE_EVERY));
        for n in 1..SPARSE_EVERY {
            let verdict = b.failed(A, S);
            assert!(!b.is_queued(A), "{n}");
            assert_eq!(verdict.is_some(), n == 1, "итог — один раз");
        }
        assert_eq!(round(&mut b, Ended::Empty, &[]), Some(Search::Short));
    }

    // Сервер записан, а операция кончилась отказом: негодная смена, остался он у туннеля или нет, — и
    // считается один раз. Мутации: не считать / считать и в `ended`, и по серии провалов → красный.
    #[test]
    fn three_refusals_after_write_go_sparse() {
        for stays in [false, true] {
            let mut b = Book::default();
            for n in 0..BAD_SWAPS_MAX {
                assert_eq!(b.next_in(A).unwrap_or(1), 1, "{n}");
                b.failed(A, S);
                assert_eq!(b.start_next().map(|(_, search, _)| search), Some(Search::Fast), "{n}");
                place(&mut b, &["s1"]);
                b.ended(A, Ended::Failed);
                assert!(b.follow(A, if stays { "s1" } else { S }, true));
            }
            assert_eq!(b.next_in(A), Some(SPARSE_EVERY), "{stays}");
        }
    }

    // Мутация: не удалять обрыв → красный.
    #[test]
    fn recovered_closes_episode() {
        let mut b = Book::default();
        round(&mut b, Ended::Empty, &[]);
        round(&mut b, Ended::Swapped, &["s"]);
        assert_eq!(b.recovered(A), Some(Verdict::Works));
        assert_eq!(b.recovered(A), None);
        assert_eq!((b.has_episode(A), b.next_in(A)), (false, None));
        b.failed(A, S);
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec![])));
        b.ended(A, Ended::Empty);
        assert_eq!(b.recovered(A), None, "сервера не ставили");
        // Ответил во время поиска: конец поиска обрыва не возвращает.
        b.failed(A, S);
        b.start_next().unwrap();
        b.recovered(A);
        b.ended(A, Ended::Swapped);
        assert!(!b.has_episode(A));
    }

    // Связь вернулась, пока туннель ждал очереди: искать нечего. Мутация: не чистить очередь → красный.
    #[test]
    fn recovered_leaves_queue() {
        let mut b = Book::default();
        b.failed(A, S);
        b.failed(B, S);
        b.recovered(A);
        assert_eq!(b.start_next().unwrap().0, B, "следующего не заслоняет");
    }

    // Мутация: выдавать при занятом исполнителе / общий счёт → красный.
    #[test]
    fn two_tunnels_one_at_a_time() {
        let mut b = Book::default();
        round(&mut b, Ended::Empty, &["s"]);
        b.failed(A, S);
        b.failed(B, S);
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Full, vec!["s".to_owned()])));
        assert_eq!(b.start_next(), None);
        b.ended(B, Ended::Empty);
        assert_eq!(b.start_next(), None, "конец чужого поиска места не освобождает");
        b.ended(A, Ended::Empty);
        assert_eq!(b.start_next(), Some((B.to_owned(), Search::Fast, vec![])));
    }

    // Мутация: `ended` заводит обрыв заново / не чистить очередь → красный.
    #[test]
    fn forget_active_and_queued() {
        let mut b = Book::default();
        b.failed(A, S);
        b.failed(B, S);
        b.start_next().unwrap();
        b.forget(B);
        b.forget(A);
        assert!(!b.is_active(A), "по этому операция узнаёт, что не нужна");
        b.ended(A, Ended::Swapped);
        assert_eq!((b.has_episode(A), b.has_episode(B)), (false, false));
        assert_eq!(b.start_next(), None);
        b.failed(A, S);
        assert!(b.is_queued(A));
        b.failed(B, S);
        b.forget(A);
        assert_eq!(b.start_next().unwrap().0, B, "следующего не заслоняет");
    }

    // Мутация: обнулять `skipped` при выдаче → следующий поиск через шесть серий, красный.
    #[test]
    fn cancelled_keeps_size() {
        let mut b = Book::default();
        for e in [Ended::Cancelled, Ended::Failed] {
            assert_eq!(round(&mut b, e, &[]), Some(Search::Fast));
        }
        round(&mut b, Ended::Empty, &[]);
        assert_eq!(round(&mut b, Ended::Cancelled, &["s"]), Some(Search::Full));
        assert_eq!(round(&mut b, Ended::Empty, &[]), Some(Search::Full));
        for _ in 1..SPARSE_EVERY {
            assert_eq!(round(&mut b, Ended::Empty, &[]), None);
        }
        for e in [Ended::Failed, Ended::Cancelled, Ended::Empty] {
            assert_eq!(b.next_in(A), Some(1));
            assert_eq!(round(&mut b, e, &[]), Some(Search::Short));
        }
        assert_eq!(b.next_in(A), Some(SPARSE_EVERY));
        b.failed(A, S);
        assert_eq!(b.episodes[A].tried, ["s"], "поставленный до отмены помнится");
    }

    // Мутация: считать прошедшие серии вместо оставшихся → красный.
    #[test]
    fn next_in_counts_down() {
        let mut b = Book::default();
        assert_eq!(b.next_in(A), None);
        b.failed(A, S);
        assert_eq!(b.next_in(A), None, "ждёт очереди");
        b.start_next().unwrap();
        assert_eq!(b.next_in(A), None, "идёт");
        b.ended(A, Ended::Empty);
        assert_eq!(b.next_in(A), Some(1));
        round(&mut b, Ended::Empty, &[]);
        for left in (1..=SPARSE_EVERY).rev() {
            assert_eq!(b.next_in(A), Some(left));
            b.failed(A, S);
        }
        assert_eq!(b.next_in(A), None);
    }

    // B67. Мутация: новую причину считать повтором → красный.
    #[test]
    fn another_reason_is_news() {
        let mut b = Book::default();
        b.failed(A, S);
        let got: Vec<bool> = ["x", "x", "y", "y", "x"].map(|code| b.is_news(A, code)).into();
        assert_eq!(got, [true, false, true, false, true]);
    }

    // B67: адреса, которого модуль не ставил, обрыв не знает. Мутация: `follow` всегда `true` / не сверять
    // прежний адрес перед записью → красный.
    #[test]
    fn servers_of_others_are_seen() {
        let mut b = Book::default();
        assert!(b.follow(A, "x", true), "обрыва нет");
        b.failed(A, S);
        assert!(!b.placing(A, S, "s1"), "операция не идёт");
        b.start_next().unwrap();
        assert!(!b.is_placed(A));
        assert!(!b.placing(A, "x", "s1"));
        place(&mut b, &["s1"]);
        assert!(b.is_placed(A));
        // Запись ещё в пути: адрес может быть любым из двух.
        assert!(b.follow(A, S, false) && b.follow(A, "s1", false));
        assert!(!b.follow(A, "x", false));
        b.ended(A, Ended::Cancelled);
        assert!(b.follow(A, "s1", true));
        assert!(!b.follow(A, S, true), "прежний вернул человек");
        b.forget(A);
        assert!(!b.placing(A, "s1", "s2"));
    }

    // Сервер не встал: ядро отвергло запись либо молчит о ней, а в снимке прежний. Итога ждать не о чем.
    // Мутация: не убирать отвергнутый / ждать итога прежнего → красный.
    #[test]
    fn server_that_did_not_land() {
        let mut b = Book::default();
        b.failed(A, S);
        b.start_next().unwrap();
        place(&mut b, &["s1", "s2"]);
        b.not_placed(A);
        b.ended(A, Ended::Failed);
        assert_eq!(b.episodes[A].tried, ["s1"]);
        assert!(b.follow(A, "s1", true));
        b.failed(A, S);
        b.start_next().unwrap();
        place(&mut b, &["s3"]);
        b.ended(A, Ended::Swapped);
        assert!(b.follow(A, "s1", true));
        assert_eq!(b.failed(A, S), None);
        assert!(b.is_queued(A));
    }

    // Итог сервера, о котором операция не сказала. Мутация: `awaits` только у живого обрыва → красный.
    #[test]
    fn awaits_without_an_operation() {
        let mut b = Book::default();
        b.awaits(A, "s");
        b.awaits(A, "s");
        assert_eq!(b.failed(A, S), Some(Verdict::NotWorking));
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec!["s".to_owned()])));
        b.awaits(B, "s");
        assert_eq!(b.recovered(B), Some(Verdict::Works));
    }

    // M2: ключом самого туннеля при рабочей связи ищут один раз за обрыв; свободный ключ снимает запрет;
    // без связи (`no_link`) ничего не меняется. Мутации: `link` игнорируется → второй вызов `false` и при
    // `no_link`; `halted` не снимается → после свободного ключа `next_in` пуст; красный.
    #[test]
    fn own_key_once_per_outage_with_link() {
        let mut b = Book::default();
        assert!(b.key_turn(A, true, true), "обрыва нет");
        b.failed(A, S);
        b.start_next().unwrap();
        b.ended(A, Ended::Cancelled);
        assert!(b.key_turn(A, true, false) && b.key_turn(A, true, false), "связи не было");
        assert!(!b.is_quiet(A));
        b.failed(A, S);
        b.start_next().unwrap();
        assert!(b.key_turn(A, true, true) && !b.is_quiet(A), "единственный поиск виден");
        b.ended(A, Ended::Empty);
        assert_eq!(b.next_in(A), None, "следующего не будет");
        b.failed(A, S);
        assert!(b.is_quiet(A));
        b.start_next().unwrap();
        assert!(b.is_quiet(A), "ключ не выбран");
        assert!(!b.key_turn(A, true, true) && b.is_quiet(A));
        b.ended(A, Ended::Failed);
        assert!(b.key_turn(A, false, true), "свободный ключ");
        assert_eq!(b.next_in(A), Some(1));
        assert!(!b.key_turn(A, true, true), "ключ туннеля — снова нельзя");
        b.recovered(A);
        b.failed(A, S);
        assert!(b.key_turn(A, true, true), "новый обрыв");
    }
}
