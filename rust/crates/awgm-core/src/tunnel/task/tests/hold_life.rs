//! Удержание и жизнь туннеля (pingcheck B14, Q5): перезапуски, правки, выключение, обрывы и пропавший интерфейс.

use super::*;
use super::check::{NO_LINK, check_edit, secs};
use super::hold::{DENY, LTE, P0, PERMIT, WAN, held, hold_on};
use super::threshold::moved;
use crate::tunnel::probe::FakeProbe;
use awgm_proto::check::{CheckEdit, CheckState};

impl Fx {
    /// Новое ядро на том же `core.json`; `cut` — прежнее снято посреди шага.
    async fn restarted(&mut self, cut: bool) {
        let h = self.h.take().unwrap();
        if cut {
            h.abort.abort();
        }
        drop(h);
        tokio::time::sleep(secs(1)).await;
        self.go();
        self.ev(Event::Boot);
        self.sync().await;
    }
}

// Остановка ядра не возвращает, новое — возвращает по двум удачам, хотя `recovered` не будет: счёт начат заново.
// Мутации: возврат по событию `Recovered`; возврат при остановке → красный.
#[tokio::test(start_paused = true)]
async fn core_restart_keeps_hold() {
    let (mut x, p) = held(Be::N).await;
    p.answer(secs(1), None);
    x.restarted(false).await;
    x.assert_held("перезапуск");
    x.pass(5).await;
    assert_eq!(x.check().state, CheckState::Ok);
    x.assert_held("одна удача");
    x.pass(45).await;
    x.assert_back("две удачи");
    assert_eq!(x.check_events(), vec![]);
}

// Снятие не сохранялось: после перезагрузки роутера разрешение стоит, а запись говорит «удержан». Живой — запись
// стирается без команды; мёртвый — снимается порогом заново, на том же месте. Мутация: слать команду всегда → красный.
#[tokio::test(start_paused = true)]
async fn router_reboot_brings_permit_back() {
    for alive in [true, false] {
        let (mut x, p) = held(Be::N).await;
        x.policy(P0, "Гости", &[LTE, "Wireguard2", WAN]);
        if alive {
            p.answer(secs(1), None);
        }
        x.f.clear();
        x.restarted(false).await;
        x.pass(95).await;
        if alive {
            x.assert_back("жив");
            assert_eq!(x.policy_posts(""), 0);
        } else {
            x.assert_held("мёртв");
        }
    }
}

// `recovered` после смены сервера — по первой удаче, разрешение ждёт второй. Мутация: возврат по `Recovered` → красный.
#[tokio::test(start_paused = true)]
async fn new_server_returns_permit_on_second_success() {
    for be in [Be::K, Be::N] {
        let (mut x, p) = held(be).await;
        p.answer(secs(1), None);
        x.check_events();
        x.edit(x.new_endpoint()).await;
        if be == Be::K {
            x.hooks(be.burst(11..=11, 110..=110), true).await;
        }
        x.pass(5).await;
        assert_eq!(x.check_events(), [CheckEvent::Recovered], "{be:?}");
        x.assert_held(&format!("{be:?}"));
        x.pass(45).await;
        x.assert_back(&format!("{be:?}"));
    }
}

/// Кто больше не вернёт разрешение.
#[derive(Debug, Clone, Copy)]
enum Off {
    Hold,
    Check,
    Tunnel,
}

impl Fx {
    /// Правка легла в `core.json`; событие о ней.
    async fn stored_off(&self, what: Off) -> Event {
        let old = self.t();
        let e = match what {
            Off::Hold => CheckEdit { hold: Some(false), ..CheckEdit::default() },
            Off::Check => CheckEdit { enabled: Some(false), ..CheckEdit::default() },
            Off::Tunnel => {
                self.intent(false).await;
                return Event::Disable;
            }
        };
        self.owned(move |d, id| record::edit(d, id, check_edit(e), None)).await;
        Event::Edited(Box::new(old))
    }
}

// B14: сразу, при лежащей связи. Мутация: без `sync_holds` или без любого из трёх его условий → красный.
#[tokio::test(start_paused = true)]
async fn switched_off_returns_at_once() {
    for be in [Be::K, Be::N] {
        for what in [Off::Hold, Off::Check, Off::Tunnel] {
            let (x, _p) = held(be).await;
            let e = x.stored_off(what).await;
            x.ev(e);
            x.sync().await;
            x.assert_back(&format!("{be:?} {what:?}"));
        }
    }
}

// Возврат при выключении отвергнут: повторяет следующее событие туннеля или старт ядра. Мутация: `sync_holds` только на
// выключении → красный.
#[tokio::test(start_paused = true)]
async fn refused_return_of_disabled_repeats_on_event() {
    let (mut x, _p) = held(Be::N).await;
    x.f.set_iface("Wireguard2", json!({"global": false}));
    let e = x.stored_off(Off::Tunnel).await;
    x.ev(e);
    x.sync().await;
    x.assert_held("отказ");
    x.f.set_iface("Wireguard2", json!({"global": true}));
    x.restarted(false).await;
    x.assert_back("старт ядра");
}

// Остановка на время, выключенный не человеком интерфейс и конец ядра — не повод. Мутация: возврат на паузе проверки →
// красный.
#[tokio::test(start_paused = true)]
async fn suspended_or_lowered_stays_held() {
    let (x, _p) = held(Be::K).await;
    let (tx, rx) = oneshot::channel();
    x.ev(Event::Suspend(tx));
    rx.await.unwrap().unwrap();
    x.sync().await;
    x.assert_held("Suspend");

    let (mut x, _p) = held(Be::N).await;
    x.disabled_burst().await;
    assert_eq!((x.t().enabled(), x.check().state), (true, CheckState::Paused));
    x.assert_held("опущен");
    drop(x.h.take());
    tokio::time::sleep(secs(60)).await;
    x.assert_held("конец ядра");
}

// B14: разрешение уходит с интерфейсом. Мутация: удаление возвращает → красный.
#[tokio::test(start_paused = true)]
async fn deleted_tunnel_is_not_returned() {
    for be in [Be::K, Be::N] {
        let (x, _p) = held(be).await;
        x.delete().await.unwrap();
        assert_eq!((x.policy_posts(PERMIT), x.holds()), (0, vec![]), "{be:?}");
    }
}

// Интерфейс удалили мимо нас — удержание ушло с ним. Мутация: `set_link(None)` оставляет удержания → красный.
#[tokio::test(start_paused = true)]
async fn removed_iface_drops_hold() {
    let (x, _p) = held(Be::N).await;
    x.f.drop_iface("Wireguard2");
    let gone = Hook { kind: HookKind::IfDestroyed, layer: String::new(), level: String::new(), ..x.own_hook() };
    x.hooks(vec![(Duration::ZERO, gone)], false).await;
    assert_eq!((x.holds(), x.t().link()), (vec![], None));
}

// Роутер промолчал — удержание цело, следующая удача повторит. Интерфейс переименовал человек или завёл под тем же
// именем свой — возврата не будет: одна запись, одна строка с политиками, дальше политик не читают, и вернувшаяся метка
// ничего не меняет. Мутации: `Foreign` как прочие отказы; прочие как `Foreign`; строка без политик → красный.
#[tokio::test(start_paused = true)]
async fn foreign_record_drops_hold_once() {
    for be in [Be::K, Be::N] {
        let (x, p) = held(be).await;
        x.f.rule("", Reply::FailList);
        p.answer(secs(1), None);
        x.pass(90).await;
        x.assert_held("молчит");
        x.f.clear_rules();

        x.iface(be.ndms(), "Home VPN [awgm:t-zzzzzz]", "running");
        crate::log::take_lines();
        let reads = x.policy_reads();
        x.pass(45 * 3).await;
        x.conf("running");
        x.pass(45).await;
        let w = logged("W ", "больше не наша");
        assert!(w.len() == 1 && w[0].contains(be.ndms()) && w[0].contains("«Гости»"), "{be:?} {w:?}");
        assert_eq!((x.policy_reads() - reads, x.policy_posts(PERMIT)), (1, 0), "{be:?}");
        assert_eq!((x.permits(P0), x.holds()), (vec![LTE.to_owned(), WAN.to_owned()], vec![]), "{be:?}");
    }
}

// Задачу сняли посреди команды: роутер её выполнил, ответа не дождались. Мутации: строка пишется после снятия;
// стирается до возврата; стоящее разрешение не сохраняется → красный.
#[tokio::test(start_paused = true)]
async fn cut_command_is_finished_by_next_core() {
    for cut in [DENY, PERMIT] {
        let (mut x, p) = super::hold::holding(Be::N, NO_LINK).await;
        x.f.rule(cut, Reply::Delay(secs(10), Box::new(Reply::Ok)));
        tokio::time::sleep(secs(95)).await;
        p.answer(secs(1), None);
        if cut == PERMIT {
            tokio::time::sleep(secs(90)).await;
        }
        assert_eq!((x.policy_posts(cut), x.holds()), (1, vec![(P0.to_owned(), 1)]), "{cut}");
        x.restarted(true).await;
        assert_eq!(x.holds().len(), 1, "{cut}");
        // Приём сохраняет своё; первая удача уже есть.
        x.pass(30).await;
        let was = saves(&x.f).len();
        x.pass(90).await;
        x.assert_back(cut);
        assert_eq!((x.policy_posts(PERMIT), saves(&x.f).len()), (1, was + 1), "{cut}");
    }
}

/// Порог туннеля с `hold` и сменившимся адресом сервера; команда с `slow` отвечает 10 с, и в эти секунды он замер.
async fn stuck(slow: &'static str) -> (Fx, Arc<FakeProbe>) {
    let (x, p, _dns) = moved(Be::N).await;
    x.policy(P0, "Гости", &[LTE, "Wireguard2", WAN]);
    x.edit(check_edit(hold_on())).await;
    x.f.rule(slow, Reply::Delay(secs(10), Box::new(Reply::Ok)));
    tokio::time::sleep(secs(95)).await;
    assert!(x.posts().last().unwrap().to_string().contains(slow), "{:?}", x.posts());
    (x, p)
}

// Правка легла посреди снятия или лечения: провал отброшен, `failed` не ушёл, значит, не будет и `recovered`. Снятое
// возвращают две удачи нового сервера, а выключение — сразу. Лечить прежний сервер уже незачем. Мутации: возврат по
// `Recovered`; лечение без сверки записи → красный.
#[tokio::test(start_paused = true)]
async fn dropped_threshold_leaves_no_hold_forever() {
    for slow in [DENY, "192.0.2.77"] {
        let (mut x, p) = stuck(slow).await;
        let (old, e) = (x.t(), x.new_endpoint());
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        x.pass(10).await;
        assert_eq!(x.check_events(), vec![], "{slow}");
        x.assert_held(slow);
        assert_eq!(x.posts().iter().filter(|v| v.to_string().contains("192.0.2.77")).count(), usize::from(slow != DENY), "{slow}");
        p.answer(secs(1), None);
        x.ev(Event::Edited(Box::new(old)));
        x.pass(5).await;
        x.assert_held(slow);
        x.pass(45).await;
        x.assert_back(slow);
        assert_eq!(x.check_events(), vec![], "{slow}");

        for what in [Off::Hold, Off::Check, Off::Tunnel] {
            let (x, _p) = stuck(slow).await;
            let e = x.stored_off(what).await;
            x.pass(10).await;
            x.assert_held(slow);
            x.ev(e);
            x.sync().await;
            x.assert_back(&format!("{slow} {what:?}"));
        }
    }
}

// Сервер сменили, пока разрешение возвращали: удача — о прежнем, и `recovered` о нём модуль принял бы за ответ нового.
// Мутация: сверять запись только после провала → красный.
#[tokio::test(start_paused = true)]
async fn edit_stored_during_return_withholds_recovered() {
    let (mut x, p) = held(Be::N).await;
    x.check_events();
    p.answer(secs(1), None);
    x.f.rule(PERMIT, Reply::Delay(secs(10), Box::new(Reply::Ok)));
    tokio::time::sleep(secs(90)).await;
    let (old, e) = (x.t(), x.new_endpoint());
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    x.pass(10).await;
    x.assert_back("возврат");
    assert_eq!(x.check_events(), vec![]);
    x.ev(Event::Edited(Box::new(old)));
    x.pass(5).await;
    assert_eq!(x.check_events(), [CheckEvent::Recovered]);
}
