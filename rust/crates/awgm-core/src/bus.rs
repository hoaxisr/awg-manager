//! Шина событий ядра: события туннелей и интерфейсов, инвалидации и потоки модулей — для
//! подписчиков (модули, панель) и для надзора модулей (`tap`). Буфер подписчика —
//! `EVENTS_CAP`: переполненный подписчик удаляется (поток закрывается), а не теряет события
//! молча. Счёт подписчиков панели даёт `viewers` (только переходы 0↔1). Остановка ядра
//! закрывает шину (`close`): потоки подписчиков кончаются, новых подписок нет.

use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use awgm_proto::events::CoreEvent;
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use tokio::sync::mpsc;

/// Буфер подписчика (как `HOOKS_CAP`, П4).
pub const EVENTS_CAP: usize = 64;

/// Вариант, его имя на проводе и место в `ALL` — одной строкой: в перечне для сверки с фронтом
/// не бывает пропусков.
macro_rules! resources {
    ($($variant:ident => $name:literal),+) => {
        /// Ключ ядра в инвалидации панели. Набор закрытый: фронт знает его весь.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Resource {
            $($variant),+
        }

        impl Resource {
            #[cfg(test)]
            const ALL: &[Resource] = &[$(Resource::$variant),+];

            fn as_str(self) -> &'static str {
                match self {
                    $(Resource::$variant => $name),+
                }
            }
        }
    };
}

resources!(Listen => "listen", Modules => "modules", Ports => "ports", Publications => "publications", Settings => "settings", Tunnels => "tunnels");

/// Ключ модуля: только объявленный в его манифесте, а такой начинается с `<имя>.` (`Manifest::parse`) и с
/// ключом ядра не совпадёт.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleKey(String);

impl ModuleKey {
    pub fn declared(m: &Manifest, key: &str) -> Option<ModuleKey> {
        m.resources.iter().find(|r| *r == key).cloned().map(ModuleKey)
    }
}

/// Произвольную строку не вмещает: ключ ядра — из `Resource`, модуля — из его манифеста.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Core(Resource),
    Module(ModuleKey),
}

impl Key {
    pub fn as_str(&self) -> &str {
        match self {
            Key::Core(r) => r.as_str(),
            Key::Module(k) => &k.0,
        }
    }

    #[cfg(test)]
    pub fn module(key: &str) -> Key {
        Key::Module(ModuleKey(key.to_owned()))
    }
}

impl From<Resource> for Key {
    fn from(r: Resource) -> Key {
        Key::Core(r)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Core(CoreEvent),
    /// Событие одному модулю: другим о нём знать незачем.
    Module { to: ModuleName, event: CoreEvent },
    Invalidated { resource: Key, reason: String },
    Stream { name: String, data: serde_json::Value },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubKind {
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
    closed: bool,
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

    pub fn instance_id(&self) -> &str {
        &self.x.instance_id
    }

    /// Каждому подписчику — `try_send`; буфер полон — подписчик удаляется: его `recv` после
    /// вычитки буфера даёт `None`. Последний подписчик панели удалён так — `viewers: false`.
    pub fn publish(&self, e: Event) {
        lock(&self.x.subs).deliver(e);
    }

    /// Подписка с буфером `EVENTS_CAP`. Первый подписчик панели — `viewers: true` под тем же
    /// замком, что и добавление: между ними чужой публикации нет. `None` — шина закрыта.
    pub fn subscribe(&self, kind: SubKind) -> Option<Sub> {
        let (tx, rx) = mpsc::channel(EVENTS_CAP);
        let mut s = lock(&self.x.subs);
        if s.closed {
            return None;
        }
        let id = s.next;
        s.next += 1;
        let first = kind == SubKind::Panel && s.panels() == 0;
        s.list.push((id, kind, tx));
        if first {
            s.deliver(Event::Core(CoreEvent::Viewers { present: true }));
        }
        Some(Sub { rx, id, bus: self.clone() })
    }

    /// Остановка ядра: потоки всех подписчиков кончаются (после вычитки буфера), новые
    /// подписки — `None`. Плавная остановка сервера закрывает только простаивающие соединения:
    /// поток событий без конца держал бы её до границы. `tap` не закрывается — надзор модулей
    /// останавливается своей командой.
    pub fn close(&self) {
        let mut s = lock(&self.x.subs);
        s.closed = true;
        let panels = s.panels();
        s.list.clear();
        if panels > 0 {
            s.deliver(Event::Core(CoreEvent::Viewers { present: false }));
        }
    }

    /// Все события без границы буфера — внутренний потребитель (надзор модулей), не клиент.
    pub fn tap(&self) -> mpsc::UnboundedReceiver<Arc<Event>> {
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&self.x.subs).taps.push(tx);
        rx
    }

    /// Есть подписчик панели.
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
    /// `None` — поток закрыт ядром (переполнение). Потребители ядра читают через `Stream`.
    #[cfg(test)]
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

    /// Ключи модулей сверяют их манифесты: frontend/src/lib/modules/*/resources.test.ts.
    #[test]
    fn resource_keys_match_frontend_union() {
        let ts = include_str!("../../../../frontend/src/lib/stores/storeRegistry.ts");
        // Тип собран из этого списка: ключ, дописанный мимо него, роняет тест.
        assert!(ts.contains(
            "export type ResourceKey = (typeof CORE_RESOURCE_KEYS)[number] | ModuleResourceKey;\n"
        ));
        let (_, list) = ts.split_once("export const CORE_RESOURCE_KEYS = [").unwrap();
        let (list, _) = list.split_once("] as const;").unwrap();
        let mut front: Vec<&str> =
            list.split(',').map(|k| k.trim().trim_matches('\'')).filter(|k| !k.is_empty()).collect();
        front.sort_unstable();
        let mut core: Vec<&str> = Resource::ALL.iter().map(|r| r.as_str()).collect();
        core.sort_unstable();
        assert_eq!(front, core);
    }

    fn ev(n: u32) -> Event {
        Event::Invalidated { resource: Key::module("r"), reason: n.to_string() }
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
        let mut a = bus.subscribe(SubKind::Module).unwrap();
        let mut b = bus.subscribe(SubKind::Module).unwrap();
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
        let mut slow = bus.subscribe(SubKind::Module).unwrap();
        let mut fast = bus.subscribe(SubKind::Module).unwrap();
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
        let p1 = bus.subscribe(SubKind::Panel).unwrap();
        assert!(bus.viewers());
        let p2 = bus.subscribe(SubKind::Panel).unwrap();
        let m = bus.subscribe(SubKind::Module).unwrap();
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
        let mut m = bus.subscribe(SubKind::Module).unwrap();
        let p = bus.subscribe(SubKind::Panel).unwrap();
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

    // Остановка ядра. Мутация: `close` без очистки списка → поток не кончается, срок на
    // приостановленных часах — красный; без флага — подписка после закрытия живая, красный.
    #[tokio::test(start_paused = true)]
    async fn bus_close_ends_streams_and_refuses_new() {
        let bus = Bus::new("x".into());
        let mut tap = bus.tap();
        let mut m = bus.subscribe(SubKind::Module).unwrap();
        let mut p = bus.subscribe(SubKind::Panel).unwrap();
        bus.publish(ev(1));
        bus.close();
        assert_eq!(next(&mut m).await, viewers(true));
        assert_eq!(next(&mut m).await, ev(1));
        let end = tokio::time::timeout(Duration::from_secs(1), m.recv()).await.expect("поток модуля не закрыт");
        assert_eq!(end, None);
        assert_eq!(next(&mut p).await, viewers(true));
        assert_eq!(next(&mut p).await, ev(1));
        assert_eq!(tokio::time::timeout(Duration::from_secs(1), p.recv()).await.expect("поток панели не закрыт"), None);
        assert!(bus.subscribe(SubKind::Panel).is_none());
        assert!(!bus.viewers());
        let mut got = Vec::new();
        while let Ok(e) = tap.try_recv() {
            got.push(Event::clone(&e));
        }
        assert_eq!(got, [viewers(true), ev(1), viewers(false)]);
    }
}
