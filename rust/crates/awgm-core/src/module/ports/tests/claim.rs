//! Тесты заявок на порт и состояния по выходам.

use super::*;

// Мутации: ключ без сверки с записью; `default` у полей заявки снят; без `deny_unknown_fields`
// → красный.
#[test]
fn ports_core_json_form() {
    let c: CoreData = serde_json::from_value(json!({"schema": 1, "ports": {"tcp/2053": {"module": "hello"}, "udp/443": {"module": "x-foo", "on": [PPP], "closed": [LTE]}}})).unwrap();
    let k = |proto, n| PortKey { proto, port: port(n) };
    assert_eq!(c.ports[&k(Proto::Tcp, 2053)], PortClaim { module: m("hello"), on: on(&[]), closed: BTreeSet::new(), off: false });
    assert_eq!(c.ports[&k(Proto::Udp, 443)], PortClaim { module: m("x-foo"), on: on(&[PPP]), closed: [LTE.to_owned()].into(), off: false });
    assert_eq!(serde_json::to_value(&c).unwrap()["ports"], json!({"tcp/2053": {"module": "hello"}, "udp/443": {"module": "x-foo", "on": [PPP], "closed": [LTE]}}));
    assert_eq!(serde_json::to_value(CoreData::default()).unwrap().get("ports"), None);
    for bad in ["tcp/0", "tcp/65536", "tcp/02053", "tcp/+1", "icmp/1", "TCP/1", "tcp", "2053"] {
        assert!(serde_json::from_value::<CoreData>(json!({"schema": 1, "ports": {bad: {"module": "hello"}}})).is_err(), "{bad}");
    }
    assert!(serde_json::from_value::<CoreData>(json!({"schema": 1, "ports": {"tcp/1": {"module": "hello", "x": 1}}})).is_err());
}

// Review Focus 1. Мутации: строка — в `_WEBADMIN_`; снятие списка по `index`; описание без метки
// → красный.
#[tokio::test]
async fn ports_put_and_delete_leave_users_list() {
    let x = px().await;
    let users = vec![json!({"acl": "USER", "auto-delete": true}), ssh(), with(open("USER", "x", 80), json!({"action": "deny", "description": ""}))];
    x.f.acl(|l, b| {
        *l = users.clone();
        b.push((PPP.into(), "USER".into()));
    });
    x.opened(2053).await;
    assert_eq!(x.lines(), [users.clone(), vec![open("USER", "hello", 2053)]].concat());
    assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP]}}));
    x.delete("hello", 2053).await.unwrap();
    assert_eq!(x.lines(), users);
    assert_eq!(x.f.acl(|_, b| b.clone()), [(PPP.to_owned(), "USER".to_owned())]);
    assert_eq!(x.saved(), Value::Null);
    assert_eq!(x.p.list(None).await, []);
    assert_eq!(warns(), strs(&[]));
}

// Udp — своя строка; первый порт заводит и привязывает `_WEBADMIN_`. Мутация: протокол строки — всегда
// tcp → красный.
#[tokio::test]
async fn ports_udp_and_tcp_are_two_claims() {
    let x = px().await;
    x.opened(443).await;
    assert_eq!(x.p.claim(&granted(), &m("other"), PortKey { proto: Proto::Udp, port: port(443) }).await.unwrap().state, PortState::Applied);
    let udp = with(open("_WEBADMIN_PPPoE0", "other", 443), json!({"protocol": "udp", "description": "other: порт 443 [awgm:other/port-udp-443]"}));
    assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 443), udp]);
    assert_eq!(x.f.acl(|_, b| b.clone()), [(PPP.to_owned(), "_WEBADMIN_PPPoE0".to_owned())]);
    let own = x.p.list(Some(&m("other"))).await;
    assert_eq!(own.iter().map(|(n, v)| (n.as_str(), v.proto, v.state)).collect::<Vec<_>>(), [("other", Proto::Udp, PortState::Applied)]);
    // Своих нет — ни чтения роутера, ни очереди за другими. Мутация: проверка заявок снята → срок, красный.
    let busy = x.p.0.st.lock().await;
    let nobody = tokio::time::timeout(std::time::Duration::from_secs(5), x.p.list(Some(&m("third")))).await;
    assert_eq!(nobody, Ok(vec![]));
    drop(busy);
    assert_eq!(x.p.list(None).await.len(), 2);
}

// Review Focus 2. Мутации: без сверки слушателя; сверка после записи заявки; pid модуля не передан
// → красный.
#[tokio::test]
async fn ports_foreign_listener_refused() {
    let x = px().await;
    process(&x.w.proc, 50, 50, &[200]);
    process(&x.w.proc, 42, GROUP, &[100]);
    socket(&x.w.proc, "tcp", 2222, "0A", 200);
    socket(&x.w.proc, "tcp", 2053, "0A", 100);
    assert_eq!(x.put("hello", 2222).await, Err(Refusal::Listening));
    assert_eq!((x.posts(), x.lines()), (vec![], vec![]));
    assert!(x.w.store.get().ports.is_empty());
    x.opened(2053).await;
    // Кто слушает — не узнать: порт не открывается.
    std::fs::remove_file(x.w.proc.join("net/tcp")).unwrap();
    assert!(matches!(x.put("hello", 2054).await, Err(Refusal::Internal(_))));
    x.go(Some(PPP), &[PPP, LTE]);
    x.p.converge(None).await;
    let (state, why) = x.state().await;
    assert_eq!((x.lines().len(), state), (1, PortState::NotApplied));
    assert!(why.as_ref().is_some_and(|w| w.code == "listener_unknown" && w.message.contains("кто слушает порт tcp/2053")), "{why:?}");
}

// Мутации: без сверки держателя; чужой `DELETE` снимает → красный.
#[tokio::test]
async fn ports_held_by_other_module() {
    let x = px().await;
    x.opened(2053).await;
    x.f.clear();
    assert_eq!(x.put("other", 2053).await, Err(Refusal::Held(m("hello"))));
    x.delete("other", 2053).await.unwrap();
    x.delete("hello", 2054).await.unwrap();
    assert_eq!((x.posts(), x.lines().len()), (vec![], 1));
    assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP]}}));
}

// Мутации: `PUT` забывает, где порт открыт, до чтения и пишет это; строка ставится без чтения; событие без
// сверки → красный.
#[tokio::test]
async fn ports_repeated_put_is_silent() {
    let mut x = px().await;
    x.opened(2053).await;
    assert_eq!(x.events(), [PortState::Applied]);
    x.f.clear();
    let was = x.file();
    x.opened(2053).await;
    x.p.converge(None).await;
    assert_eq!(x.state().await, APPLIED);
    assert_eq!((x.posts(), x.file(), x.events()), (vec![], was, vec![]));
}

// Ждать кабель — не беда. Мутация: `no_wan` узнаётся не тем кодом → красный.
#[tokio::test]
async fn ports_waiting_for_wan_is_not_warned() {
    let x = px().await;
    x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
    assert_eq!(x.put("hello", 2053).await.unwrap().1.unwrap().code, "router");
    assert_eq!(warns().len(), 1);
    x.f.clear_rules();
    x.go(None, &[]);
    x.p.converge(None).await;
    assert_eq!((x.state().await, warns()), ((PortState::NotApplied, Some(NO_WAN.into())), strs(&[])));
}

// B2, B4. Старт до первого WAN, затем кабель, модем, обрывы и переключения. Мутации: строка только на текущем
// WAN; повод — не смена WAN; потеря связи снимает или пишет; `on` забывает пропавший WAN → красный.
#[tokio::test]
async fn ports_stand_on_every_wan() {
    let mut x = px().await;
    x.go(None, &[]);
    assert_eq!(x.put("hello", 2053).await, Ok((PortState::NotApplied, Some(NO_WAN.into()))));
    x.f.clear();
    let task = x.p.start(true);
    x.until(reads(1)).await;
    x.idle().await;
    assert_eq!((x.traffic(), x.events()), ((0, 1), vec![]));
    x.go(Some(PPP), &[PPP]);
    let bind = |i: &str| json!({"parse": format!("interface {i} ip access-group _WEBADMIN_{i} in")});
    x.until(|r| r.iter().any(|q| q.body == bind(PPP))).await;
    assert_eq!(x.state().await, APPLIED);
    x.go(Some(PPP), &[PPP, LTE]);
    x.until(|r| r.iter().any(|q| q.body == bind(LTE))).await;
    assert_eq!(x.state().await, APPLIED);
    let both = [open("_WEBADMIN_PPPoE0", "hello", 2053), open("_WEBADMIN_UsbLte0", "hello", 2053)];
    assert_eq!((x.lines(), x.events()), (both.to_vec(), vec![PortState::Applied]));
    assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP, LTE]}}));

    // Известные WAN: ни команды, ни записи файла, ни события.
    x.f.clear();
    let was = x.file();
    for (i, (now, all)) in [(Some(LTE), &[PPP, LTE][..]), (Some(PPP), &[PPP, LTE]), (Some(LTE), &[LTE]), (None, &[]), (Some(PPP), &[PPP]), (None, &[PPP, LTE])].into_iter().enumerate() {
        x.go(now, all);
        if all.is_empty() {
            assert_eq!(x.state().await, APPLIED);
        }
        let reads = if i < 3 { i + 1 } else { i };
        x.until(|r| r.iter().filter(|q| q.path == "/rci/show/rc/access-list").count() >= reads).await;
        drop(x.p.0.st.lock().await);
    }
    assert_eq!(x.state().await, APPLIED);
    assert_eq!((x.posts(), x.file(), x.events(), x.lines()), (vec![], was, vec![], both.to_vec()));
    assert_eq!(warns(), strs(&[]));
    task.abort();
}

// На запасном WAN не вышло — на текущем порт открыт, причина видна; стал текущим — не открыт. Мутации:
// `not_applied` от беды на запасном; причина потеряна → красный.
#[tokio::test]
async fn ports_state_is_of_current_wan() {
    let mut x = px().await;
    x.opened(2053).await;
    x.go(Some(PPP), &[PPP, LTE]);
    x.f.rule("access-list", Reply::Status("boom"));
    x.p.converge(None).await;
    let (state, why) = x.state().await;
    assert_eq!(state, PortState::Applied);
    assert!(why.as_ref().is_some_and(|w| w.code == "router" && w.message.starts_with("UsbLte0: ") && w.message.contains("boom")), "{why:?}");
    assert_eq!(x.events(), [PortState::Applied, PortState::Applied]);
    // Отказ в журнале один раз, порт в нём назван. Мутация: текст отказа и у службы → красный.
    let w = warns();
    assert_eq!((w.len(), w.iter().filter(|w| w.contains("boom")).count(), w.iter().filter(|w| w.contains("tcp/2053")).count()), (2, 1, 1), "{w:?}");
    x.go(Some(LTE), &[PPP, LTE]);
    x.p.converge(None).await;
    assert_eq!(x.state().await.0, PortState::NotApplied);
    x.f.clear_rules();
    x.p.converge(None).await;
    assert_eq!((x.state().await, x.lines().len()), (APPLIED, 2));
}
