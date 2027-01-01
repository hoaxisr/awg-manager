use super::*;

mod lead;
mod limit;
mod rekey;
mod slow;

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
    b.awaits(A, "s", None);
    b.awaits(A, "s", None);
    assert_eq!(b.failed(A, S), Some(Verdict::NotWorking));
    assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec!["s".to_owned()])));
    b.awaits(B, "s", None);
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
