//! Чтение списка и наблюдения.

use super::*;

// Финальное ревью I3: NDMS не отвечает — список туннелей спрашивает карту один раз, а не
// на каждый туннель. Мутация: снимок на туннель → три GET, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i3_list_one_snapshot_for_all() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.add(B, Backend::NativeWg, 3, "disabled", None, |_| {}).await;
    x.add("t-cccccc", Backend::NativeWg, 4, "disabled", None, |_| {}).await;
    for id in [A, B, "t-cccccc"] {
        x.owned(id, |d, id| record::set_enabled(d, id, false)).await;
    }
    x.go();
    x.sync().await;
    x.f.rule("", Reply::FailList);
    x.w.ndms.ifaces().mark_dirty();
    let gets = x.f.gets("/rci/show/interface");
    let all = x.t().list().await;
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|v| v.observed.state == State::Error(Reason::NdmsSilent)), "{all:?}");
    assert_eq!(x.f.gets("/rci/show/interface"), gets + 1);
}

impl Sx {
    /// Хук, как его пишет скрипт NDMS: в spool (карта и ожидание создания у фасада) и
    /// в приёмник супервизора.
    pub(super) async fn ndm(&self, h: Hook) {
        let kind = match h.kind {
            HookKind::IfCreated => "ifcreated",
            HookKind::IfDestroyed => "ifdestroyed",
            HookKind::IfLayerChanged => "iflayerchanged",
            HookKind::IfIpChanged => "ifipchanged",
            HookKind::Time => "time",
        };
        let line = format!("type={kind}&id={}&system_name={}&layer={}&level={}&address=&t=0.00\n", h.id, h.system_name, h.layer, h.level);
        let spool = self.d.join("spool").join(crate::ndms::hooks::SPOOL_FILE);
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(spool).unwrap(), line.as_bytes()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.hooks.send(h).await.unwrap();
        self.sync().await;
    }
}

// Решение владельца 21.12 (П1–П5): GET списка интерфейсов на операцию nativewg —
// создание 0, правка 1, 10 × список туннелей 0, стоп 1, старт 1, снос 1. Первый старт
// после создания — 2: хук `ifcreated` своей записи делает карту грязной (появление кладёт
// в карту только список), её снимает предпроверка шага, затем свежая проверка записи.
// Мутации: П1–П5 по отдельности, без `imported` или без его снятия сносом, свой хук
// импорта грязнит карту, предпроверка без сверки с картой → GET не те, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_list_gets_per_op_nativewg() {
    let mut x = sx().await;
    // NDMS шлёт `ifcreated` до ответа импорта: свой хук приходит раньше `set_link`.
    let imported = Reply::Imported { created: "Wireguard2", intersects: "" };
    x.f.rule("\"import\"", Reply::Delay(Duration::from_secs(1), Box::new(imported)));
    x.f.rule("\"name\":\"Wireguard2\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg2"}}}"#));
    std::fs::create_dir_all(x.w.sysfs.join("nwg2")).unwrap();
    x.go();
    x.sync().await;
    let ex = |kind, level: &str| Hook { kind, level: level.into(), ..layer("Wireguard2", "nwg2", if level.is_empty() { "" } else { "conf" }, "") };
    let lists = |x: &Sx| x.f.requests().iter().filter(|r| r.method == "GET" && r.path == "/rci/show/interface/").count();
    let g = lists(&x);
    let mut c = sample("new");
    c.backend = Backend::NativeWg;
    let id = x.t().create(c).await.unwrap();
    until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
    x.ndm(ex(HookKind::IfCreated, "")).await;
    until(|| x.rec_of(&id.to_string()).unwrap().link().is_some()).await;
    x.sync().await;
    let create = lists(&x) - g;
    let g = lists(&x);
    x.t().set_enabled(&id, true).await.unwrap();
    until(|| x.ups().contains(&true)).await;
    x.ndm(ex(HookKind::IfLayerChanged, "running")).await;
    let start = lists(&x) - g;
    let g = lists(&x);
    let i = x.rec_of(&id.to_string()).unwrap().interface().clone();
    let e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
    x.t().edit(&id, TunnelEdit { interface: Some(e), ..TunnelEdit::default() }).await.unwrap();
    x.sync().await;
    let edit = lists(&x) - g;
    let g = lists(&x);
    for _ in 0..10 {
        assert_eq!(x.t().list().await.len(), 1);
    }
    let list = lists(&x) - g;
    let g = lists(&x);
    x.t().set_enabled(&id, false).await.unwrap();
    until(|| x.ups().contains(&false)).await;
    x.ndm(ex(HookKind::IfLayerChanged, "disabled")).await;
    let stop = lists(&x) - g;
    let g = lists(&x);
    x.t().set_enabled(&id, true).await.unwrap();
    until(|| x.ups().iter().filter(|u| **u).count() == 2).await;
    x.ndm(ex(HookKind::IfLayerChanged, "running")).await;
    let restart = lists(&x) - g;
    let g = lists(&x);
    x.t().delete(&id).await.unwrap();
    x.f.drop_iface("Wireguard2");
    x.ndm(ex(HookKind::IfDestroyed, "")).await;
    let delete = lists(&x) - g;
    // Тот же id после сноса — уже чужой (пользователь): засчитанное импорту снято.
    let g = lists(&x);
    x.ndm(ex(HookKind::IfCreated, "")).await;
    let foreign = lists(&x) - g;
    assert_eq!((create, start, edit, list, stop, restart, delete, foreign), (0, 1, 1, 0, 1, 1, 1, 1));
}

#[tokio::test(start_paused = true)]
async fn tunnels_view_observes_each_call() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |c| c.name = "view".into()).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    x.go();
    x.sync().await;
    assert_eq!(x.state(A).await, State::Stopped);
    x.iface("Wireguard2", &link::description("view", &id(A)), "running");
    x.w.ndms.ifaces().mark_dirty();
    assert_eq!(x.state(A).await, State::External);
    let all = x.t().list().await;
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].id.clone(), all[0].tunnel.name(), all[0].observed.state.clone()), (id(A), "view", State::External));
}
