//! Тесты чужих правок, потерянных ответов и ошибок чтения.

use super::*;

// B5 у стоящей заявки: порт занял чужой процесс. Мутации: `PUT` — 409 и строка стоит; сверка без проверки —
// строка на новом WAN; строка не снята; `on` не забыт → потом `removed`; запуск модуля — не повод → красный.
#[tokio::test]
async fn ports_foreign_listener_closes_port() {
    let mut x = px().await;
    x.opened(2053).await;
    process(&x.w.proc, 50, 50, &[200]);
    socket(&x.w.proc, "tcp", 2053, "0A", 200);
    x.go(Some(PPP), &[PPP, LTE]);
    x.p.converge(None).await;
    let busy = (PortState::NotApplied, Some(LISTENING.into()));
    assert_eq!((x.lines(), x.state().await), (vec![], busy.clone()));
    assert_eq!(x.events(), [PortState::Applied, PortState::NotApplied]);
    x.f.clear();
    assert_eq!(x.put("hello", 2053).await, Ok(busy.clone()));
    x.p.converge(None).await;
    assert_eq!((x.posts(), x.saved()), (vec![], json!({"tcp/2053": {"module": "hello"}})));
    // Порт свободен, модуль запущен.
    empty(&x.w.proc);
    let task = x.p.start(true);
    x.until(|r| r.iter().filter(|q| q.method == "POST" && q.body.get("access-list").is_some()).count() == 2).await;
    assert_eq!((x.state().await, x.lines().len()), (APPLIED, 2));
    socket(&x.w.proc, "tcp", 2053, "0A", 200);
    x.f.clear();
    for (name, state) in [("other", ModuleState::Running), ("hello", ModuleState::Stopped), ("hello", ModuleState::Running)] {
        x.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: m(name), state }));
    }
    x.until(|r| r.iter().filter(|q| q.body.to_string().contains("\"no\":true")).count() == 2).await;
    assert_eq!(x.p.list(None).await[0].1.reason, Some(LISTENING.into()));
    assert_eq!(x.lines(), Vec::<Value>::new());
    task.abort();
}

// Роутер не дал снять: строка числится и снимется следующим поводом. Мутация: `on` забыт и при отказе → красный.
#[tokio::test]
async fn ports_foreign_listener_refused_by_router() {
    let x = px().await;
    x.opened(2053).await;
    process(&x.w.proc, 50, 50, &[200]);
    socket(&x.w.proc, "tcp", 2053, "0A", 200);
    x.f.rule("access-list", Reply::Status("boom"));
    x.p.converge(None).await;
    assert_eq!((x.lines().len(), x.saved()), (1, json!({"tcp/2053": {"module": "hello", "on": [PPP]}})));
    assert!(warns().iter().any(|w| w.contains("tcp/2053") && w.contains("не снято")));
    x.f.clear_rules();
    x.p.converge(None).await;
    assert_eq!(x.lines(), Vec::<Value>::new());
}

// Review Focus 4: обрыв посреди `PUT` — до роутера команда дошла или нет. Мутации: заявка пишется после
// строки; без строки — `removed`; без сверки со стоящей → красный.
#[tokio::test]
async fn ports_lost_reply_finished_later() {
    for landed in [false, true] {
        let mut x = px().await;
        x.f.rule("access-list", Reply::Transport);
        let (state, why) = x.put("hello", 2053).await.unwrap();
        assert_eq!(state, PortState::NotApplied);
        assert!(why.is_some_and(|w| w.code == "router" && w.message.contains("оборвалось")));
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello"}}));
        // Просмотр ничего не ставит.
        x.f.clear();
        assert_eq!(x.state().await.0, PortState::NotApplied);
        assert_eq!(x.posts(), Vec::<Value>::new());
        x.f.clear_rules();
        if landed {
            x.f.acl(|l, _| l.push(open("_WEBADMIN_PPPoE0", "hello", 2053)));
        }
        x.restart();
        x.p.converge(None).await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 2053)]);
        assert_eq!(x.f.acl(|_, b| b.len()), 1);
        assert_eq!(x.events(), [PortState::NotApplied, PortState::Applied]);
    }
}

// Мутации: ошибка чтения — `removed` или `not_applied` там, где строка стояла; просмотр при ошибке меняет
// состояние; без WAN из заявки — тоже прежнее → красный.
#[tokio::test]
async fn ports_read_error_is_not_removal() {
    let mut x = px().await;
    x.opened(2053).await;
    for path in ["/rci/show/rc/access-list", "/rci/show/rc/interface/"] {
        x.events();
        x.f.get_rule(path, Reply::Http { status: 500, detail: "0x1" });
        for wan in [&[PPP][..], &[], &[PPP]] {
            x.go(wan.first().copied(), wan);
            x.p.converge(None).await;
            assert_eq!(x.state().await, APPLIED);
        }
        assert_eq!((x.events(), warns()), (vec![], strs(&[])), "{path}");
        // Новый WAN: стоит ли там, не узнать.
        x.go(Some(PPP), &[PPP, LTE]);
        assert_eq!(x.state().await, APPLIED, "просмотр");
        x.p.converge(None).await;
        x.p.converge(None).await;
        let (state, why) = x.state().await;
        assert_eq!(state, PortState::NotApplied);
        assert!(why.is_some_and(|w| w.code == "router" && w.message.contains("500")), "{path}");
        assert_eq!((x.events(), warns().len()), (vec![PortState::NotApplied], 1));
        // После старта ядра прежнего состояния нет, а интернет есть.
        x.restart();
        assert_eq!(x.state().await, (PortState::NotApplied, Some(UNCHECKED.into())));
        assert_eq!(x.events(), []);
        x.f.clear_rules();
        x.go(Some(PPP), &[PPP]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, APPLIED);
    }
    assert_eq!(x.lines().len(), 1);
}

// B7. Мутации: вернуть самим; отметка не хранится (после перезапуска вернулась или `W` снова); новый
// WAN без строки; `PUT` не возвращает → красный.
#[tokio::test]
async fn ports_removed_by_human_stays_removed() {
    let mut x = px().await;
    x.opened(2053).await;
    x.events();
    x.f.acl(|l, _| l.clear());
    x.f.clear();
    // Замечает и просмотр.
    assert_eq!(x.state().await, removed(GONE));
    x.p.converge(None).await;
    assert_eq!(x.state().await, removed(GONE));
    assert_eq!((x.posts(), x.events()), (vec![], vec![PortState::Removed]));
    assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "closed": [PPP]}}));
    let w = warns();
    assert!(w.len() == 1 && w[0].contains("tcp/2053") && w[0].contains(PPP), "{w:?}");
    x.restart();
    x.go(None, &[]);
    assert_eq!(x.state().await, removed(GONE));
    x.go(Some(PPP), &[PPP]);
    x.p.converge(None).await;
    assert_eq!(x.state().await, removed(GONE));
    assert_eq!((x.posts(), warns()), (vec![], strs(&[])));
    // На новом WAN её никто не удалял; на прежнем — по-прежнему нет.
    x.go(Some(LTE), &[PPP, LTE]);
    x.p.converge(None).await;
    assert_eq!(x.state().await, (PortState::Applied, Some(at("PPPoE0", GONE))));
    assert_eq!(x.lines(), [open("_WEBADMIN_UsbLte0", "hello", 2053)]);
    x.go(Some(PPP), &[PPP, LTE]);
    x.p.converge(None).await;
    assert_eq!(x.state().await, removed(GONE));
    assert_eq!(x.lines().len(), 1);
    x.opened(2053).await;
    assert_eq!(x.lines(), [open("_WEBADMIN_UsbLte0", "hello", 2053), open("_WEBADMIN_PPPoE0", "hello", 2053)]);
    assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP, LTE]}}));
}

// C1 ревью: удаления никто не видел, а WAN с тех пор менялся. Мутация: `on` — только текущие WAN → строка
// вернулась, красный.
#[tokio::test]
async fn ports_unseen_removal_survives_wan_change() {
    let mut x = px().await;
    x.opened(2053).await;
    x.f.acl(|l, _| l.clear());
    x.go(Some(LTE), &[LTE]);
    x.p.converge(None).await;
    assert_eq!(x.state().await, APPLIED);
    x.restart();
    x.go(Some(PPP), &[PPP, LTE]);
    x.p.converge(None).await;
    assert_eq!(x.state().await, removed(GONE));
    assert_eq!(x.lines(), [open("_WEBADMIN_UsbLte0", "hello", 2053)]);
}

// Человек попросил вернуть, роутер промолчал — доводит следующий повод. Мутация: отметка снимается только
// при успехе → `removed`, красный.
#[tokio::test]
async fn ports_return_survives_silence() {
    // Дальше — удаления никто не видел: команда ушла, строки точно нет; списки не прочитаны.
    // Мутация: `on` при ошибке чтения остаётся → `removed`, красный.
    for (silent, seen) in [("access-list", true), ("interface", true), ("access-list", false), ("interface", false)] {
        let x = px().await;
        x.opened(2053).await;
        x.f.acl(|l, _| l.clear());
        if seen {
            assert_eq!(x.state().await, removed(GONE));
        }
        x.f.rule("access-list", Reply::Transport);
        if silent == "interface" {
            x.f.get_rule("/rci/show/rc/interface/", Reply::Http { status: 500, detail: "0x1" });
        }
        // Последнему случаю судить не по чему: состояние прежнее (B8).
        let same = !seen && silent == "interface";
        assert_eq!(x.put("hello", 2053).await.unwrap().0, if same { PortState::Applied } else { PortState::NotApplied });
        x.f.clear_rules();
        if same {
            // Мутация: просмотр без строк оставляет прежнее «открыт» → красный.
            assert_eq!(x.state().await, (PortState::NotApplied, Some(UNCHECKED.into())));
        }
        x.p.converge(None).await;
        assert_eq!((x.state().await, x.lines().len()), (APPLIED, 1), "{silent}");
    }
}

// Строка с нашей меткой, которую поправил человек, — его. Мутации: ставить вторую; снимать; `removed` без
// причины; `release` молча → красный.
#[tokio::test]
async fn ports_edited_line_is_left() {
    let mut x = px().await;
    x.opened(2053).await;
    let theirs = with(open("_WEBADMIN_PPPoE0", "hello", 2053), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}));
    x.f.acl(|l, _| *l = vec![theirs.clone()]);
    x.events();
    x.f.clear();
    x.p.converge(None).await;
    assert_eq!(x.state().await, removed(REWRITTEN));
    assert_eq!(x.events(), [PortState::Removed]);
    assert_eq!(warns().len(), 1);
    // И по просьбе вернуть: рядом со своей правкой человек увидел бы вторую.
    assert_eq!(x.put("hello", 2053).await, Ok(removed(REWRITTEN)));
    assert_eq!((x.posts(), warns()), (vec![], strs(&[])));
    // На новом WAN — своя, прежняя остаётся человеку.
    x.go(Some(LTE), &[PPP, LTE]);
    x.p.converge(None).await;
    x.p.converge(None).await;
    assert_eq!(x.state().await, (PortState::Applied, Some(at("PPPoE0", REWRITTEN))));
    assert_eq!(x.lines(), [theirs.clone(), open("_WEBADMIN_UsbLte0", "hello", 2053)]);
    let left = |w: &[String]| w.len() == 1 && w[0].contains("tcp/2053") && w[0].contains("_WEBADMIN_PPPoE0");
    assert_eq!(warns().len(), 1);
    x.delete("hello", 2053).await.unwrap();
    assert_eq!((x.lines(), x.saved()), (vec![theirs], Value::Null));
    let w = warns();
    assert!(left(&w), "{w:?}");
}

// Порядок привязок сменился. Мутация: искать только в первом списке → вторая строка, красный.
#[tokio::test]
async fn ports_found_in_any_bound_list() {
    let x = px().await;
    x.opened(2053).await;
    x.f.acl(|l, b| {
        l.insert(0, ssh());
        b.insert(0, (PPP.into(), "USER".into()));
    });
    x.f.clear();
    x.p.converge(None).await;
    assert_eq!((x.state().await, x.posts()), (APPLIED, vec![]));
    // Список с нашей строкой отвязан: порт закрыт, и закрыл его человек.
    x.f.acl(|_, b| b.truncate(1));
    assert_eq!(x.state().await, removed(GONE));
}

// B7а и правка одного текста. Мутации: строка ставится рядом с такой же; чужая снимается → красный.
#[tokio::test]
async fn ports_users_own_line_counts() {
    for (d, left) in [("mine", 1), ("мой vpn [awgm:hello/port-tcp-2053]", 0)] {
        let x = px().await;
        x.f.acl(|l, b| {
            l.push(with(open("USER", "hello", 2053), json!({"description": d})));
            b.push((PPP.into(), "USER".into()));
        });
        x.opened(2053).await;
        assert_eq!(x.posts(), Vec::<Value>::new());
        x.delete("hello", 2053).await.unwrap();
        assert_eq!((x.lines().len(), warns()), (left, strs(&[])), "{d}");
    }
}

// Мутация: `NotOpen` — `applied` → красный.
#[tokio::test]
async fn ports_not_open_has_reason() {
    let x = px().await;
    x.f.acl(|l, _| l.push(with(ssh(), json!({"acl": "_WEBADMIN_PPPoE0"}))));
    let (state, why) = x.put("hello", 2053).await.unwrap();
    assert_eq!(state, PortState::NotApplied);
    assert!(why.is_some_and(|w| w.code == "list_unbound" && w.message.contains("не привязан") && w.details == Some(json!({"list": "_WEBADMIN_PPPoE0", "wan": "PPPoE0"}))));
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// Настроек подключения нет — причина называет его. Мутации: другой код; без `details.wan` → красный.
#[tokio::test]
async fn ports_unread_iface_has_reason() {
    let x = px().await;
    x.go(Some("Ghost0"), &["Ghost0"]);
    let (state, why) = x.put("hello", 2053).await.unwrap();
    assert_eq!(state, PortState::NotApplied);
    assert!(why.as_ref().is_some_and(|w| w.code == "iface_unread" && w.details == Some(json!({"wan": "Ghost0"}))), "{why:?}");
}
