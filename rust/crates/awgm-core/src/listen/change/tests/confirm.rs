use super::*;

// B7, B9. Мутации: не закрывать прежние; токен многоразовый; не писать файл → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_writes_and_closes_old() {
    let c = changing().await;
    assert!(c.confirm(&c.token, c.at(2)).await);
    let file: Value = serde_json::from_str(&c.p.file()).unwrap();
    assert_eq!(file["listen"], json!({"port": c.port, "interfaces": ["Bridge0"]}));
    refuses(c.p.at(1));
    refuses(c.p.at(2));
    serves(c.at(1)).await;
    serves(c.at(2)).await;
    assert!(!c.confirm(&c.token, c.at(2)).await);
    // Срок снят вместе с ожиданием.
    pass(61).await;
    serves(c.at(2)).await;
}

// B7. Мутации: срок 120 с; не закрывать новые → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_expires_after_60s() {
    let c = changing().await;
    let file = c.p.file();
    pass(59).await;
    serves(c.at(2)).await;
    assert_eq!(c.p.view().await.pending, Some(Duration::from_secs(1)));
    pass(2).await;
    c.reverted().await;
    assert_eq!(c.p.file(), file);
    assert!(!c.confirm(&c.token, c.at(2)).await);
}

// B9, B10. Мутации: принимать с любого адреса; любой токен; неверная попытка отменяет смену; сдвигает срок → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_needs_token_and_new_address() {
    for right in [false, true] {
        let c = changing().await;
        pass(50).await;
        assert!(!c.confirm(&c.token, c.p.at(2)).await, "с прежнего адреса");
        let last = if c.token.ends_with('0') { "1" } else { "0" };
        assert!(!c.confirm(&format!("{}{last}", &c.token[..63]), c.at(2)).await, "токен чужой");
        assert!(!c.confirm("", c.at(2)).await);
        c.both().await;
        if right {
            pass(9).await;
            assert!(c.confirm(&c.token, c.at(2)).await);
        } else {
            pass(11).await;
            c.reverted().await;
        }
    }
}

// B8. Мутации: не сверять заявки при записи; сверять и UDP → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_refuses_port_claimed_meanwhile() {
    for (claim, want) in [(publish as fn(&mut data::CoreData, u16), Refusal::PublicationTarget), (|c, port| open_port(c, "tcp", port), Refusal::ModulePort)] {
        let c = changing().await;
        let port = c.port;
        c.p.edit(move |c| claim(c, port)).await;
        let file = c.p.file();
        assert_eq!(c.p.listen.confirm(&c.token, c.at(2).into()).await, Err(want));
        assert_eq!(c.p.file(), file);
        c.both().await;
        pass(61).await;
        c.reverted().await;
    }
    let c = changing().await;
    let port = c.port;
    c.p.edit(move |c| open_port(c, "udp", port)).await;
    assert!(c.confirm(&c.token, c.at(2)).await);
}

/// Владелец без своей задачи: поводы — в том порядке, в каком их даёт тест.
async fn owner() -> (Panel, Owner) {
    let mut p = unattached("127.0.0.2", None, free_port()).await;
    p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    p.listen.clone().shutdown().await;
    // Порт другой: копию закрытого слушателя может ещё держать процесс, который запускает соседний тест.
    let port = free_port();
    p.edit(move |c| c.listen.port = port.try_into().unwrap()).await;
    p.port = port;
    let mut o = Owner::new(first(None, &p.store).unwrap(), p.store.clone(), p.conns.clone(), p.bus.clone(), p.d.join("listen.json"));
    o.attach(p.ifaces.clone()).await;
    assert!(o.open.contains_key(&p.at(2)));
    (p, o)
}

// Адрес сменился в списке, а команда обогнала повод о нём: адрес откроет повод. Мутация: в плане — всё, что нужно, а
// не то, что пробовали → красный.
#[tokio::test(start_paused = true)]
async fn listen_address_from_list_survives_change_confirm_expire() {
    for step in ["change", "confirm", "expire"] {
        let ((p, mut o), port) = (owner().await, free_port());
        let new = json!({"address": "127.0.0.3"});
        let to = choice(port, &["Bridge0"]);
        if step == "change" {
            p.relisted("Bridge0", new.clone()).await;
        }
        let Ok(Changed::Pending { token, .. }) = o.change(to, p.at(1).into()).await else { panic!("смена не началась") };
        if step != "change" {
            p.relisted("Bridge0", new).await;
        }
        let want = match step {
            "change" => vec![p.at(1), lo(1, port), p.at(3), lo(3, port)],
            "confirm" => {
                assert!(o.confirm(token.as_str(), lo(1, port).into()).await.unwrap());
                vec![lo(1, port), lo(3, port)]
            }
            _ => {
                o.expire().await;
                vec![p.at(1), p.at(3)]
            }
        };
        o.on_list().await;
        assert_eq!(o.open.keys().copied().collect::<BTreeSet<_>>(), want.into_iter().collect(), "{step}");
    }
}

// B7. Срок вышел, а владелец этого ещё не заметил. Мутация: не смотреть на срок → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_after_deadline_is_refused() {
    for (wait, want) in [(59, true), (60, false)] {
        let ((p, mut o), port) = (owner().await, free_port());
        let Ok(Changed::Pending { token, .. }) = o.change(choice(port, &["Bridge0"]), p.at(1).into()).await else { panic!("смена не началась") };
        advance(Duration::from_secs(wait)).await;
        assert_eq!(o.confirm(token.as_str(), lo(1, port).into()).await, Ok(want), "{wait}");
    }
}

// B12. Мутация: писать при смене → красный.
#[tokio::test(start_paused = true)]
async fn listen_restart_during_pending_returns_old() {
    let c = changing().await;
    c.p.listen.clone().shutdown().await;
    let store = crate::test_env(&c.p.d).store;
    let listen = spawn(first(None, &store).unwrap(), store, c.p.conns.clone(), c.p.bus.clone(), c.p.d.join("listen.json"));
    listen.attach(c.p.ifaces.clone()).await;
    assert_eq!(listen.view().await.unwrap().addresses, [c.p.at(1), c.p.at(2)]);
    serves(c.p.at(2)).await;
    refuses(c.at(1));
    refuses(c.at(2));
}

// B9. Мутация: закрыть прежние до записи → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_store_failure_keeps_pending() {
    let c = changing().await;
    let mode = |m| std::fs::set_permissions(&*c.p.d, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    let r = c.p.listen.confirm(&c.token, c.at(2).into()).await;
    mode(0o700);
    assert!(matches!(&r, Err(e @ Refusal::Store(_)) if e.reason() == "store"), "{r:?}");
    c.both().await;
    serves(c.p.at(2)).await;
    assert!(c.confirm(&c.token, c.at(2)).await);
    refuses(c.p.at(2));
}

// B3 в ожидании. Мутация: сводить только действующий выбор → красный.
#[tokio::test(start_paused = true)]
async fn listen_pending_follows_address_change() {
    let c = changing().await;
    c.p.address("Bridge0", "127.0.0.3");
    c.p.listens(&[c.p.at(1), c.p.at(3), c.at(1), c.at(3)]).await;
    serves(c.at(3)).await;
    // Прежний адрес уже не из нового набора.
    assert!(!c.confirm(&c.token, c.at(2)).await);
    assert!(c.confirm(&c.token, c.at(3)).await);
}

// Интерфейс только из новой смены — тоже выбранный. Мутация: смотреть лишь на действующий выбор → красный.
#[tokio::test(start_paused = true)]
async fn listen_pending_interface_event_counts() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.set_iface("Bridge1", json!({"address": "127.0.0.3", "security-level": "private"}));
    p.ifaces.confirm_all().await.unwrap();
    p.listen.change(choice(port, &["Bridge1"]), p.at(1).into()).await.unwrap();
    p.listens(&[p.at(1), p.at(2), lo(1, port), lo(3, port)]).await;
    p.address("Bridge1", "127.0.0.4");
    p.listens(&[p.at(1), p.at(2), lo(1, port), lo(4, port)]).await;
}

// B3 в ожидании. Мутация: не закрывать → красный.
#[tokio::test(start_paused = true)]
async fn listen_pending_interface_destroyed_closes_it() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.set_iface("Bridge1", json!({"address": "127.0.0.3", "security-level": "private"}));
    p.listen.change(choice(port, &["Bridge1"]), p.at(1).into()).await.unwrap();
    serves(lo(3, port)).await;
    p.f.drop_iface("Bridge1");
    p.hook(HookKind::IfDestroyed, HookName::IfDestroyed, "Bridge1", "");
    p.listens(&[p.at(1), p.at(2), lo(1, port)]).await;
    refuses(lo(3, port));
    pass(61).await;
    p.listens(&[p.at(1), p.at(2)]).await;
}

// B13. Мутация: токен в строке или в `Debug` → красный.
#[tokio::test(start_paused = true)]
async fn listen_log_and_events_carry_no_token() {
    for confirmed in [true, false] {
        let (p, port) = (panel("127.0.0.2").await, free_port());
        let mut tap = p.bus.tap();
        log::take_lines();
        let got = p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await.unwrap();
        let debug = format!("{got:?}");
        let Changed::Pending { token, .. } = got else { panic!("{debug}") };
        if confirmed {
            assert!(p.listen.confirm(token.as_str(), lo(2, port).into()).await.unwrap());
        } else {
            pass(61).await;
            p.listens(&[p.at(1), p.at(2)]).await;
        }
        let (old, new) = (format!("{}, {}", p.at(1), p.at(2)), format!("{}, {}", lo(1, port), lo(2, port)));
        let (end, reason) = if confirmed { ("подтверждена".to_owned(), "confirmed") } else { (format!("не подтверждена — возврат к {old}"), "reverted") };
        let all = log::take_lines();
        let own: Vec<&String> = all.iter().filter(|l| l.contains("адрес панели")).collect();
        assert_eq!(own, [&format!("I адрес панели: смена на {new} — ждёт подтверждения 60 с"), &format!("I адрес панели: смена на {new} {end}")]);
        let mut events = Vec::new();
        while let Ok(e) = tap.try_recv() {
            events.push(e);
        }
        let event = |reason: &str| Event::Invalidated { resource: Resource::Listen.into(), reason: reason.into() };
        assert_eq!(events.iter().map(|e| &**e).collect::<Vec<_>>(), [&event("pending"), &event(reason)]);
        assert!(!format!("{all:?}{events:?}{debug}").contains(token.as_str()));
    }
}
