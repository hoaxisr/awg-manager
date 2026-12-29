//! Счёт серверов, не принявших ключ туннеля (B68).

use super::*;

/// Операция: ищет ключом `foreign`, у туннеля ключ `key`, все `servers` молчат. Отвечает, пора ли менять ключ.
fn silent(b: &mut Book, key: &str, foreign: bool, servers: &[&str]) -> Option<String> {
    while b.start_next().is_none() {
        b.failed(A, S);
    }
    b.search_key(A, key, foreign);
    for server in servers {
        place(b, &[server]);
        b.deaf(A, server);
    }
    let due = b.rekey_due(A);
    b.ended(A, Ended::Empty);
    due
}

// Серверы — разные, а поставить их могла и другая операция. Мутация: считать повторы / забывать между
// операциями → красный.
#[test]
fn three_distinct_deaf_servers() {
    let mut b = Book::default();
    assert_eq!(silent(&mut b, "k", true, &["s1", "s2", "s1", "s2"]), None);
    assert_eq!(silent(&mut b, "k", true, &["s3"]), Some("k".to_owned()));
    assert_eq!(b.rekey_due(A), None, "операция кончилась");
}

// Сервер ответил поиску ключом самого туннеля, либо ключ с тех пор сменили: прежний счёт — не о нём. Ключа ядро
// не назвало — менять нечего. Мутация: не сбрасывать счёт → красный.
#[test]
fn count_is_about_the_present_key() {
    let mut b = Book::default();
    silent(&mut b, "k", true, &["s1", "s2"]);
    silent(&mut b, "k", false, &["s3"]);
    assert_eq!(silent(&mut b, "k", true, &["s4"]), None, "ключ туннеля годен");
    silent(&mut b, "k", true, &["s5"]);
    assert_eq!(silent(&mut b, "другой", true, &["s6"]), None, "ключ сменил человек");
    let mut b = Book::default();
    assert_eq!(silent(&mut b, "", true, &["s1", "s2", "s3"]), None);
}

// Один новый ключ за обрыв, даже если после него ключ сменил человек. Мутация: забыть вместе со счётом →
// красный.
#[test]
fn renewed_once() {
    let mut b = Book::default();
    let three = ["s1", "s2", "s3"];
    assert!(silent(&mut b, "k", true, &three).is_some());
    b.renewed(A);
    assert_eq!(silent(&mut b, "k2", true, &three), None);
    assert_eq!(silent(&mut b, "k3", true, &three), None);
    b.recovered(A);
    assert!(silent(&mut b, "k3", true, &three).is_some(), "новый обрыв");
}
