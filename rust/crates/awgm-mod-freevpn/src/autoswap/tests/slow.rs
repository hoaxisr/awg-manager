//! Поиск сервера быстрее (B87): обрыва нет, и счёт обрыва от него не растёт.

use super::*;

/// Поиск по задержке начат и кончился `e`, поставив `placed`.
fn faster(b: &mut Book, e: Ended, placed: &[&str]) {
    b.slow(A, S, 240);
    assert_eq!((b.start_next(), b.slow_ms(A)), (Some((A.to_owned(), Search::Fast, vec![])), Some(240)));
    place(b, placed);
    b.ended(A, e);
}

// B66, B87: сколько бы поисков по задержке ни кончилось ничем, первый поиск обрыва — быстрый, и серий до него не
// ждут. Мутация: итог поиска по задержке записывать в обрыв → красный.
#[test]
fn slow_searches_do_not_count_for_the_outage() {
    for e in [Ended::Empty, Ended::NotFaster, Ended::Failed, Ended::Cancelled] {
        let mut b = Book::default();
        for _ in 0..3 {
            faster(&mut b, e, &[]);
            assert!(!b.has_episode(A) && b.next_in(A).is_none(), "{e:?}");
        }
        assert_eq!(round(&mut b, Ended::Empty, &[]), Some(Search::Fast), "{e:?}");
    }
}

// Сервер поставлен из-за задержки и не заработал: итог ему — `NotWorking`, а обрыв начинается с нуля. Мутация:
// считать его незаработавшей сменой обрыва → красный.
#[test]
fn outage_after_a_slow_swap_starts_from_zero() {
    let mut b = Book::default();
    faster(&mut b, Ended::Swapped, &["s1"]);
    b.awaits(A, "s1", Some(240));
    assert_eq!(b.failed(A, "s1"), Some(Verdict::NotWorking));
    assert_eq!((b.slow_ms(A), b.episodes[A].bad_swaps, b.is_queued(A)), (None, 0, true));
}

// Обрыв важнее: серия провалов снимает поиск по задержке — и ждущий, и идущий, пока он ничего не записал.
// Поставленный сервер судит проверка. Мутация: не уступать / уступать и после записи → красный.
#[test]
fn outage_takes_over_a_slow_search() {
    for (started, placed) in [(false, false), (true, false), (true, true)] {
        let mut b = Book::default();
        b.slow(A, S, 240);
        if started {
            b.start_next().unwrap();
        }
        if placed {
            place(&mut b, &["s1"]);
        }
        assert_eq!(b.failed(A, S), None);
        assert_eq!((b.is_active(A), b.slow_ms(A)), (placed, placed.then_some(240)), "{started} {placed}");
        assert_eq!(b.start_next().map(|(_, search, tried)| (search, tried)), (!placed).then_some((Search::Fast, vec![])));
    }
}

// Идущему обрыву медленный ответ не мешает. Мутация: заменять обрыв → красный.
#[test]
fn slow_does_not_replace_the_outage() {
    let mut b = Book::default();
    round(&mut b, Ended::Empty, &[]);
    b.slow(A, S, 240);
    assert_eq!((b.slow_ms(A), b.is_queued(A), b.episodes[A].empty), (None, false, 1));
}

fn tunnel(slow: bool) -> Tunnel {
    let mut t: serde_json::Value = serde_json::from_str(include_str!("../../../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["check"]["state"] = "ok".into();
    t["check"]["slow"] = slow.into();
    serde_json::from_value(t).unwrap()
}

// B87: не чаще раза в час, чем бы поиск ни кончился; не начался — час не идёт. Признака уже нет — и поиска нет.
// Мутация: без срока; срок — с серии, а не с начала поиска; не смотреть на признак → красный.
#[tokio::test(start_paused = true)]
async fn faster_server_is_sought_once_an_hour() {
    let mut auto = Auto::default();
    let id = tunnel(true).id.to_string();
    let begins = |auto: &mut Auto, slow: bool| {
        auto.slow_series(&tunnel(slow));
        auto.book.start_next().is_some()
    };
    assert!(!begins(&mut auto, false));
    // Поиск занят человеком: операция не началась.
    assert!(begins(&mut auto, true));
    auto.book.ended(&id, Ended::Cancelled);
    assert!(begins(&mut auto, true));
    auto.slow_started(&id);
    auto.book.ended(&id, Ended::NotFaster);
    for (pass, want) in [(0, false), (3599, false), (1, true)] {
        tokio::time::advance(std::time::Duration::from_secs(pass)).await;
        assert_eq!(begins(&mut auto, true), want, "{pass}");
    }
}
