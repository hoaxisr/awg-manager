//! Записи туннелей → `tunnel.changed` / `tunnel.deleted` (П2, П3): сравнение снимков
//! хранилища. Снимок приходит только после записи на диск — неудачная запись (отказ
//! мутатора, флеш) события не даёт; `tunnel.deleted` уходит, когда записи на диске уже нет.

use std::sync::Arc;

use awgm_proto::events::CoreEvent;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::record::{Records, Tunnel};
use crate::bus::{Bus, Event};
use crate::data::CoreData;
use crate::log;

/// `snapshots` — `StoreHandle::subscribe()`; сам `StoreHandle` задача не держит: иначе
/// задача-владелец хранилища не кончилась бы. Задача кончается вместе с хранилищем.
pub fn spawn(mut snapshots: watch::Receiver<Arc<CoreData>>, bus: Bus) -> JoinHandle<()> {
    // Отправная точка — снимок на момент подписки, взятый синхронно: запись между подпиской
    // и запуском задачи не станет отправной точкой молча.
    let mut prev = snapshots.borrow().clone();
    tokio::spawn(async move {
        while snapshots.changed().await.is_ok() {
            let next = snapshots.borrow_and_update().clone();
            for e in diff(&prev.tunnels, &next.tunnels) {
                tell(&e, &prev.tunnels, &next.tunnels);
                bus.publish(Event::Core(e));
            }
            prev = next;
        }
    })
}

/// Изменённые и новые записи — `TunnelChanged`, пропавшие — `TunnelDeleted`.
fn diff(prev: &Records, next: &Records) -> Vec<CoreEvent> {
    let changed = next
        .iter()
        .filter(|(id, t)| prev.get(id) != Some(*t))
        .map(|(id, _)| CoreEvent::TunnelChanged { id: id.clone() });
    let deleted = prev.iter().filter(|(id, _)| next.get(id).is_none()).map(|(id, _)| CoreEvent::TunnelDeleted { id: id.clone() });
    changed.chain(deleted).collect()
}

/// Журнал приложения: что сделали с туннелем. Имя — там, где записи уже не будет или ещё не видели.
fn tell(e: &CoreEvent, prev: &Records, next: &Records) {
    match e {
        CoreEvent::TunnelDeleted { id } => {
            if let Some(t) = prev.get(id) {
                log::info(format_args!("туннель {id}: удалён, «{}»", t.name()));
            }
        }
        CoreEvent::TunnelChanged { id } => match (prev.get(id), next.get(id)) {
            (None, Some(t)) => log::info(format_args!("туннель {id}: создан, «{}»", t.name())),
            (Some(a), Some(b)) if a.enabled() != b.enabled() => log::info(format_args!("туннель {id}: {}", if b.enabled() { "включён" } else { "выключен" })),
            _ => {}
        },
        _ => {}
    }
    let CoreEvent::TunnelChanged { id } = e else { return };
    let holder = |r: &Records| r.get(id).and_then(Tunnel::adopted_by).cloned();
    match (holder(prev), holder(next)) {
        (was, Some(m)) if was.as_ref() != Some(&m) => log::info(format_args!("туннель {id}: принят, его ведёт модуль {m}")),
        (Some(m), None) => log::info(format_args!("туннель {id}: возвращён пользователю, модуль {m} его больше не ведёт")),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeNdms, TmpDir};
    use crate::tunnel::record::{self, RecordError, TunnelEdit, TunnelId, sample};
    use crate::tunnel::world::test_world;
    use awgm_proto::name::ModuleName;
    use tokio::sync::mpsc;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");

    /// Следующее событие; срок на приостановленных часах — только против зависания теста.
    async fn next(tap: &mut mpsc::UnboundedReceiver<Arc<Event>>) -> Event {
        let e = awgm_devkit::within("события нет", tap.recv()).await;
        Event::clone(&e.unwrap())
    }

    fn changed(id: &TunnelId) -> Event {
        Event::Core(CoreEvent::TunnelChanged { id: id.clone() })
    }

    fn rename(id: &TunnelId, name: &str) -> impl FnOnce(&mut CoreData) -> Result<(), RecordError> + Send + 'static {
        let (id, name) = (id.clone(), name.to_owned());
        move |d| record::edit(d, &id, TunnelEdit { name: Some(name), ..TunnelEdit::default() }, None)
    }

    // Мутация: `TunnelChanged` на каждую запись снимка (без сравнения) → лишнее событие,
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_events_changed_on_record_write() {
        let f = FakeNdms::start(KN1810).await;
        let d = TmpDir::new("tunnel-events");
        let (w, ..) = test_world(&f, &d).await;
        let (a, b): (TunnelId, TunnelId) = ("t-aaaaaa".parse().unwrap(), "t-bbbbbb".parse().unwrap());
        let (ra, rb) = (a.clone(), b.clone());
        w.store
            .update(move |d| {
                record::create(d, ra, sample("a"), None, 1)?;
                record::create(d, rb, sample("b"), None, 1)
            })
            .await
            .unwrap();
        let mut tap = w.bus.tap();
        spawn(w.store.subscribe(), w.bus.clone());
        w.store.update(rename(&a, "a2")).await.unwrap();
        assert_eq!(next(&mut tap).await, changed(&a));
        // Запись без изменений (`Unchanged`) — событий нет; следующее — от правки `b`.
        let same = w.store.update(|_| Ok::<(), RecordError>(())).await.unwrap();
        assert!(matches!(same, crate::store::Changed::Unchanged));
        w.store.update(rename(&b, "b2")).await.unwrap();
        assert_eq!(next(&mut tap).await, changed(&b));
        assert!(tap.try_recv().is_err());
    }

    // Мутации: правка имени — «включён»; удаление молчит; принятие или возврат молчит; возврат назван принятием;
    // принятие повторяется с каждой правкой; переход от модуля к модулю (копия) молчит.
    #[tokio::test(start_paused = true)]
    async fn journal_tells_what_was_done() {
        let f = FakeNdms::start(KN1810).await;
        let d = TmpDir::new("tunnel-told");
        let (w, ..) = test_world(&f, &d).await;
        let mut tap = w.bus.tap();
        spawn(w.store.subscribe(), w.bus.clone());
        let id: TunnelId = "t-aaaaaa".parse().unwrap();
        crate::log::take_lines();
        let (a, b, c) = (id.clone(), id.clone(), id.clone());
        w.store.update(move |d| record::create(d, a, sample("a"), None, 1)).await.unwrap();
        next(&mut tap).await;
        w.store.update(move |d| record::set_enabled(d, &b, true)).await.unwrap();
        next(&mut tap).await;
        w.store.update(rename(&id, "a2")).await.unwrap();
        next(&mut tap).await;
        let [vpn, phobos] = ["freevpn", "phobos"].map(|m| m.parse::<ModuleName>().unwrap());
        let t = id.clone();
        w.store.update(move |d| record::adopt(d, &t, &vpn)).await.unwrap();
        next(&mut tap).await;
        w.store.update(rename(&id, "a3")).await.unwrap();
        next(&mut tap).await;
        let (t, by) = (id.clone(), phobos.clone());
        w.store
            .update(move |d| {
                record::forget_all(d, &"freevpn".parse().unwrap());
                record::adopt(d, &t, &by)
            })
            .await
            .unwrap();
        next(&mut tap).await;
        let t = id.clone();
        w.store.update(move |d| record::forget(d, &t, &phobos)).await.unwrap();
        next(&mut tap).await;
        w.store.update(move |d| record::remove(d, &c)).await.unwrap();
        next(&mut tap).await;
        let want = [
            "создан, «a»",
            "включён",
            "принят, его ведёт модуль freevpn",
            "принят, его ведёт модуль phobos",
            "возвращён пользователю, модуль phobos его больше не ведёт",
            "удалён, «a3»",
        ];
        assert_eq!(crate::log::take_lines(), want.map(|s| format!("I туннель {id}: {s}")));
    }
}
