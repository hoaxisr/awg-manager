//! События шины (П2, П3, В12).

use super::*;

// --- События шины (П2, П3, В12) ---

type Tap = mpsc::UnboundedReceiver<Arc<BusEvent>>;

fn changed(i: &str) -> BusEvent {
    BusEvent::Core(CoreEvent::TunnelChanged { id: id(i) })
}

fn iface_changed(i: &str) -> BusEvent {
    BusEvent::Core(CoreEvent::IfaceChanged { id: i.into(), hook: HookName::IfLayerChanged })
}

/// Следующее событие; срок на приостановленных часах — только против зависания теста.
pub(super) async fn next(tap: &mut Tap) -> BusEvent {
    let e = tokio::time::timeout(Duration::from_secs(600), tap.recv()).await.expect("события нет");
    BusEvent::clone(&e.unwrap())
}

/// Всё, что уже на шине.
pub(super) fn drained(tap: &mut Tap) -> Vec<BusEvent> {
    std::iter::from_fn(|| tap.try_recv().ok().map(|e| BusEvent::clone(&e))).collect()
}

/// Супервизор запущен и сведён; события записей идут на шину.
async fn go_published(x: &mut Sx) -> Tap {
    x.go();
    x.sync().await;
    let tap = x.w.bus.tap();
    super::super::super::events::spawn(x.w.store.subscribe(), x.w.bus.clone());
    tap
}

// R002, П3: `tunnel.deleted` — когда записи на диске уже нет. Мутация: публиковать из
// `delete_body` до `forget` → запись ещё есть, красный.
#[tokio::test(start_paused = true)]
async fn tunnel_events_deleted_after_record_gone() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    let mut tap = go_published(&mut x).await;
    let t = x.t().clone();
    let job = tokio::spawn(async move { t.delete(&id(A)).await });
    loop {
        if let BusEvent::Core(CoreEvent::TunnelDeleted { id: d }) = next(&mut tap).await {
            assert_eq!(d, id(A));
            assert!(x.w.store.get().tunnels.get(&id(A)).is_none(), "событие до удаления записи");
            break;
        }
    }
    job.await.unwrap().unwrap();
}

// R002, П3: неудачное удаление записи не меняет — `tunnel.deleted` нет. Следующее
// удаление (ребёнка) — граница: до его события удалений не было. Мутация: событие до
// проверки детей → `TunnelDeleted{B}`, красный.
#[tokio::test(start_paused = true)]
async fn tunnel_events_no_deleted_on_failed_delete() {
    let mut x = sx().await;
    x.add(B, Backend::Kernel, 4, "disabled", None, |_| {}).await;
    x.add(A, Backend::Kernel, 3, "disabled", None, |c| c.wan = WanRef::Tunnel(id(B))).await;
    let mut tap = go_published(&mut x).await;
    let r = x.t().delete(&id(B)).await;
    assert!(matches!(r, Err(TunnelError::Record(RecordError::HasChildren { .. }))), "{r:?}");
    x.t().delete(&id(A)).await.unwrap();
    loop {
        match next(&mut tap).await {
            BusEvent::Core(CoreEvent::TunnelDeleted { id: d }) => {
                assert_eq!(d, id(A));
                break;
            }
            _ => continue,
        }
    }
    assert!(x.rec_of(B).is_some());
}

// Хук любого интерфейса — `iface.changed`; хук интерфейса туннеля — ещё и
// `tunnel.changed` (и второе — опустение очереди задачи). Мутация: без сравнения
// `link.ndms == h.id` → `tunnel.changed` на чужой хук, красный.
#[tokio::test(start_paused = true)]
async fn tunnel_changed_on_own_hook_and_iface_changed_always() {
    let x = sx_idle().await;
    let mut tap = x.w.bus.tap();
    x.hook(layer("PPPoE0", "ppp0", "link", "running")).await;
    x.hook(layer("Wireguard2", "nwg2", "ipv4", "running")).await;
    x.sync().await;
    // Хук, начало работы задачи, опустение её очереди.
    assert_eq!(drained(&mut tap), [iface_changed("PPPoE0"), iface_changed("Wireguard2"), changed(A), changed(A), changed(A)]);
}

// Сверка часов — на шину только `clock.set`, на каждую; список интерфейсов не перечитан.
// Туннелям с причиной `Dns`/`Ndms` она повод, как любой хук (Р27): здесь таких нет.
// Мутация: `iface.changed` и по этому хуку → лишнее событие с пустым id, красный.
#[tokio::test(start_paused = true)]
async fn clock_set_on_every_time_hook() {
    let mut x = sx().await;
    x.go();
    x.sync().await;
    let mut tap = x.w.bus.tap();
    let gets = x.f.gets("/rci/show/interface");
    for _ in 0..2 {
        x.ndm(Hook { kind: HookKind::Time, ..layer("", "", "", "") }).await;
    }
    x.sync().await;
    let set = BusEvent::Core(CoreEvent::ClockSet {});
    assert_eq!(drained(&mut tap), [set.clone(), set]);
    assert_eq!(x.f.gets("/rci/show/interface"), gets);
}

// Событие задаче без смены памяти и записи → ровно два `tunnel.changed` на шине (начало
// работы и опустение; уведомление задачи → цикл супервизора). Мутация: не слать на
// опустении → одно, красный.
#[tokio::test(start_paused = true)]
async fn tunnel_changed_when_queue_drains_published() {
    let x = sx_idle().await;
    let mut tap = x.w.bus.tap();
    x.t().x.send(&id(A), Event::World).unwrap();
    x.sync().await;
    // Начало работы из простоя и опустение очереди.
    assert_eq!(drained(&mut tap), [changed(A), changed(A)]);
}

// Решение о зависимости (C1): «поднят» — включён и интерфейс поднят в NDMS, рукопожатие
// не ждём. Мутация: `is_up` через `state == Running` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_is_up_ignores_handshake() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.go();
    x.sync().await;
    assert_eq!(x.state(A).await, State::Starting);
    assert!(x.t().is_up(&id(A)).await);
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    assert!(!x.t().is_up(&id(A)).await);
    x.owned(A, |d, id| record::set_enabled(d, id, true)).await;
    assert!(x.t().is_up(&id(A)).await);
    x.w.ndms.ifaces().apply(layer("OpkgTun3", "opkgtun3", "conf", "disabled"));
    assert!(!x.t().is_up(&id(A)).await);
    assert!(!x.t().is_up(&id(B)).await);
}

// Q6: загрузкам годен поднятый туннель модуля ядра и до рукопожатия, а «Старт», чьё устройство ещё не создано, — нет,
// хотя оба `starting`. Мутации: годен всякий `Starting`; ждать `Running` → красный.
#[tokio::test(start_paused = true)]
async fn q6_downloads_wait_for_the_interface() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "disabled", None, |c| c.enabled = false).await;
    x.go();
    x.sync().await;
    x.t().set_enabled(&id(A), true).await.unwrap();
    let via = crate::update::Via(x.t().clone());
    let route = async || (x.state(A).await, via.interface(Some(&id(A))).await.map_err(|e| e.to_string()));
    assert_eq!(route().await, (State::Starting, Err("туннель «tun» не работает".to_owned())));
    x.dev("opkgtun3", "amneziawg");
    x.w.ndms.ifaces().apply(layer("OpkgTun3", "opkgtun3", "conf", "running"));
    assert_eq!(route().await, (State::Starting, Ok(Some("opkgtun3".to_owned()))));
}

fn fresh_peer() -> Vec<PeerStat> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    vec![PeerStat { public_key: [0; 32], endpoint: None, last_handshake: Some(now - 5), rx: 0, tx: 0, allowed_ips: vec![] }]
}

/// Хук своего интерфейса: на шине `iface.changed`, затем `tunnel.changed` от хука —
/// состояние читается по его получении; после разбора — ещё два: начало работы задачи и
/// опустение её очереди. Без `tunnel.changed` от хука их было бы два вместо трёх.
async fn state_on_changed(x: &Sx, tap: &mut Tap, i: &str, h: Hook) -> State {
    let ndms = h.id.clone();
    x.hook(h).await;
    assert_eq!(next(tap).await, iface_changed(&ndms));
    assert_eq!(next(tap).await, changed(i));
    let st = x.state(i).await;
    x.sync().await;
    assert_eq!(drained(tap), [changed(i), changed(i)]);
    st
}

// В12: nativewg `running` — по слою `link` (его ведёт хук NDMS), не по рукопожатию;
// переход в обе стороны — `tunnel.changed`, и читающий по событию видит новое
// состояние. Мутации: nativewg по рукопожатию → `running` сразу; событие только на слой
// `conf` → одно `tunnel.changed` вместо двух; `link_up` как «любой уровень» → после
// `pending` всё ещё `running`. Красный.
#[tokio::test(start_paused = true)]
async fn nativewg_running_follows_link_hook() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.wg.set("nwg2", fresh_peer());
    x.go();
    x.sync().await;
    assert_eq!(x.state(A).await, State::Starting);
    let mut tap = x.w.bus.tap();
    assert_eq!(state_on_changed(&x, &mut tap, A, layer("Wireguard2", "nwg2", "link", "running")).await, State::Running);
    assert_eq!(state_on_changed(&x, &mut tap, A, layer("Wireguard2", "nwg2", "link", "pending")).await, State::Starting);
}

// Пробел до R005: у kernel `running` — по свежему рукопожатию в момент запроса, слой
// `link` (у OpkgTun он `running` сразу на `up`) не читается; события о переходе нет.
// Мутация: правило `link_up` и для kernel → `running` до рукопожатия, красный.
#[tokio::test(start_paused = true)]
async fn kernel_running_by_handshake_not_by_link() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.go();
    x.sync().await;
    x.hook(layer("OpkgTun3", "opkgtun3", "link", "running")).await;
    x.sync().await;
    assert_eq!(x.state(A).await, State::Starting);
    let mut tap = x.w.bus.tap();
    x.wg.set("opkgtun3", fresh_peer());
    assert_eq!(x.state(A).await, State::Running);
    x.sync().await;
    // R005: событие появится с уведомлением модуля ядра — тогда здесь `tunnel.changed`.
    assert_eq!(drained(&mut tap), []);
}
