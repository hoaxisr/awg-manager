//! Поводы `ready` на проверке новой версии: сколько их пришло, видно по числу проверок. У установщика —
//! `module/install/tests/via.rs`.

use serde_json::json;

use super::*;
use crate::update::rig::index_of;
use crate::update::via_kit::{UP, delete, direct, lower, raise, touched, up};

/// Проверка чужого или выбранного туннеля.
fn checked(id: &str, state: CheckEvent) -> Event {
    Event::Core(CoreEvent::TunnelCheck { id: AnyTunnelId::Own(id.parse().unwrap()), state, cause: None, at: None })
}

// Q6: смена пути — одна проверка; дальше повод — только переход выбранного туннеля в годные и вернувшаяся связь.
// Мутации: `edit` просит и сам; состояние не запоминается; чужой туннель — тоже повод; провал проверки — повод;
// лежащий с `recovered` — повод; удаление пропущено → красный.
#[tokio::test]
async fn q6_only_a_tunnel_that_came_back_is_a_reason() {
    let mut r = direct(|_| index_of("999.0.0")).await;
    r.updates.edit(None, Some(UP.parse().unwrap())).await.unwrap();
    r.told("checked").await;
    r.quiet(2).await;
    let other = "t-bbbbbb";
    for e in [touched(), checked(UP, CheckEvent::Failed), checked(other, CheckEvent::Recovered)] {
        r.bus.publish(e);
    }
    r.quiet(2).await;
    lower(&r.w, &r.f);
    for e in [touched(), checked(UP, CheckEvent::Recovered)] {
        r.bus.publish(e);
    }
    r.quiet(2).await;
    raise(&r.w, &r.f);
    r.bus.publish(Event::Core(CoreEvent::TunnelChanged { id: other.parse().unwrap() }));
    r.quiet(2).await;
    r.bus.publish(touched());
    r.told("checked").await;
    r.quiet(3).await;
    r.bus.publish(checked(UP, CheckEvent::Recovered));
    r.told("checked").await;
    r.quiet(4).await;
    delete(&r.w).await;
    r.bus.publish(Event::Core(CoreEvent::TunnelDeleted { id: UP.parse().unwrap() }));
    r.quiet(4).await;
    up(&r.w, &r.f).await;
    r.bus.publish(touched());
    r.told("checked").await;
    r.quiet(5).await;
    assert!(r.server.calls()[2..].iter().all(|c| c["interface"] == json!("nwg2")));
    r.updates.shutdown().await;
}

// Напрямую туннели ни при чём; негодный новый путь — одна проверка, она и покажет отказ. Мутации: `check` не
// просят → висит; `ready` и тут → красный.
#[tokio::test]
async fn q6_a_dead_new_path_is_checked_once() {
    let mut r = direct(|_| index_of("999.0.0")).await;
    r.bus.publish(touched());
    r.quiet(1).await;
    lower(&r.w, &r.f);
    let ready = r.updates.0.ready.subscribe();
    r.updates.edit(None, Some(UP.parse().unwrap())).await.unwrap();
    assert_eq!(r.told("checked").await, ["settings changed", "update settings", "update checking", "update checked"]);
    r.quiet(1).await;
    assert!(!ready.has_changed().unwrap());
    r.updates.edit(None, None).await.unwrap();
    r.told("checked").await;
    assert!(ready.has_changed().unwrap());
    r.quiet(2).await;
    r.updates.shutdown().await;
}
