use super::*;

/// Ядро приняло соединение и молчит: `watch_events` падает по сроку, а не висит.
// Мутация: без `set_read_timeout` чтение статуса ждёт вечно — тест висит.
#[test]
#[should_panic(expected = "нет статуса")]
fn watch_events_bounded_on_silent_core() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    watch_events(&l.local_addr().unwrap().to_string(), "x", Duration::from_millis(1));
}

// Мутация: без последней проверки по истечении срока → `false`, красный. Срок нулевой —
// граница выходит сразу, без настенных часов.
#[test]
fn wait_until_rechecks_after_bound() {
    let mut n = 0;
    assert!(wait_until(Duration::ZERO, || {
        n += 1;
        n > 1
    }));
    assert_eq!(n, 2);
}
