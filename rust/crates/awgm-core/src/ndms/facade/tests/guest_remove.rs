//! Тесты снятия и чтения интерфейсов модулей.

use super::*;

// Мутация: `snapshot(Duration::MAX)` вместо свежего списка → GET не вырос, красный.
#[tokio::test]
async fn guest_remove_checks_fresh_list_label() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard2", json!({"description":"srv [awgm:hello/srv-1]"}));
    f.set_iface("Wireguard3", json!({"description":"x [awgm:other/x]"}));
    f.set_iface("Wireguard4", json!({"description":"plain"}));
    let c = chan_on(f).await;
    let rm = async |id: &str| c.r.ndms.remove_guest(&granted(), &hello(), id).await;
    let lists = || c.f.gets("/rci/show/interface");
    for (id, want) in [("Wireguard3", Err(GuestError::NotOwned)), ("Wireguard4", Err(GuestError::NotOwned)), ("Wireguard9", Ok(GuestRemoved::Absent))] {
        let before = lists();
        assert_eq!(rm(id).await, want, "{id}");
        assert_eq!(lists(), before + 1, "{id}: свежий список");
    }
    assert!(cmds(&c.f).is_empty(), "{:?}", cmds(&c.f));
    let before = lists();
    assert_eq!(rm("Wireguard2").await, Ok(GuestRemoved::Gone));
    assert_eq!(lists(), before + 1);
    assert_eq!(cmds(&c.f), vec![json!({"interface":{"Wireguard2":{"no":true}}})]);
}

fn aa() -> ModuleName {
    "aa".parse().unwrap()
}

// Q3. Метка другого модуля, туннеля и описание без метки — не наши. Мутации: сравнение по
// началу строки `[awgm:aa` → снесён и `aab`; по карте вместо свежего списка → GET не вырос.
#[tokio::test]
async fn remove_labeled_only_own() {
    let f = FakeNdms::start(KN1810).await;
    for (id, d) in [("Wireguard1", "x [awgm:aa/s1]"), ("Wireguard2", "[awgm:aab/s1]"), ("Wireguard3", "[awgm:t-abcdef]"), ("Wireguard4", "[awgm:aa/s1] x")] {
        f.set_iface(id, json!({"description": d}));
    }
    let c = chan_on(f).await;
    let before = c.f.gets("/rci/show/interface");
    assert_eq!(c.r.ndms.remove_labeled(Some(&aa())).await, Ok(vec!["Wireguard1".to_owned()]));
    assert_eq!(cmds(&c.f), vec![forms::remove("Wireguard1")]);
    assert_eq!(c.f.gets("/rci/show/interface"), before + 1);
    assert_eq!(c.r.ndms.remove_labeled(Some(&"zz".parse().unwrap())).await, Ok(vec![]));
    assert_eq!(cmds(&c.f).len(), 1);
}

// Отказ по одному интерфейсу остальные не держит, но виден; отсутствующий — не отказ и не
// «снят». Мутации: выход на первом отказе → `Wireguard3` не снесён; отказ проглочен → `Ok`;
// `AlreadyAbsent` в ответе → два id — красный.
#[tokio::test]
async fn remove_labeled_rejection_does_not_stop_others() {
    let f = FakeNdms::start(KN1810).await;
    for id in ["Wireguard1", "Wireguard2", "Wireguard3"] {
        f.set_iface(id, json!({"description": "[awgm:aa/s1]"}));
    }
    f.rule(&forms::remove("Wireguard1").to_string(), Reply::Status("boom"));
    f.rule(&forms::remove("Wireguard2").to_string(), Reply::Status("unable to find interface"));
    let c = chan_on(f).await;
    let all = ["Wireguard1", "Wireguard2", "Wireguard3"].map(forms::remove);
    assert_eq!(c.r.ndms.remove_labeled(Some(&aa())).await, Err(vec![Unremoved { id: Some("Wireguard1".into()), why: GuestError::Rejected(vec![(0, "boom".into())]) }]));
    assert_eq!(cmds(&c.f), all);

    let f = FakeNdms::start(KN1810).await;
    for id in ["Wireguard2", "Wireguard3"] {
        f.set_iface(id, json!({"description": "[awgm:aa/s1]"}));
    }
    f.rule(&forms::remove("Wireguard2").to_string(), Reply::Status("unable to find interface"));
    let c = chan_on(f).await;
    assert_eq!(c.r.ndms.remove_labeled(Some(&aa())).await, Ok(vec!["Wireguard3".to_owned()]));
}

// Без имени — каждый с меткой модуля; туннель ядра и чужие целы, отказы — все и с именами.
// Мутации: снимать всё с `[awgm:` → снесён туннель; возврат первого отказа → один — красный.
#[tokio::test]
async fn remove_labeled_any_module_keeps_tunnels_and_foreign() {
    let f = FakeNdms::start(KN1810).await;
    for (id, d) in [("Wireguard1", "x [awgm:aa/s1]"), ("Wireguard2", "[awgm:gone/s1]"), ("Wireguard3", "[awgm:t-abcdef]"), ("Wireguard4", "дом"), ("Wireguard5", "[awgm:bb/s]")] {
        f.set_iface(id, json!({"description": d}));
    }
    for id in ["Wireguard1", "Wireguard2"] {
        f.rule(&forms::remove(id).to_string(), Reply::Status("boom"));
    }
    let c = chan_on(f).await;
    let left = c.r.ndms.remove_labeled(None).await.unwrap_err();
    assert_eq!(left.iter().map(|u| u.id.as_deref()).collect::<Vec<_>>(), [Some("Wireguard1"), Some("Wireguard2")]);
    assert_eq!(cmds(&c.f), ["Wireguard1", "Wireguard2", "Wireguard5"].map(forms::remove));
}

// Создание, начатое модулем до остановки, доводится и без него, а метка ложится последней:
// список читается после неё. Мутация: без `creation_flight` → список взят до метки, снесён
// только `Wireguard1`, красный.
#[tokio::test]
async fn remove_labeled_waits_creation_in_flight() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard1", json!({"description": "[awgm:aa/s1]"}));
    f.set_iface("Wireguard2", json!({"description": ""}));
    let c = chan_on(f).await;
    let flight = c.r.ndms.creation_flight().await;
    let module = aa();
    let mut rm = std::pin::pin!(c.r.ndms.remove_labeled(Some(&module)));
    tokio::select! {
        biased;
        r = &mut rm => panic!("{r:?}"),
        () = std::future::ready(()) => {}
    }
    // Очередь владельца списка одна: запрос `rm`, будь он отправлен, исполнен раньше этого.
    c.r.ndms.ifaces().confirm_all().await.unwrap();
    c.f.set_iface("Wireguard2", json!({"description": "[awgm:aa/s2]"}));
    drop(flight);
    assert_eq!(rm.await, Ok(vec!["Wireguard1".to_owned(), "Wireguard2".to_owned()]));
    assert_eq!(cmds(&c.f), ["Wireguard1", "Wireguard2"].map(forms::remove));
}

// В4. Мутация: чёрный список вместо белого → `show/a b` уходит, красный.
#[tokio::test]
async fn guest_read_rules() {
    let c = chan_foreign().await;
    const PEER: &str = r#"{"peer":[{"key":"x"}]}"#;
    c.f.get_rule("/rci/show/rc/interface/Wireguard2/wireguard/peer", Reply::Raw(PEER));
    c.f.get_rule("/rci/show/version", Reply::Raw(r#"{"release":"5.02"}"#));
    let read = async |p: &str| c.r.ndms.read_guest(&granted(), &hello(), p).await;
    for p in ["show/interface", "show/interface/", "Show/Interface/Wireguard2", "show/../x", "show/a b", "show/x?y=1", ""] {
        assert!(matches!(read(p).await, Err(GuestError::Invalid(_))), "{p:?}");
    }
    assert!(c.f.requests().is_empty(), "{:?}", c.f.requests());
    assert_eq!(read("show/rc/interface/Wireguard2/wireguard/peer").await.unwrap(), serde_json::from_str::<Value>(PEER).unwrap());
    assert_eq!(read("show/version").await.unwrap(), json!({"release":"5.02"}));
    let paths: Vec<String> = c.f.requests().into_iter().map(|r| format!("{} {}", r.method, r.path)).collect();
    let paths: Vec<&String> = paths.iter().filter(|p| !p.starts_with("GET /rci/show/interface")).collect();
    assert_eq!(paths, ["GET /rci/show/rc/interface/wireguard2/wireguard/peer", "GET /rci/show/version"]);
}

/// Канал: `Wireguard2` модуля `hello`, `Wireguard3` другого модуля, `Wireguard4` туннеля
/// ядра, `Wireguard5` без метки.
pub(super) async fn chan_foreign() -> Chan {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard2", json!({"description":"srv [awgm:hello/srv-1]"}));
    f.set_iface("Wireguard3", json!({"description":"x [awgm:other/x]"}));
    f.set_iface("Wireguard4", json!({"description":"t [awgm:t-abc123]"}));
    f.set_iface("Wireguard5", json!({"description":"plain"}));
    chan_on(f).await
}

// Метка записана после списка (так пишет её `create_guest`): карта её не знает, отказ
// проверяется свежим списком. Мутация: отказ по карте без списка → красный.
#[tokio::test]
async fn guest_own_only_refusal_by_fresh_list() {
    let c = chan_foreign().await;
    assert_eq!(gw(&c, &[json!({"interface":{"Wireguard5":{"up":true}}})], &[]).await, Err(GuestError::NotOwned));
    c.f.set_iface("Wireguard5", json!({"description":"plain [awgm:hello/p]"}));
    gw(&c, &[json!({"interface":{"Wireguard5":{"up":true}}})], &[]).await.unwrap();
    assert_eq!(c.r.ndms.read_guest(&granted(), &hello(), "show/rc/interface/Wireguard5").await.map(|_| ()), Ok(()));
}

// Решение владельца 21.12: конфигурация — только своих интерфейсов. Мутация: без
// проверки владельца у чтения → чужая конфигурация прочитана, красный.
#[tokio::test]
async fn guest_read_rc_own_only() {
    let c = chan_foreign().await;
    c.f.get_rule("/rci/show/r", Reply::Raw("{}"));
    let read = async |p: &str| c.r.ndms.read_guest(&granted(), &hello(), p).await.map(|_| ());
    for p in ["show/rc/interface/Wireguard3", "show/running-config/interface/Wireguard4/x", "show/rc/int/Wireguard5", "interface/Wireguard3", "In/Wireguard4/ip", "interface/Wireguard2/interface/Wireguard3"] {
        assert_eq!(read(p).await, Err(GuestError::NotOwned), "{p}");
    }
    assert!(matches!(read("show/rc/interface/Wireguard9").await, Err(GuestError::Invalid(_))));
    for p in ["show/rc", "show/running-config", "show/rc/ip/route", "show/run", "interface", "int"] {
        assert!(matches!(read(p).await, Err(GuestError::Invalid(_))), "{p}");
    }
    let rc = || c.f.requests().into_iter().filter(|r| !r.path.starts_with("/rci/show/interface")).count();
    assert_eq!(rc(), 0);
    c.f.get_rule("/rci/interface/", Reply::Raw("{}"));
    assert_eq!(read("show/rc/interface/Wireguard2").await, Ok(()));
    assert_eq!(read("show/running-config/interface/Wireguard2/wireguard").await, Ok(()));
    assert_eq!(read("interface/Wireguard2").await, Ok(()));
    assert_eq!(rc(), 3);
}

// Мутация: `Http` → `Timeout` → красный.
#[tokio::test]
async fn guest_error_mapping() {
    let c = chan_wg2().await;
    c.f.rule("deny", Reply::Http { status: 403, detail: "0x2312" });
    c.f.rule("junk", Reply::Body("не json"));
    c.f.rule("flat", Reply::Body("{}"));
    match gw(&c, &[json!({"ip":{"deny":{}}})], &[]).await {
        Err(GuestError::Rejected(f)) => assert!(f.len() == 1 && f[0].0 == 0 && f[0].1.contains("403") && f[0].1.contains("0x2312"), "{f:?}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(gw(&c, &[json!({"ip":{"junk":{}}})], &[]).await, Err(GuestError::Internal(_))));
    assert!(matches!(gw(&c, &[json!({"ip":{"a":{}}}), json!({"ip":{"flat":{}}})], &[]).await, Err(GuestError::Internal(_))));
    let n = c.r.ndms.clone();
    let mut sd = Box::pin(c.r.shutdown());
    // Один опрос: приём закрыт (дальше остановка ждала бы сохранение — не нужно).
    tokio::select! {
        biased;
        _ = &mut sd => {}
        () = std::future::ready(()) => {}
    }
    assert_eq!(gw2(&n, &[json!({"ip":{"a":{}}})]).await, Err(GuestError::Unavailable("ядро останавливается".into())));
    // Нет соединения: порт занят сокетом без `listen` до конца теста — подключение
    // отвергается, а параллельный тест не займёт номер своим фейком (с отпущенным портом
    // так и было: ответ приходил от чужого `FakeNdms`).
    let hold = tokio::net::TcpSocket::new_v4().unwrap();
    hold.set_reuseaddr(false).unwrap();
    hold.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let dead = hold.local_addr().unwrap();
    let d = Dirs::new();
    let r = within(start(d.cfg(dead), empty())).await.unwrap().0;
    let got = r.ndms.read_guest(&granted(), &hello(), "show/version").await;
    assert!(matches!(got, Err(GuestError::Unavailable(_))), "{dead}: {got:?}");
    drop(hold);
}

async fn gw2(n: &Ndms, cmds: &[Value]) -> Result<Vec<Value>, GuestError> {
    n.write_guest(&granted(), &hello(), cmds, &[]).await
}
