//! MTU, сменённый в Keenetic (B55).

use super::*;

const W2: &str = "Wireguard2";

impl Sx {
    /// Роутер держит `mtu`; список читают, когда наша запись MTU уже устоялась.
    async fn router_mtu(&self, mtu: Value) {
        self.f.set_iface(W2, json!({ "mtu": mtu }));
        tokio::time::sleep(CONF_SETTLE).await;
        self.list().await;
    }

    async fn list(&self) {
        self.w.ndms.ifaces().confirm_all().await.unwrap();
        // Супервизор видит список не по хуку — вперёд проходит он.
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.sync().await;
    }

    async fn other(&self) -> Option<u16> {
        self.t().view(&id(A)).await.unwrap().observed.router_mtu
    }

    async fn edit(&self, f: impl FnOnce(&mut InterfaceEdit)) {
        self.t().edit(&id(A), edit_iface(&self.rec_of(A).unwrap(), f)).await.unwrap();
        self.sync().await;
    }

    /// MTU, ушедшие роутеру.
    fn mtus(&self) -> Vec<u64> {
        let one = |c: &Value| c["interface"][W2]["ip"]["mtu"].as_u64();
        self.posts().iter().flat_map(|p| p.as_array().cloned().unwrap_or_else(|| vec![p.clone()])).filter_map(|c| one(&c)).collect()
    }
}

/// Работающий nativewg с MTU 1420 в записи и `mtu` в роутере.
async fn drifted(mtu: u16) -> Sx {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.settled_peer("192.0.2.1:51820");
    x.go();
    x.sync().await;
    x.router_mtu(json!(mtu)).await;
    x.reset();
    x
}

// Мутации: не сравнивать с записью; отсутствующее поле считать числом; смотреть и kernel → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b55_other_mtu_is_shown() {
    let x = drifted(1300).await;
    assert_eq!(x.other().await, Some(1300));
    for (mtu, want) in [(json!(1420), None), (json!(1400), Some(1400)), (Value::Null, None)] {
        x.router_mtu(mtu.clone()).await;
        assert_eq!(x.other().await, want, "{mtu}");
    }
    assert!(x.posts().is_empty(), "{:?}", x.posts());

    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.f.set_iface("OpkgTun3", json!({"mtu": 1300}));
    x.go();
    x.list().await;
    assert_eq!(x.other().await, None);
}

// О чужом MTU говорит ближайший список, один раз. Мутации: списки не смотреть; говорить на каждый → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b55_list_tells_once() {
    let x = drifted(1420).await;
    let mut tap = x.w.bus.tap();
    let mut told = || std::iter::from_fn(|| tap.try_recv().ok()).filter(|e| matches!(&**e, BusEvent::Core(CoreEvent::TunnelChanged { .. }))).count();
    for (mtu, want) in [(1300, 1), (1300, 0), (1420, 1), (1420, 0)] {
        x.router_mtu(json!(mtu)).await;
        assert_eq!(told(), want, "{mtu}");
    }
}

// Список, снятый сразу за нашей записью MTU, ещё показывает прежний. Мутация: без срока (`mtu_sent`) → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b55_own_write_is_not_a_difference() {
    let x = drifted(1420).await;
    x.edit(|e| e.mtu = 1380).await;
    assert_eq!((x.mtus(), x.other().await), (vec![1380], None));
    x.list().await;
    assert_eq!(x.other().await, None);
    // Роутер так и не сменил — это уже расхождение.
    x.router_mtu(json!(1420)).await;
    assert_eq!(x.other().await, Some(1420));
}

// Принять значение роутера: в запись, роутеру — ничего. Мутация: MTU прежней записи считать тем, что в роутере → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b55_accept_sends_nothing() {
    for conf in ["running", "disabled"] {
        let x = drifted(1300).await;
        if conf == "disabled" {
            x.t().set_enabled(&id(A), false).await.unwrap();
            x.sync().await;
            x.hook(layer(W2, "nwg2", "conf", conf)).await;
            x.sync().await;
            x.f.clear();
        }
        x.edit(|e| e.mtu = 1300).await;
        let t = x.rec_of(A).unwrap();
        assert_eq!((t.interface().mtu, t.on_router().is_some(), t.stale()), (1300, false, false), "{conf}");
        assert_eq!((x.posts(), x.other().await), (vec![], None), "{conf}");
    }
}

// Вернуть своё: запись та же, роутеру — её MTU; второй раз слать нечего. Мутации: ничего не слать; «было»
// брать из последней нашей правки, а не из роутера → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b55_restore_sends_recorded() {
    let mut x = drifted(1300).await;
    let was = x.rec_of(A);
    x.t().restore_mtu(&id(A)).await.unwrap();
    x.sync().await;
    assert_eq!((x.mtus(), x.other().await, x.rec_of(A) == was), (vec![1420], None, true));
    assert_eq!(x.ups(), [] as [bool; 0]);
    x.t().restore_mtu(&id(A)).await.unwrap();
    x.sync().await;
    assert_eq!(x.mtus(), [1420]);

    // После своей правки — тоже.
    x.edit(|e| e.mtu = 1380).await;
    x.router_mtu(json!(1300)).await;
    x.reset();
    x.t().restore_mtu(&id(A)).await.unwrap();
    x.sync().await;
    assert_eq!(x.mtus(), [1380]);
}

// Роутер не принял — причина и «не применено», а не тишина. Мутация: расхождение и при «не применено» → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b55_refused_restore_is_told() {
    let x = drifted(1300).await;
    x.f.rule("\"mtu\"", Reply::Status("bad mtu"));
    x.t().restore_mtu(&id(A)).await.unwrap();
    x.sync().await;
    x.router_mtu(json!(1300)).await;
    let o = x.t().view(&id(A)).await.unwrap().observed;
    assert!(o.stale && o.router_mtu.is_none() && matches!(o.state, State::Error(Reason::Rejected(_))), "{o:?}");
}

// Правка другого увиденное расхождение не затирает. Мутация: MTU роутера — «прежним» у любой правки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b55_other_edit_leaves_it() {
    let x = drifted(1300).await;
    x.edit(|e| e.dns = vec!["192.0.2.53".parse().unwrap()]).await;
    x.t().edit(&id(A), TunnelEdit { name: Some("новое".into()), ..TunnelEdit::default() }).await.unwrap();
    x.sync().await;
    assert!(!x.posts().is_empty());
    assert_eq!((x.mtus(), x.other().await), (vec![], Some(1300)));
}

// Пока человек не выбрал, запуск чужой MTU не трогает. Мутация: старт шлёт MTU записи → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b55_start_leaves_it() {
    let x = drifted(1300).await;
    for on in [false, true] {
        x.t().set_enabled(&id(A), on).await.unwrap();
        x.sync().await;
        x.hook(layer(W2, "nwg2", "conf", if on { "running" } else { "disabled" })).await;
        x.sync().await;
    }
    assert_eq!(x.ups(), [false, true]);
    x.list().await;
    assert_eq!((x.mtus(), x.other().await), (vec![], Some(1300)));
}
