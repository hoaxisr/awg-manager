//! Переходы туннеля в ошибку и обратно — строкой в журнал (R057).

use super::*;

impl Fx {
    /// Строки переходов с прошлого вызова.
    fn told(&self) -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.contains(": ошибка: ") || l.contains("ошибки больше нет")).collect()
    }
}

// Мутации: строка на каждое событие; на каждую смену причины; без строки об уходе; снятие и отказ одного шага — два
// перехода; адрес в тексте → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r057_error_transitions_are_told_once() {
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    x.rec.rule("route replace", Run::Fail);
    crate::log::take_lines();
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    let id = &x.id;
    let told = x.told();
    assert!(matches!(&told[..], [l] if l.starts_with(&format!("W туннель {id}: ошибка: ядро: нет маршрута до сервера: "))), "{told:?}");
    assert!(!told[0].contains("192.0.2.1"), "{told:?}");
    // Повтор с тем же отказом и отказ с другой причиной — всё та же ошибка.
    for ev in [Event::Wan(WanChange::Up("PPPoE0".into())), Event::Restart] {
        x.ev(ev);
        x.sync().await;
        assert!(x.reason().is_some());
    }
    x.rec.rule("link add", Run::Fail);
    x.ev(Event::Restart);
    x.sync().await;
    assert!(!x.reason().unwrap().to_string().contains("маршрута"), "{:?}", x.reason());
    assert_eq!(x.told(), Vec::<String>::new());
    x.rec.unrule("route replace");
    x.rec.unrule("link add");
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!((x.reason(), x.told()), (None, vec![format!("I туннель {id}: ошибки больше нет")]));
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.told(), Vec::<String>::new());
}
