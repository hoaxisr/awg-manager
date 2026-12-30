//! Предел попыток за обрыв (B82).

use super::*;

const KEY: &str = "ключ";

fn limited(key: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(A.to_owned(), key.to_owned())])
}

/// Туннель `A` с пределом, у которого попытки кончились; последний сервер не заработал.
fn exhausted(e: Ended, placed: &[&str]) -> Book {
    let mut b = Book::default();
    b.limit(limited(KEY));
    assert!(round(&mut b, e, placed).is_some());
    b
}

// B82: и три поставленных сервера, и кончившийся список — остановка: ни одна серия поиска больше не начинает,
// и на шестой тоже. Мутация: оставить редкий поиск / не считать кончившийся список → красный.
#[test]
fn spent_tries_stop_the_search() {
    for (e, placed) in [(Ended::Empty, &["s1", "s2", "s3"][..]), (Ended::Empty, &["s1"]), (Ended::Empty, &[])] {
        let mut b = exhausted(e, placed);
        assert_eq!((b.is_exhausted(A), b.next_in(A)), (true, None), "{placed:?}");
        let now = placed.last().unwrap_or(&S);
        for _ in 0..=SPARSE_EVERY {
            b.failed(A, now);
        }
        assert_eq!(b.start_next(), None, "{placed:?}");
    }
}

// B82: поставленный третьим сервер ещё ждёт итога — говорить об остановке рано. Мутация: не смотреть на
// ожидание → красный.
#[test]
fn last_try_is_not_exhausted_until_judged() {
    let mut b = exhausted(Ended::Swapped, &["s1", "s2", "s3"]);
    assert!(!b.is_exhausted(A));
    assert_eq!(b.failed(A, "s3"), Some(Verdict::NotWorking));
    assert!(b.is_exhausted(A));
    assert_eq!(b.start_next(), None);
}

// B82: новый повод — другой ключ, обновлённый список, стоявшая дорога: попытки снова есть. Туннелю без предела
// (WARP) эти поводы счёта не меняют. Мутация: любой из поводов не учитывать / учитывать у всех → красный.
#[test]
fn a_new_reason_gives_the_tries_back() {
    let reasons: [fn(&mut Book); 3] =
        [|b| b.limit(limited("другой")), Book::servers_renewed, |b| b.renew(A)];
    for (n, reason) in reasons.into_iter().enumerate() {
        let mut b = exhausted(Ended::Empty, &["s1"]);
        b.limit(limited(KEY));
        assert!(b.is_exhausted(A), "{n}: тот же ключ — не повод");
        reason(&mut b);
        b.failed(A, "s1");
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec![])), "{n}");
    }
    let mut warp = Book::default();
    round(&mut warp, Ended::Empty, &["s1"]);
    let before = warp.clone();
    warp.servers_renewed();
    warp.renew(A);
    assert_eq!(warp, before);
}

// B82: повод, пришедший не вовремя, не теряется. Операция ещё идёт — счёт начинается заново после неё, даже
// если она кончила список; третий сервер ждёт итога — после него, и сам итог остаётся. Мутации: повод
// пропускать во время операции / пока сервер ждёт итога; говорить о редком поиске → красный.
#[test]
fn a_reason_in_a_bad_moment_is_kept() {
    let reasons: [fn(&mut Book); 2] = [|b| b.limit(limited("другой")), Book::servers_renewed];
    for (n, reason) in reasons.into_iter().enumerate() {
        let mut b = Book::default();
        b.limit(limited(KEY));
        b.failed(A, S);
        assert!(b.start_next().is_some());
        assert!(b.placing(A, S, "s1"));
        reason(&mut b);
        b.ended(A, Ended::Empty);
        assert_eq!((b.is_exhausted(A), b.next_in(A)), (false, Some(1)), "{n}");
        b.failed(A, "s1");
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec![])), "{n}");

        let mut b = Book::default();
        b.limit(limited(KEY));
        for server in ["s1", "s2", "s3"] {
            assert!(round(&mut b, Ended::Swapped, &[server]).is_some());
        }
        assert_eq!(b.next_in(A), None);
        reason(&mut b);
        assert_eq!((b.is_exhausted(A), b.next_in(A)), (false, Some(1)), "{n}");
        assert_eq!(b.failed(A, "s3"), Some(Verdict::NotWorking), "{n}");
        assert_eq!(b.start_next(), Some((A.to_owned(), Search::Fast, vec![])), "{n}");
    }
}
