use super::*;

// B3. Мутации: не закрывать прежний; обрывать его соединения → красный.
#[tokio::test(start_paused = true)]
async fn listen_follows_address_change_keeps_connections() {
    let p = panel("127.0.0.2").await;
    let stream = get(p.at(2), "/stream").unwrap();
    reads(&stream, "\r\n\r\n").await;
    p.address("Bridge0", "127.0.0.3");
    p.listens(&[p.at(1), p.at(3)]).await;
    serves(p.at(3)).await;
    refuses(p.at(2));
    settle().await;
    assert!(!closed(&stream), "поток оборван");
    p.chunks.send("next").unwrap();
    reads(&stream, "4\r\nnext\r\n").await;
}

/// `Bridge0`, выключенная к первому списку: адреса в нём нет.
async fn panel_down() -> Panel {
    let p = panel("").await;
    p.relisted("Bridge0", json!({"summary": {"layer": {"conf": "disabled", "link": "disabled", "ipv4": "disabled", "ctrl": "disabled"}}})).await;
    settle().await;
    p.f.clear();
    p
}

const RAISED: [(&str, &str); 4] = [("conf", "running"), ("link", "pending"), ("ipv4", "pending"), ("ctrl", "pending")];

// B3. `up` с прежним адресом: `ifipchanged` нет. Мутации: списка не читать; отдать карту, какая есть; читать на каждый
// хук → красный.
#[tokio::test(start_paused = true)]
async fn listen_raised_interface_reads_one_list() {
    for batch in [false, true] {
        let p = panel_down().await;
        p.f.set_iface("Bridge0", json!({"address": "127.0.0.2", "summary": {"layer": {"ipv4": "pending"}}}));
        for (layer, level) in RAISED {
            if batch {
                p.ifaces.apply(hook(HookKind::IfLayerChanged, "Bridge0", layer, level, ""));
            } else {
                p.layer("Bridge0", layer, level);
            }
        }
        if batch {
            for _ in RAISED {
                p.changed("Bridge0", HookName::IfLayerChanged);
            }
        }
        p.listens(&[p.at(1), p.at(2)]).await;
        serves(p.at(2)).await;
        settle().await;
        assert_eq!(p.lists(), 1, "{batch}");
    }
}

// Хук во время чтения: список мог быть снят раньше. Мутация: хук во время чтения не замечать → красный.
#[tokio::test(start_paused = true)]
async fn listen_hook_during_list_reads_one_more() {
    let p = panel_down().await;
    p.f.list_delay(Duration::from_secs(1));
    p.f.set_iface("Bridge0", json!({"summary": {"layer": {"ipv4": "pending"}}}));
    p.layer("Bridge0", "ipv4", "pending");
    p.list_asked().await;
    p.f.set_iface("Bridge0", json!({"address": "127.0.0.2"}));
    p.layer("Bridge0", "link", "running");
    p.layer("Bridge0", "ctrl", "running");
    settle().await;
    p.f.list_delay(Duration::ZERO);
    advance(Duration::from_secs(1)).await;
    p.listens(&[p.at(1), p.at(2)]).await;
    settle().await;
    assert_eq!(p.lists(), 2);
}

// Выключенная и пустая сеть списков не просит. Мутация: не смотреть на слой → красный.
#[tokio::test(start_paused = true)]
async fn listen_disabled_interface_reads_no_list() {
    let p = panel_down().await;
    for layer in ["ctrl", "ipv4", "link", "conf"] {
        p.layer("Bridge0", layer, "disabled");
    }
    settle().await;
    assert_eq!((p.addresses().await, p.lists()), (vec![p.at(1)], 0));
}

// B3. `no ip address`: после `disabled` приходит старый адрес. Мутация: взять его → красный.
#[tokio::test(start_paused = true)]
async fn listen_removed_address_closes_listener() {
    let p = panel("127.0.0.2").await;
    p.f.set_iface("Bridge0", json!({"address": ""}));
    p.layer("Bridge0", "ipv4", "disabled");
    p.address("Bridge0", "127.0.0.2");
    p.listens(&[p.at(1)]).await;
    settle().await;
    refuses(p.at(2));
    assert_eq!(p.lists(), 0);
    // Адрес на пустом интерфейсе: сначала слой, затем адрес.
    p.f.set_iface("Bridge0", json!({"address": "127.0.0.3"}));
    p.layer("Bridge0", "ipv4", "pending");
    p.address("Bridge0", "127.0.0.3");
    p.listens(&[p.at(1), p.at(3)]).await;
    serves(p.at(3)).await;
}

// B3. IPv6 добавлен: хук слоя; адрес IPv6, если и придёт, — не наш. Мутация: брать из хука адрес IPv6 → красный.
#[tokio::test(start_paused = true)]
async fn listen_ipv6_hook_keeps_listener() {
    let p = panel("127.0.0.2").await;
    p.layer("Bridge0", "ipv6", "running");
    p.address("Bridge0", "fe80::1");
    settle().await;
    assert_eq!((p.addresses().await, p.lists()), (vec![p.at(1), p.at(2)], 0));
    serves(p.at(2)).await;
}

// B3. Мутация: оставить слушатель → красный.
#[tokio::test(start_paused = true)]
async fn listen_destroyed_interface_closes_listener() {
    let p = panel("127.0.0.2").await;
    serves(p.at(2)).await;
    log::take_lines();
    p.hook(HookKind::IfDestroyed, HookName::IfDestroyed, "Bridge0", "");
    p.listens(&[p.at(1)]).await;
    refuses(p.at(2));
    serves(p.at(1)).await;
    let w = warns();
    assert!(matches!(&w[..], [w] if w.contains("Bridge0")), "{w:?}");
}

// Решение 3. Мутация: по событию — только `current()` → красный.
#[tokio::test(start_paused = true)]
async fn listen_first_list_failed_reads_on_event() {
    let p = first_list_failed().await;
    // Список не прочитался и по событию: работаем с тем, что есть, до следующего.
    log::take_lines();
    p.address("Bridge0", "127.0.0.2");
    until(|| log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("список интерфейсов")).then_some(())).await;
    assert_eq!(p.addresses().await, [p.at(1)]);
    p.f.clear_rules();
    p.address("Bridge0", "127.0.0.2");
    p.listens(&[p.at(1), p.at(2)]).await;
    serves(p.at(2)).await;
}

// B4. Мутация: не слушать о списках → красный.
#[tokio::test(start_paused = true)]
async fn listen_first_list_failed_opens_on_list_read_by_other() {
    let p = first_list_failed().await;
    p.f.clear_rules();
    settle().await;
    p.f.clear();
    p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    p.listens(&[p.at(1), p.at(2)]).await;
    serves(p.at(2)).await;
    // Прочитал один раз тот, другой.
    assert_eq!(p.lists(), 1);
}

// Мутация: сводить по каждому списку → занятый адрес пробуется снова, красный.
#[tokio::test(start_paused = true)]
async fn listen_same_list_changes_nothing() {
    let sockets = |port: u16| crate::sys::listen::listening(&std::fs::read_to_string("/proc/net/tcp").unwrap(), Proto::Tcp, port.try_into().unwrap());
    let p = panel("127.0.0.2").await;
    let port = free_port();
    let _busy = TcpListener::bind(lo(2, port)).unwrap();
    let q = panel_on("127.0.0.2", port).await;
    let before = [p.port, port].map(sockets);
    assert_eq!(before.each_ref().map(|s| s.len()), [2, 2]);
    log::take_lines();
    for p in [&p, &q] {
        p.ifaces.confirm_all().await.unwrap();
        settle().await;
    }
    assert_eq!(log::take_lines(), [""; 0]);
    assert_eq!([p.port, port].map(sockets), before);
    serves(p.at(2)).await;
}

// B3. Мутация: по списку — только если адреса не было → красный.
#[tokio::test(start_paused = true)]
async fn listen_follows_address_changed_in_list_read_by_other() {
    let p = panel("127.0.0.2").await;
    p.relisted("Bridge0", json!({"address": "127.0.0.3"})).await;
    p.listens(&[p.at(1), p.at(3)]).await;
    serves(p.at(3)).await;
    refuses(p.at(2));
}

// B3. Мутации: не смотреть на уровень; закрывать и по `ip global`; причина — «нет адреса» → красный.
#[tokio::test(start_paused = true)]
async fn listen_public_interface_closes_until_private() {
    let p = panel("127.0.0.2").await;
    p.relisted("Bridge0", json!({"global": true})).await;
    settle().await;
    assert_eq!(p.addresses().await, [p.at(1), p.at(2)]);
    for level in ["private", "protected"] {
        log::take_lines();
        p.relisted("Bridge0", json!({"security-level": "public"})).await;
        p.listens(&[p.at(1)]).await;
        refuses(p.at(2));
        let w = warns();
        assert!(matches!(&w[..], [w] if w.contains("Bridge0") && w.contains("public")), "{w:?}");
        p.relisted("Bridge0", json!({"security-level": level})).await;
        p.listens(&[p.at(1), p.at(2)]).await;
        serves(p.at(2)).await;
    }
}

// Запись после импорта: адрес из хука уже есть, а уровня ещё нет. Мутации: слушать с неизвестным уровнем; не читать
// список → красный.
#[tokio::test(start_paused = true)]
async fn listen_unread_level_waits_for_list() {
    let p = panel("127.0.0.2").await;
    p.choose(&["Bridge0", "Wireguard7"]).await;
    p.ifaces.apply_imported(Hook { system_name: "nwg7".into(), ..hook(HookKind::IfCreated, "Wireguard7", "", "", "") });
    p.f.set_iface("Wireguard7", json!({"address": "127.0.0.3", "security-level": "private"}));
    p.f.list_delay(Duration::from_secs(1));
    p.address("Wireguard7", "127.0.0.3");
    p.list_asked().await;
    assert_eq!(p.addresses().await, [p.at(1), p.at(2)]);
    advance(Duration::from_secs(1)).await;
    p.listens(&[p.at(1), p.at(2), p.at(3)]).await;
    assert_eq!(p.lists(), 1);
}

// Давно удалённый интерфейс чужого адреса не держит. Мутация: сводить после списка → красный.
#[tokio::test(start_paused = true)]
async fn listen_known_address_does_not_wait_for_list() {
    let p = panel("127.0.0.2").await;
    p.choose(&["Bridge0", "Gone0"]).await;
    p.f.list_delay(Duration::from_secs(20));
    p.ifaces.mark_dirty();
    let from = tokio::time::Instant::now();
    p.address("Bridge0", "127.0.0.3");
    p.list_asked().await;
    assert_eq!(p.addresses().await, [p.at(1), p.at(3)]);
    assert_eq!(from.elapsed(), Duration::ZERO);
}

// Остановка не ждёт списка, который роутер не отдаёт. Мутация: ждать чтение на месте → красный.
#[tokio::test(start_paused = true)]
async fn listen_shutdown_does_not_wait_for_list() {
    let p = unattached("127.0.0.2", None, free_port()).await;
    p.listen.attach(p.ifaces.clone()).await;
    p.f.list_delay(Duration::from_secs(20));
    p.address("Bridge0", "127.0.0.2");
    p.list_asked().await;
    let from = tokio::time::Instant::now();
    p.listen.clone().shutdown().await;
    assert_eq!(from.elapsed(), Duration::ZERO);
    by_itself(|| TcpListener::bind(p.at(1)).is_ok());
    // Второй раз — не зависает.
    p.listen.shutdown().await;
}

// Мутация: `confirm` на каждое событие → красный.
#[tokio::test(start_paused = true)]
async fn listen_event_with_known_address_asks_no_rci() {
    let p = panel("127.0.0.2").await;
    p.address("Bridge0", "127.0.0.3");
    p.listens(&[p.at(1), p.at(3)]).await;
    settle().await;
    assert_eq!(p.f.requests().len(), 0);
}

// Мутация: не смотреть на id → запрос списка, красный.
#[tokio::test(start_paused = true)]
async fn listen_foreign_event_does_nothing() {
    let p = unattached("127.0.0.2", None, free_port()).await;
    p.listen.attach(p.ifaces.clone()).await;
    p.address("Wireguard9", "127.0.0.3");
    settle().await;
    assert_eq!(p.f.requests().len(), 0);
    assert_eq!(p.addresses().await, [p.at(1)]);
}
