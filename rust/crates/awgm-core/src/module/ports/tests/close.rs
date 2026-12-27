//! Тесты закрытия, забывания и уборки брошенных строк.

use super::*;

// Мутации: отказ роутера забывает заявку; снимается и чужая → красный.
#[tokio::test]
async fn ports_forget_only_own_and_not_on_refusal() {
    let x = px().await;
    for n in [2053, 2054] {
        assert_eq!(x.put("other", n).await, Ok(APPLIED));
    }
    x.opened(2055).await;
    x.f.rule("access-list", Reply::Status("boom"));
    assert_eq!(x.p.forget(&m("other")).await, Err(Refusal::Ndms(boom())));
    x.f.clear_rules();
    x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
    assert!(matches!(x.p.forget(&m("other")).await, Err(Refusal::Ndms(_))));
    assert_eq!((x.w.store.get().ports.len(), x.lines().len()), (3, 3));
    x.f.clear_rules();
    x.p.forget(&m("other")).await.unwrap();
    // Работающему — ничего.
    x.p.forget(&m("hello")).await.unwrap();
    assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 2055)]);
    assert_eq!(x.saved(), json!({"tcp/2055": {"module": "hello", "on": [PPP]}}));
}

pub(super) fn boom() -> GuestError {
    GuestError::Rejected(vec![(0, "boom".into())])
}

/// Заявка мимо `PUT`: модуля нет или он её уже не ведёт.
pub(super) async fn seed(x: &P, module: &str, n: u16) {
    let c = PortClaim { module: m(module), on: on(&[PPP]), closed: BTreeSet::new(), off: false };
    x.w.store.update(move |d| { d.ports.insert(tcp(n), c); Ok::<(), ()>(()) }).await.unwrap();
}

/// Ни одно снятие не ушло с `index` и ни один список не снят целиком.
pub(super) fn only_lines(x: &P) {
    for p in x.posts() {
        let p = p.to_string();
        assert!(!p.contains("index") && !p.contains("no access-list") && !p.contains("no ip"), "{p}");
    }
}

// Закрыл человек в панели: сам порт не откроется нигде, вернёт `PUT`. Мутации: заявка стёрта → `list` пуст;
// отметка на один WAN → строка на LTE; отметка не в файле → открыт после перезапуска; `PUT` её не снимает;
// нет события; при своей строке человека — `applied`; WAN в заявке остаётся → после `PUT` без WAN `removed` —
// красный.
#[tokio::test]
async fn ports_closed_in_panel_stays_closed() {
    let mut x = px().await;
    let users = vec![ssh(), with(open("USER", "x", 2053), json!({"description": "моё"}))];
    x.opened(2053).await;
    x.f.acl(|l, _| l.extend(users.clone()));
    x.events();
    x.p.close(tcp(2053)).await.unwrap();
    assert_eq!((x.lines(), x.events()), (users.clone(), vec![PortState::Removed]));
    assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "off": true}}));
    x.f.clear();
    x.f.acl(|_, b| b.push((PPP.into(), "USER".into())));
    for wan in [&[PPP][..], &[], &[LTE], &[PPP]] {
        x.go(wan.first().copied(), wan);
        x.p.converge(None).await;
        assert_eq!(x.state().await, removed(CLOSED));
        x.restart();
    }
    assert_eq!((x.posts(), x.lines()), (vec![], users.clone()));
    x.go(None, &[]);
    assert_eq!(x.put("hello", 2053).await.unwrap().0, PortState::NotApplied);
    x.f.acl(|_, b| b.retain(|(_, acl)| acl != "USER"));
    x.go(Some(PPP), &[PPP]);
    x.p.converge(None).await;
    assert_eq!(x.state().await, APPLIED);
    assert_eq!(x.lines(), [users, vec![open("_WEBADMIN_PPPoE0", "hello", 2053)]].concat());
    assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP]}}));
    only_lines(&x);
}

// Мутации: отказ роутера всё равно ставит отметку; правленая человеком строка снимается; без заявки — чтение
// роутера → красный.
#[tokio::test]
async fn ports_close_refusal_and_edited_line() {
    let x = px().await;
    x.p.close(tcp(2053)).await.unwrap();
    assert_eq!(x.f.requests().len(), 0);
    x.opened(2053).await;
    x.f.rule("access-list", Reply::Status("boom"));
    assert_eq!(x.p.close(tcp(2053)).await, Err(Refusal::Ndms(boom())));
    assert_eq!((x.state().await, x.saved()), (APPLIED, json!({"tcp/2053": {"module": "hello", "on": [PPP]}})));
    x.f.clear_rules();
    let theirs = with(open("_WEBADMIN_PPPoE0", "hello", 2053), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}));
    x.f.acl(|l, _| *l = vec![theirs.clone()]);
    warns();
    x.p.close(tcp(2053)).await.unwrap();
    assert_eq!((x.lines(), x.state().await), (vec![theirs], removed(CLOSED)));
    assert_eq!(warns().len(), 1);
}

// I1: роутер вернул прежние настройки, а заявок нет ни одной. Мутации: `start` без чтения; отказ чтения —
// снимать; снимается правленая; чтение без заявок и на смене WAN → красный.
#[tokio::test]
async fn ports_stray_line_removed_at_start() {
    let mut x = px().await;
    let edited = with(open("USER", "hello", 2054), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}));
    let others = [ssh(), with(open("USER", "x", 81), json!({"description": "[awgm:hello/acl-1]"})), edited];
    x.f.acl(|l, _| *l = [&others[..], &[open("_WEBADMIN_PPPoE0", "hello", 2053)]].concat());
    x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
    for (left, posts) in [(4, 0), (3, 1), (3, 0)] {
        x.f.clear();
        warns();
        let task = x.p.start(true);
        x.until(reads(1)).await;
        x.idle().await;
        assert_eq!((x.lines().len(), x.posts().len()), (left, posts));
        assert!(!warns().is_empty());
        let was = x.traffic();
        x.p.converge(None).await;
        assert_eq!(x.traffic(), was, "без заявок роутер не читается");
        only_lines(&x);
        task.abort();
        x.restart();
        x.f.clear_rules();
    }
    assert_eq!(x.lines(), others);
    // Снимать нечего.
    x.f.acl(|l, _| l.truncate(2));
    x.f.clear();
    warns();
    let task = x.p.start(true);
    x.until(reads(1)).await;
    x.idle().await;
    assert_eq!((x.posts(), warns(), x.lines().len()), (vec![], strs(&[]), 2));
    task.abort();
}

// Чтение или снятие на старте сорвалось, заявок нет: повторяет смена WAN, и только она. Мутации: без
// повтора; повтор и после удачи; обрыв посреди снятия — удача → красный.
#[tokio::test]
async fn ports_stray_sweep_retried_on_wan_change() {
    let x = px().await;
    x.f.acl(|l, _| l.push(open("_WEBADMIN_PPPoE0", "hello", 2053)));
    x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
    let task = x.p.start(true);
    x.until(reads(1)).await;
    x.idle().await;
    x.f.clear_rules();
    x.f.rule("access-list", Reply::Transport);
    x.f.clear();
    x.go(None, &[]);
    x.until(|r| r.iter().any(|q| q.method == "POST")).await;
    x.idle().await;
    assert_eq!(x.lines().len(), 1);
    x.f.clear_rules();
    x.f.clear();
    x.go(Some(PPP), &[PPP]);
    x.until(|r| r.iter().any(|q| q.method == "POST")).await;
    x.idle().await;
    assert_eq!(x.lines(), Vec::<Value>::new());
    x.f.clear();
    x.go(None, &[]);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    x.idle().await;
    assert_eq!(x.traffic(), (0, 0));
    task.abort();
}

// I1: закрыт в панели, а строка вернулась. Правленая — человека. Мутации: `off` не в счёт; отказ чтения —
// снимать; просмотр снимает → красный.
#[tokio::test]
async fn ports_closed_line_back_is_removed() {
    let x = px().await;
    x.opened(2053).await;
    x.opened(2055).await;
    x.p.close(tcp(2053)).await.unwrap();
    let ours = open("_WEBADMIN_PPPoE0", "hello", 2053);
    x.f.acl(|l, _| l.insert(0, ours.clone()));
    x.f.clear();
    x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
    x.p.converge(None).await;
    x.f.clear_rules();
    x.p.list(None).await;
    assert_eq!((x.posts(), x.lines().len()), (vec![], 2));
    for _ in 0..2 {
        x.p.converge(None).await;
        assert_eq!((x.posts().len(), x.lines()), (1, vec![open("_WEBADMIN_PPPoE0", "hello", 2055)]));
    }
    assert_eq!(x.saved()["tcp/2053"], json!({"module": "hello", "off": true}));
    x.f.acl(|l, _| l.push(with(ours, json!({"action": "deny"}))));
    x.f.clear();
    warns();
    x.p.converge(None).await;
    assert_eq!((x.posts(), x.lines().len(), warns()), (vec![], 2, strs(&[])));
    only_lines(&x);
}

// Чужая оставшаяся строка — не причина считать порт открытым: снята потом, она дала бы `removed`. Мутации:
// сверка по порту без модуля; снятое не убрано из прочитанного; без ответа — дальше по строкам → красный.
#[tokio::test]
async fn ports_stray_line_of_other_module_replaced() {
    let x = px().await;
    x.f.acl(|l, b| {
        l.extend([open("USER", "other", 2053), open("USER", "other", 2054)]);
        b.push((PPP.into(), "USER".into()));
    });
    x.opened(2053).await;
    assert_eq!(x.lines(), [open("USER", "hello", 2053)]);
    x.p.converge(None).await;
    assert_eq!(x.state().await, APPLIED);
    x.f.acl(|l, _| l.extend([open("USER", "other", 2055), open("USER", "other", 2056)]));
    x.f.clear();
    x.f.rule("access-list", Reply::Transport);
    x.p.converge(None).await;
    assert_eq!((x.posts().len(), x.lines().len()), (1, 3));
}
