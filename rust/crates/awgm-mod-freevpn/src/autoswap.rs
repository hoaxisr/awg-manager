//! Автоподмена сервера WARP: когда искать новый и каким поиском (B66).

use std::collections::{BTreeMap, VecDeque};

use crate::data::Verdict;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// Сервер поставлен. Работает ли он, скажет проверка туннеля.
    Swapped,
    /// Ни одного годного сервера.
    Empty,
    Cancelled,
    /// Отказ процесса поиска или ядра — о серверах он ничего не говорит.
    Failed,
}

/// Что вышло из серии провалов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed {
    pub queued: bool,
    /// Итог прежней подмены, если он ждал.
    pub verdict: Option<Verdict>,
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
    /// Сервер поставлен, итога ещё нет.
    awaiting: bool,
    /// Серверы, которые за этот обрыв уже ставили.
    tried: Vec<String>,
}

impl Episode {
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

/// Обрывы и очередь туннелей: ищет один исполнитель, туннели — по одному. Счёт — по сериям провалов
/// из ядра, своих часов здесь нет.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    episodes: BTreeMap<String, Episode>,
    queue: VecDeque<String>,
    active: Option<String>,
}

impl Book {
    fn is_busy(&self, id: &str) -> bool {
        self.is_active(id) || self.is_queued(id)
    }

    pub fn is_active(&self, id: &str) -> bool {
        self.active.as_deref() == Some(id)
    }

    pub fn is_queued(&self, id: &str) -> bool {
        self.queue.iter().any(|q| q == id)
    }

    pub fn has_episode(&self, id: &str) -> bool {
        self.episodes.contains_key(id)
    }

    /// Серия провалов туннеля. Уже ищется или ждёт очереди — не считается.
    pub fn failed(&mut self, id: &str) -> Failed {
        if self.is_busy(id) {
            return Failed { queued: false, verdict: None };
        }
        let ep = self.episodes.entry(id.to_owned()).or_default();
        let verdict = std::mem::take(&mut ep.awaiting).then_some(Verdict::NotWorking);
        if verdict.is_some() {
            ep.bad_swaps += 1;
        }
        ep.skipped = (ep.skipped + 1).min(SPARSE_EVERY);
        let queued = !ep.sparse(ep.bad_swaps) || ep.skipped == SPARSE_EVERY;
        if queued {
            self.queue.push_back(id.to_owned());
        }
        Failed { queued, verdict }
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
        let ep = self.episodes.entry(id.clone()).or_default();
        let next = (id.clone(), ep.search(), ep.tried.clone());
        self.active = Some(id);
        Some(next)
    }

    /// Поиск кончился; `placed` — серверы, которые он поставил, в том числе не ответившие.
    /// Отмена и отказ счёта не меняют: следующая серия повторит тот же поиск.
    pub fn ended(&mut self, id: &str, e: Ended, placed: Vec<String>) {
        if !self.is_active(id) {
            return;
        }
        self.active = None;
        let Some(ep) = self.episodes.get_mut(id) else {
            return;
        };
        for server in placed {
            ep.remember(&server);
        }
        match e {
            Ended::Swapped => {
                ep.awaiting = true;
                ep.skipped = 0;
            }
            Ended::Empty => {
                ep.empty += 1;
                ep.skipped = 0;
            }
            Ended::Cancelled | Ended::Failed => {}
        }
    }

    /// Сервер `endpoint` поставлен автоподменой и ждёт итога. Говорит об этом история смен: операция
    /// могла не успеть — запись дошла уже после отмены, либо модуль перезапущен.
    pub fn awaits(&mut self, id: &str, endpoint: &str) {
        let ep = self.episodes.entry(id.to_owned()).or_default();
        ep.awaiting = true;
        ep.remember(endpoint);
    }

    /// Туннеля нет, он выключен, либо сервер сменил пользователь.
    pub fn forget(&mut self, id: &str) {
        self.queue.retain(|q| q != id);
        self.episodes.remove(id);
        if self.is_active(id) {
            self.active = None;
        }
    }

    /// Через сколько серий провалов начнётся следующий поиск; `None` — обрыва нет либо поиск уже
    /// идёт или ждёт очереди.
    pub fn next_in(&self, id: &str) -> Option<u32> {
        if self.is_busy(id) {
            return None;
        }
        let ep = self.episodes.get(id)?;
        if ep.sparse(ep.bad_swaps + u32::from(ep.awaiting)) {
            Some((SPARSE_EVERY - ep.skipped).max(1))
        } else {
            Some(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "t-a";
    const B: &str = "t-b";

    /// Серия провалов, начавшийся по ней поиск и его конец; `None` — поиска не было.
    fn round(b: &mut Book, e: Ended, placed: &[&str]) -> Option<Search> {
        b.failed(A);
        let (id, search, _) = b.start_next()?;
        assert_eq!(id, A);
        b.ended(A, e, placed.iter().map(|s| (*s).to_owned()).collect());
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
        assert_eq!(b.failed(A), Failed { queued: true, verdict: None });
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec![])));
    }

    // Мутация: без проверки очереди → туннель в ней дважды, красный.
    #[test]
    fn failed_twice_queues_once() {
        let mut b = Book::default();
        b.failed(A);
        assert!(!b.failed(A).queued);
        b.start_next().unwrap();
        b.ended(A, Ended::Cancelled, vec![]);
        assert_eq!(b.start_next(), None);
    }

    // Мутация: считать серию во время поиска → следующий редкий поиск раньше, красный.
    #[test]
    fn failed_while_active_is_dropped() {
        let mut b = Book::default();
        round(&mut b, Ended::Empty, &[]);
        b.failed(A);
        b.start_next().unwrap();
        for _ in 0..4 {
            assert_eq!(b.failed(A), Failed { queued: false, verdict: None });
        }
        b.ended(A, Ended::Empty, vec![]);
        assert_eq!(b.start_next(), None);
        assert_eq!(b.next_in(A), Some(SPARSE_EVERY));
    }

    // Мутация: ждать `recovered` / не помнить поставленные → красный.
    #[test]
    fn bad_swap_replaces_again() {
        let mut b = Book::default();
        round(&mut b, Ended::Swapped, &["s1", "s2"]);
        assert_eq!(b.failed(A), Failed { queued: true, verdict: Some(Verdict::NotWorking) });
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
            let f = b.failed(A);
            assert!(!f.queued, "{n}");
            assert_eq!(f.verdict.is_some(), n == 1, "итог — один раз");
        }
        assert_eq!(round(&mut b, Ended::Empty, &[]), Some(Search::Short));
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
        b.failed(A);
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec![])));
        b.ended(A, Ended::Empty, vec![]);
        assert_eq!(b.recovered(A), None, "сервера не ставили");
        // Ответил во время поиска: конец поиска обрыва не возвращает.
        b.failed(A);
        b.start_next().unwrap();
        b.recovered(A);
        b.ended(A, Ended::Swapped, vec!["s".to_owned()]);
        assert!(!b.has_episode(A));
    }

    // Связь вернулась, пока туннель ждал очереди: искать нечего. Мутация: не чистить очередь → красный.
    #[test]
    fn recovered_leaves_queue() {
        let mut b = Book::default();
        b.failed(A);
        b.recovered(A);
        assert_eq!(b.start_next(), None);
    }

    // Мутация: выдавать при занятом исполнителе / общий счёт → красный.
    #[test]
    fn two_tunnels_one_at_a_time() {
        let mut b = Book::default();
        round(&mut b, Ended::Empty, &["s"]);
        b.failed(A);
        b.failed(B);
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Full, vec!["s".to_owned()])));
        assert_eq!(b.start_next(), None);
        b.ended(B, Ended::Empty, vec![]);
        assert_eq!(b.start_next(), None, "конец чужого поиска места не освобождает");
        b.ended(A, Ended::Empty, vec![]);
        assert_eq!(b.start_next(), Some((B.to_owned(), Search::Fast, vec![])));
    }

    // Мутация: `ended` заводит обрыв заново / не чистить очередь → красный.
    #[test]
    fn forget_active_and_queued() {
        let mut b = Book::default();
        b.failed(A);
        b.failed(B);
        b.start_next().unwrap();
        b.forget(B);
        b.forget(A);
        b.ended(A, Ended::Swapped, vec!["s".to_owned()]);
        assert_eq!((b.has_episode(A), b.has_episode(B)), (false, false));
        assert_eq!(b.start_next(), None);
        assert!(b.failed(A).queued);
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
        b.failed(A);
        assert_eq!(b.episodes[A].tried, ["s"], "поставленный до отмены помнится");
    }

    // Мутация: считать прошедшие серии вместо оставшихся → красный.
    #[test]
    fn next_in_counts_down() {
        let mut b = Book::default();
        assert_eq!(b.next_in(A), None);
        b.failed(A);
        assert_eq!(b.next_in(A), None, "ждёт очереди");
        b.start_next().unwrap();
        assert_eq!(b.next_in(A), None, "идёт");
        b.ended(A, Ended::Empty, vec![]);
        assert_eq!(b.next_in(A), Some(1));
        round(&mut b, Ended::Empty, &[]);
        for left in (1..=SPARSE_EVERY).rev() {
            assert_eq!(b.next_in(A), Some(left));
            b.failed(A);
        }
        assert_eq!(b.next_in(A), None);
    }

    // Итог сервера, о котором операция не сказала. Мутация: `awaits` только у живого обрыва → красный.
    #[test]
    fn awaits_without_an_operation() {
        let mut b = Book::default();
        b.awaits(A, "s");
        b.awaits(A, "s");
        assert_eq!(b.failed(A), Failed { queued: true, verdict: Some(Verdict::NotWorking) });
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec!["s".to_owned()])));
        b.awaits(B, "s");
        assert_eq!(b.recovered(B), Some(Verdict::Works));
    }
}
