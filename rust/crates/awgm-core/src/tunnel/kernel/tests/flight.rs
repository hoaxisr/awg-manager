//! Замок «создание в полёте» и номер без пула (P4a).

use super::*;

// --- P4a, задача 6: замок «создание в полёте» и номер без пула (В3).

use crate::grant::granted;
use crate::ndms::facade::GuestError;
use awgm_proto::ndms::IfaceClass;

/// `taken` модуля — по снимку хранилища в момент вызова (так его считает core.sock).
fn taken_now(x: &Fx) -> impl Fn(&str) -> bool + Sync + use<> {
    let snap = x.w.store.get();
    move |id: &str| snap.tunnels.iter().any(|(_, t)| t.link().is_some_and(|l| l.ndms() == id) || t.creating() == Some(id))
}

async fn guest_opkgtun(x: &Fx) -> Result<Created, GuestError> {
    let taken = taken_now(x);
    x.w.ndms.create_guest(&granted(), &"hello".parse().unwrap(), IfaceClass::OpkgTun, &"srv-1".parse().unwrap(), "", &taken).await
}

/// Голые POST создания по порядку.
fn created(x: &Fx) -> Vec<(String, Instant)> {
    x.f.requests()
        .into_iter()
        .filter_map(|r| {
            let o = r.body["interface"].as_object()?;
            o.values().all(|v| *v == json!({})).then(|| (o.keys().next().cloned().unwrap_or_default(), r.at))
        })
        .collect()
}

/// Хук на каждое из `n` созданий по мере POST.
async fn hook_creates(x: &Fx, n: usize) {
    for i in 0..n {
        until(|| created(x).len() > i).await;
        let id = created(x)[i].0.clone();
        x.ndms_creates(&id, &id.to_lowercase()).await;
    }
}

// Review Focus 5. Мутация: замок в туннеле после мутатора выбора номера → модуль берёт
// замок в окне список→мутатор туннеля, оба `OpkgTun0`, красный.
#[tokio::test]
async fn flight_tunnel_then_guest_get_different_ids() {
    const DELAY: Duration = Duration::from_millis(200);
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Delay(DELAY, Box::new(Reply::Created("OpkgTun0"))));
    f.rule(&s(create_b("OpkgTun1")), Reply::Created("OpkgTun1"));
    f.list_delay(DELAY);
    let x = fx(f).await;
    x.gw();
    x.seed(tun_with(|_| {}), None).await;
    let guest = async {
        // Список туннеля у фейка: туннель уже под замком.
        until(|| x.f.gets("/rci/show/interface") >= 1).await;
        guest_opkgtun(&x).await
    };
    let (r, g, ()) = tokio::join!(x.start(StartMode::Cold), guest, hook_creates(&x, 2));
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{:?}", r.result);
    assert_eq!(x.t().link().unwrap().ndms(), "OpkgTun0");
    assert_eq!(g.unwrap().id(), "OpkgTun1");
    let c = created(&x);
    assert_eq!(c.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["OpkgTun0", "OpkgTun1"]);
    assert!(c[1].1 >= c[0].1 + DELAY, "POST модуля до ответа на POST туннеля");
}

// Review Focus 5. Мутация: замок в `create_free` после `confirm_all` → список туннеля в
// полёте модуля, оба `OpkgTun0`, красный.
#[tokio::test]
async fn flight_guest_then_tunnel_get_different_ids() {
    const DELAY: Duration = Duration::from_millis(200);
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Delay(DELAY, Box::new(Reply::Created("OpkgTun0"))));
    f.rule(&s(create_b("OpkgTun1")), Reply::Created("OpkgTun1"));
    f.list_delay(DELAY);
    let x = fx(f).await;
    x.gw();
    x.seed(tun_with(|_| {}), None).await;
    let tunnel = async {
        // Список модуля у фейка: модуль уже под замком.
        until(|| x.f.gets("/rci/show/interface") >= 1).await;
        x.start(StartMode::Cold).await
    };
    let (g, r, ()) = tokio::join!(guest_opkgtun(&x), tunnel, hook_creates(&x, 2));
    assert_eq!(g.unwrap().id(), "OpkgTun0");
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{:?}", r.result);
    assert_eq!(x.t().link().unwrap().ndms(), "OpkgTun1");
    let guest_post = created(&x)[0].1;
    let lists: Vec<Instant> = x.f.requests().into_iter().filter(|r| r.method == "GET").map(|r| r.at).collect();
    assert_eq!(lists.len(), 2, "список модуля и список туннеля");
    assert!(lists[1] >= guest_post + DELAY, "список туннеля до ответа на POST модуля");
}

// В3: номера модулей в `core.json` не пишутся. Мутация: `set_creating` номера модуля в
// хранилище → байты изменились, красный.
#[tokio::test]
async fn flight_core_json_has_no_guest_numbers() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
    let x = fx(f).await;
    x.seed(tun_with(|_| {}), None).await;
    let before = std::fs::read(x.d.join("core.json")).unwrap();
    let (g, ()) = tokio::join!(guest_opkgtun(&x), hook_creates(&x, 1));
    assert_eq!(g.unwrap().id(), "OpkgTun0");
    assert_eq!(std::fs::read(x.d.join("core.json")).unwrap(), before);
}

// В3: `index N is too large` — причина «нет свободного номера», следующий не пробуется.
// Мутация: перебор следующего номера → два POST создания, красный.
#[tokio::test]
async fn tunnels_index_too_large_is_no_free_number() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Status("index 0 is too large"));
    let x = fx(f).await;
    x.gw();
    x.seed(tun_with(|_| {}), None).await;
    let r = x.start(StartMode::Cold).await;
    assert_eq!(r.result, Err(Reason::Rejected("нет свободного номера".into())));
    assert_eq!(created(&x).len(), 1);
    assert_eq!(x.t().creating(), None);
}

// pingcheck B11. Мутация: без проверки вида устройства → `awg set` чужому или пропавшему, красный.
#[tokio::test]
async fn pingcheck_renew_port_only_for_own_device() {
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    let r = renew_port(&x.w, &x.id).await;
    assert_eq!((r.result, x.lines()), (Ok(()), vec![awg("set opkgtun3 listen-port 0")]));
    assert!(r.sent.any && r.sent.updown.is_none());
    for dev in [None, Some("tun")] {
        let x = linked(tun_with(|_| {}), LABEL, "running", dev).await;
        let r = renew_port(&x.w, &x.id).await;
        assert!(matches!(r.result, Err(Reason::Kernel(_))), "{dev:?}: {:?}", r.result);
        assert_eq!((r.sent, x.lines()), (Sent::default(), vec![]), "{dev:?}");
    }
}
