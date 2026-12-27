//! `tunnel.changed` от задачи (П2, F2).

use super::*;
use super::reroute::live;

// --- tunnel.changed от задачи (П2, F2) ---
//
// F2: уведомление о памяти видно отдельно от опустения очереди — очередь держит тест
// (`hold`), счёт — после `sync`, без окон по времени.

// Смена памяти (`send_if_modified`): Boot nativewg — активный WAN (573) и адрес после
// перенацеливания (727); с адресом пира из ядра — ещё 657. Повтор того же события память
// не меняет — два уведомления: начало работы и опустение. Мутации: без уведомления о
// памяти → меньше при удержании; уведомление без проверки итога `send_if_modified` → 3 на
// повторе; без уведомления на опустении → 1 на повторе. Красный.
#[tokio::test(start_paused = true)]
async fn tunnel_changed_on_task_memory_change() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    x.hold();
    x.ev(Event::Boot);
    x.sync().await;
    assert_eq!(x.changes(), 2);
    assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"));
    assert_eq!(x.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
    x.release();
    x.ev(Event::Boot);
    x.sync().await;
    assert_eq!(x.changes(), 2);

    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set(Be::N.kernel(), vec![live("192.0.2.1:51820", true)]);
    x.go();
    x.hold();
    x.ev(Event::Boot);
    x.sync().await;
    // 573 и 657; перенацеливания нет — адрес в ядре тот же.
    assert_eq!(x.changes(), 2);
    assert_eq!(x.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
}

// Событие без смены памяти и записи — ровно два уведомления: начало работы из простоя и
// опустение очереди. Мутация: не слать на одном из переходов → 1, красный.
#[tokio::test(start_paused = true)]
async fn tunnel_changed_when_queue_drains() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.intent(false).await;
    x.go();
    let before = x.mem();
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.changes(), 2);
    assert_eq!(x.mem(), before);
    assert_eq!(x.sent(), (0, 0));
}

// Причина, активный WAN, адрес и снятие причины (места 348, 727, 769, 897; 324 —
// неподтверждённый `up`) — каждое со своим уведомлением при удержанной очереди. Мутация:
// любое из мест без уведомления → счёт меньше, красный.
#[tokio::test(start_paused = true)]
async fn tunnel_changed_on_reason_wan_endpoint_change() {
    // Отказ шага ставит причину.
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.rule("\"up\":true", Reply::Status("busy"));
    x.go();
    x.hold();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.changes(), 1);
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());

    // Снятие причины удачным стартом (897): неподтверждённый `up` (324) и сама причина.
    x.f.clear_rules();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.changes(), 2);
    assert_eq!(x.reason(), None);

    // Смена активного WAN (727): failover nativewg на ISP2.
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.converge().await;
    x.isp2(false);
    x.hold();
    x.ev(Event::Wan(WanChange::Up("ISP2".into())));
    x.sync().await;
    assert_eq!(x.changes(), 1);
    assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));

    // Новый адрес правкой (769).
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.converge().await;
    let p = x.t().peer().clone();
    let e = record::PeerEdit {
        public_key: p.public_key,
        preshared_key: None,
        endpoint: "192.0.2.9:51820".into(),
        allowed_ips: p.allowed_ips,
        persistent_keepalive: p.persistent_keepalive,
    };
    let old = x.t();
    x.owned(move |d, id| record::edit(d, id, record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }, None)).await;
    x.hold();
    x.ev(Event::Edited(Box::new(old)));
    x.sync().await;
    assert_eq!(x.changes(), 1);
    assert_eq!(x.mem().endpoint, Some("192.0.2.9:51820".parse().unwrap()));
}

// П2: занятость по любому поводу — `tunnel.changed` на переходе простой → занята, сразу
// при постановке события, до шага. Включённый туннель стоит с `WanDown`; `Wan(Up)` его
// поднимает — без записи и своего хука. Мутация: без уведомления на этом переходе → 0,
// красный.
#[tokio::test(start_paused = true)]
async fn tunnel_changed_when_wan_starts_work() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.no_wan();
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    assert_eq!(x.reason(), Some(Reason::WanDown));
    x.changes();
    let up = x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
    assert_eq!(up, [WanChange::Up("PPPoE0".into())]);
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    assert!(x.mem().busy);
    assert_eq!(x.changes(), 1);
    x.sync().await;
    assert_eq!(x.reason(), None);
    assert_eq!(x.ups(), [true]);
}
