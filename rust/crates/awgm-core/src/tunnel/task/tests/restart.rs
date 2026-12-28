//! «Перезапустить»: стоп и старт одним событием, намерение прежнее.

use super::*;

// Мутации: без `stop`, без шага `Enable` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_restart_downs_and_raises() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.converge().await;
        x.f.clear();
        let rev = x.t().intent_rev();
        x.ev(Event::Restart);
        x.sync().await;
        assert_eq!(x.ups(), [false, true], "{be:?}: {:?}", x.posts());
        assert_eq!((x.reason(), x.t().enabled(), x.t().intent_rev()), (None, true, rev), "{be:?}");
        assert!(x.notice_up(), "{be:?}");
    }
}

// Выключенный поднят не нами: чужое не роняем (Р5). Мутация: без проверки намерения → `up:false`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_restart_of_disabled_is_nothing() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    x.intent(false).await;
    x.ev(Event::Restart);
    x.sync().await;
    assert_eq!(x.sent(), (0, 0));
}

// Отказ остановки — причина состояния, вслепую не поднимаем; доводит следующий хук. Мутация: старт и
// после отказа → `up` в том же шаге, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_restart_stops_at_refused_down() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.converge().await;
        x.f.clear();
        x.f.rule("\"up\":false", Reply::Transport);
        x.ev(Event::Restart);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{be:?}: {:?}", x.reason());
        assert!(!x.ups().contains(&true), "{be:?}: {:?}", x.posts());
    }
}
