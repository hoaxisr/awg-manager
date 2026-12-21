//! Шина событий ядра: события туннелей и интерфейсов, инвалидации и потоки модулей — для
//! подписчиков (модули, панель) и для надзора модулей (`tap`). Буфер подписчика —
//! `EVENTS_CAP`: переполненный подписчик удаляется (поток закрывается), а не теряет события
//! молча. Счёт подписчиков панели даёт `viewers` (только переходы 0↔1).
//!
//! Метки «мёртвого кода» (`expect`) — у частей, чьи потребители — core.sock и надзор модулей
//! (задачи 8, 9): появится потребитель — `expect` не исполнится, сборка упадёт, метка
//! снимается.

use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use awgm_proto::events::CoreEvent;
use tokio::sync::mpsc;

/// Буфер подписчика (как `HOOKS_CAP`, П4).
pub const EVENTS_CAP: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Core(CoreEvent),
    #[cfg_attr(not(test), expect(dead_code, reason = "публикует core.sock `POST /events` (задача 8)"))]
    Invalidated { resource: String, reason: String },
    #[cfg_attr(not(test), expect(dead_code, reason = "публикует core.sock `POST /events` (задача 8)"))]
    Stream { name: String, data: serde_json::Value },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubKind {
    #[cfg_attr(not(test), expect(dead_code, reason = "подписчик — core.sock `GET /events` (задача 8)"))]
    Module,
    Panel,
}

#[derive(Clone)]
pub struct Bus {
    x: Arc<Inner>,
}

struct Inner {
    instance_id: String,
    subs: Mutex<Subs>,
}

#[derive(Default)]
struct Subs {
    next: u64,
    list: Vec<(u64, SubKind, mpsc::Sender<Arc<Event>>)>,
    taps: Vec<mpsc::UnboundedSender<Arc<Event>>>,
}

impl Subs {
    fn panels(&self) -> usize {
        self.list.iter().filter(|(_, k, _)| *k == SubKind::Panel).count()
    }

    /// Рассылка под замком; переполненная последняя панель — `viewers: false` (циклом).
    fn deliver(&mut self, e: Event) {
        let mut next = Some(e);
        while let Some(e) = next.take() {
            let e = Arc::new(e);
            let panels = self.panels();
            self.list.retain(|(_, _, tx)| tx.try_send(e.clone()).is_ok());
            self.taps.retain(|tx| tx.send(e.clone()).is_ok());
            if panels > 0 && self.panels() == 0 {
                next = Some(Event::Core(CoreEvent::Viewers { present: false }));
            }
        }
    }
}

/// Мьютекс шины не держится через `await`; отравление — паника в коротком участке, список
/// годен.
fn lock(m: &Mutex<Subs>) -> MutexGuard<'_, Subs> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Bus {
    pub fn new(instance_id: String) -> Bus {
        Bus { x: Arc::new(Inner { instance_id, subs: Mutex::new(Subs::default()) }) }
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "`connected` на core.sock (задача 8)"))]
    pub fn instance_id(&self) -> &str {
        &self.x.instance_id
    }

    /// Каждому подписчику — `try_send`; буфер полон — подписчик удаляется: его `recv` после
    /// вычитки буфера даёт `None`. Последний подписчик панели удалён так — `viewers: false`.
    pub fn publish(&self, e: Event) {
        lock(&self.x.subs).deliver(e);
    }

    /// Подписка с буфером `EVENTS_CAP`. Первый подписчик панели — `viewers: true` под тем же
    /// замком, что и добавление: между ними чужой публикации нет.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — core.sock `GET /events` (задача 8)"))]
    pub fn subscribe(&self, kind: SubKind) -> Sub {
        let (tx, rx) = mpsc::channel(EVENTS_CAP);
        let mut s = lock(&self.x.subs);
        let id = s.next;
        s.next += 1;
        let first = kind == SubKind::Panel && s.panels() == 0;
        s.list.push((id, kind, tx));
        if first {
            s.deliver(Event::Core(CoreEvent::Viewers { present: true }));
        }
        Sub { rx, id, bus: self.clone() }
    }

    /// Все события без границы буфера — внутренний потребитель (надзор модулей), не клиент.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — надзор модулей (задача 9)"))]
    pub fn tap(&self) -> mpsc::UnboundedReceiver<Arc<Event>> {
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&self.x.subs).taps.push(tx);
        rx
    }

    /// Есть подписчик панели.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — core.sock `GET /events` (задача 8)"))]
    pub fn viewers(&self) -> bool {
        lock(&self.x.subs).panels() > 0
    }

    /// Отписка `Sub`: удалённый уже (переполнение) — ничего. Последняя панель — `viewers:
    /// false` под тем же замком.
    fn unsubscribe(&self, id: u64) {
        let mut s = lock(&self.x.subs);
        let Some(at) = s.list.iter().position(|(i, _, _)| *i == id) else { return };
        let (_, kind, _) = s.list.remove(at);
        if kind == SubKind::Panel && s.panels() == 0 {
            s.deliver(Event::Core(CoreEvent::Viewers { present: false }));
        }
    }
}

/// Подписка; `Drop` — отписка.
pub struct Sub {
    rx: mpsc::Receiver<Arc<Event>>,
    id: u64,
    bus: Bus,
}

impl Sub {
    /// `None` — поток закрыт ядром (переполнение).
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — core.sock `GET /events` (задача 8)"))]
    pub async fn recv(&mut self) -> Option<Arc<Event>> {
        self.rx.recv().await
    }
}

impl futures_core::Stream for Sub {
    type Item = Arc<Event>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Arc<Event>>> {
        self.rx.poll_recv(cx)
    }
}

impl Drop for Sub {
    fn drop(&mut self) {
        self.bus.unsubscribe(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn ev(n: u32) -> Event {
        Event::Invalidated { resource: "r".into(), reason: n.to_string() }
    }

    fn viewers(present: bool) -> Event {
        Event::Core(CoreEvent::Viewers { present })
    }

    async fn next(s: &mut Sub) -> Event {
        Event::clone(&s.recv().await.unwrap())
    }

    // Мутация: класть в начало очереди → красный.
    #[tokio::test]
    async fn bus_order_is_publish_order() {
        let bus = Bus::new("x".into());
        assert_eq!(bus.instance_id(), "x");
        let mut a = bus.subscribe(SubKind::Module);
        let mut b = bus.subscribe(SubKind::Module);
        let s = Event::Stream { name: "m.s".into(), data: serde_json::json!({"n": 1}) };
        for n in 0..2 {
            bus.publish(ev(n));
        }
        bus.publish(s.clone());
        for e in [ev(0), ev(1), s.clone()] {
            assert_eq!(next(&mut a).await, e);
        }
        let got: Vec<Event> = std::future::poll_fn(|cx| {
            let mut out = Vec::new();
            while let Poll::Ready(Some(e)) = futures_core::Stream::poll_next(Pin::new(&mut b), cx) {
                out.push(Event::clone(&e));
            }
            Poll::Ready(out)
        })
        .await;
        assert_eq!(got, [ev(0), ev(1), s]);
    }

    // Мутация: `try_send` с отбрасыванием события вместо удаления подписчика → `recv` ждёт,
    // срок на приостановленных часах — красный.
    #[tokio::test(start_paused = true)]
    async fn bus_overflow_closes_subscriber() {
        let bus = Bus::new("x".into());
        let mut slow = bus.subscribe(SubKind::Module);
        let mut fast = bus.subscribe(SubKind::Module);
        let mut seen = Vec::new();
        for n in 0..=EVENTS_CAP as u32 {
            bus.publish(ev(n));
            seen.push(next(&mut fast).await);
        }
        assert_eq!(seen, (0..=EVENTS_CAP as u32).map(ev).collect::<Vec<_>>());
        for n in 0..EVENTS_CAP as u32 {
            assert_eq!(next(&mut slow).await, ev(n));
        }
        let end = tokio::time::timeout(Duration::from_secs(1), slow.recv()).await.expect("поток не закрыт");
        assert_eq!(end, None);
    }

    // Мутация: публиковать на каждую подписку панели → красный.
    #[tokio::test]
    async fn bus_viewers_edges_only() {
        let bus = Bus::new("x".into());
        let mut tap = bus.tap();
        assert!(!bus.viewers());
        let p1 = bus.subscribe(SubKind::Panel);
        assert!(bus.viewers());
        let p2 = bus.subscribe(SubKind::Panel);
        let m = bus.subscribe(SubKind::Module);
        drop(p1);
        drop(m);
        assert!(bus.viewers());
        drop(p2);
        assert!(!bus.viewers());
        bus.publish(ev(9));
        let mut got = Vec::new();
        while let Ok(e) = tap.try_recv() {
            got.push(Event::clone(&e));
        }
        assert_eq!(got, [viewers(true), viewers(false), ev(9)]);
    }

    // Переполненная последняя панель — тоже край 1→0.
    #[tokio::test]
    async fn bus_viewers_false_when_last_panel_overflows() {
        let bus = Bus::new("x".into());
        let mut m = bus.subscribe(SubKind::Module);
        let p = bus.subscribe(SubKind::Panel);
        assert_eq!(next(&mut m).await, viewers(true));
        // Буфер панели: `viewers: true` и ещё `EVENTS_CAP - 1` — полон, но не переполнен.
        for n in 0..EVENTS_CAP as u32 - 1 {
            bus.publish(ev(n));
            next(&mut m).await;
        }
        assert!(bus.viewers());
        bus.publish(ev(99));
        assert!(!bus.viewers());
        assert_eq!(next(&mut m).await, ev(99));
        assert_eq!(next(&mut m).await, viewers(false));
        drop(p);
        assert!(m.rx.try_recv().is_err());
    }
}
