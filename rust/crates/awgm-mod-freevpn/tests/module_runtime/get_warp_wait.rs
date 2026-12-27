//! Ожидание соединения после записи.

use super::*;

/// Три находки на разных площадках, по возрастанию ping.
pub(super) const THREE: [&str; 3] = ["162.159.192.11:2408", "162.159.192.12:2408", "162.159.192.13:2408"];

pub(super) fn three_hits() -> Vec<Value> {
    vec![
        scout_hit(THREE[0], 20, "FRA", "DE"),
        scout_hit(THREE[1], 21, "ARN", "SE"),
        scout_hit(THREE[2], 22, "HEL", "FI"),
    ]
}

/// Адреса, записанные в ядро, по порядку: `POST` и `PUT` туннелей, кроме правок одной проверки.
pub(super) fn written_endpoints(h: &H) -> Vec<(String, String)> {
    h.fake
        .requests()
        .iter()
        .filter(|r| (r.method == "POST" || r.method == "PUT") && r.path.starts_with("/tunnels"))
        .filter_map(|r| Some((r.method.clone(), r.body["peer"]["endpoint"].as_str()?.to_owned())))
        .collect()
}

pub(super) fn pairs(first: &str, endpoints: &[&str]) -> Vec<(String, String)> {
    endpoints
        .iter()
        .enumerate()
        .map(|(i, e)| ((if i == 0 { first } else { "PUT" }).to_owned(), (*e).to_owned()))
        .collect()
}

pub(super) const WAIT_FOREVER: Duration = Duration::from_secs(3600);
pub(super) const WAIT_SHORT: Duration = Duration::from_millis(200);

// B52: сервер, найденный поиском, туннелю может не ответить — тогда у того же туннеля ставится
// следующая находка, и итог о ней. Мутация: без проверки связи / второй `POST` → красный.
#[tokio::test]
async fn get_warp_moves_to_next_hit_when_server_is_silent() {
    for swap in [false, true] {
        let tunnels = if swap { json!([own_warp_tunnel("162.159.192.1:2408")]) } else { json!([]) };
        let mut h = gw_module_with(&format!("fv-gw-next-{swap}"), tunnels, |ep| ep == THREE[1]).await;
        h.waits.connect = WAIT_SHORT;
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let body = if swap { json!({"targetId": SWAP_ID}) } else { json!({"reuseAccount": true}) };
        let gw = run_get_warp(&h, body).await;
        assert_eq!(gw["stage"], "done", "{gw}");
        assert_eq!(gw["result"]["endpoint"], THREE[1]);
        assert_eq!(gw["result"]["name"], if swap { "WARP HEL" } else { "WARP ARN" });
        assert_eq!(gw["result"]["accountReused"], !swap, "это из создания");
        assert_eq!(gw["result"]["tunnelId"], if swap { SWAP_ID } else { "t-gwnew2" });
        assert_eq!(gw["selectedHit"]["endpoint"], THREE[1]);
        assert_eq!(
            written_endpoints(&h),
            pairs(if swap { "PUT" } else { "POST" }, &THREE[..2])
        );
        let id = if swap { SWAP_ID } else { "t-gwnew2" };
        let disk = h.disk::<Value>();
        assert_eq!(disk["places"][id]["colo"], "ARN");
        // B69: в истории одна смена, а у созданного туннеля — ни одной.
        let log = &disk["swaps"][id];
        if swap {
            assert_eq!((&log["total"], log["items"].as_array().unwrap().len()), (&json!(1), 1));
            let item = &log["items"][0];
            assert_eq!(item["oldEndpoint"], "162.159.192.1:2408", "{item}");
            assert_eq!((&item["newEndpoint"], &item["pingMs"]), (&json!(THREE[1]), &json!(21)));
        } else {
            assert_eq!(*log, Value::Null);
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: больше трёх серверов не пробуется, находок меньше — пробуются все; туннель остаётся с
// последним, и `result` о нём говорит. Мутация: предел 4 / `result` стёрт отказом → красный.
#[tokio::test]
async fn get_warp_gives_up_after_three_silent_servers() {
    for n in [2, 4] {
        let mut h = gw_module_with(&format!("fv-gw-silent-{n}"), json!([]), |_| false).await;
        h.waits.connect = WAIT_SHORT;
        let mut hits = three_hits();
        hits.push(scout_hit("162.159.192.14:2408", 23, "HEL", "FI"));
        install_scout_lines(&h, &hits[..n]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({})).await;
        assert_eq!(
            (&gw["stage"], &gw["failedStage"], &gw["errorCode"]),
            (&json!("failed"), &json!("create"), &json!("freevpn.not_connected")),
            "{gw}"
        );
        assert_eq!(gw["error"], "серверы нашлись, но туннель ни к одному не подключился");
        let tried = &THREE[..n.min(3)];
        assert_eq!(written_endpoints(&h), pairs("POST", tried));
        assert_eq!(gw["result"]["tunnelId"], "t-gwnew2");
        assert_eq!(gw["result"]["endpoint"], *tried.last().unwrap());
        assert!(gw.get("fallbackHit").is_none(), "{gw}");
        assert_eq!(h.disk::<Value>()["owned"], json!(["t-gwnew2"]), "туннель остаётся");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: связь через новый сервер — новое рукопожатие при ядре уже на новом адресе. Ядро отвечает
// на `PUT` раньше, чем применяет правку: до неё рукопожатие и `running` — прежнего сервера. А
// `running` нового NDMS ставит на несколько секунд позже рукопожатия, поэтому его не ждём. Мутация:
// убрать любое из условий / требовать `running` → красный.
#[tokio::test]
async fn get_warp_does_not_trust_the_old_session() {
    pub(super) const OLD: &str = "162.159.192.1:2408";
    let old = own_warp_tunnel(OLD);
    let new_shake = json!(1_797_900_000u64);
    for (name, endpoint, state, handshake, code) in [
        ("not-applied", OLD, "running", old["handshake"].clone(), "freevpn.tunnel_error"),
        ("not-applied-new-shake", OLD, "running", new_shake.clone(), "freevpn.tunnel_error"),
        ("old-shake", THREE[0], "running", old["handshake"].clone(), "freevpn.not_connected"),
        ("no-shake", THREE[0], "running", Value::Null, "freevpn.not_connected"),
        ("starting", THREE[0], "starting", new_shake.clone(), ""),
        ("connected", THREE[0], "running", new_shake, ""),
    ] {
        let mut h = gw_module(&format!("fv-gw-old-{name}"), json!([old])).await;
        h.waits = Waits { apply: WAIT_SHORT, connect: WAIT_SHORT };
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        let mut after = old.clone();
        after["peer"]["endpoint"] = json!(THREE[0]);
        after["endpoint"] = json!(endpoint);
        after["state"] = json!(state);
        after["handshake"] = handshake;
        let fake = h.fake.clone();
        h.fake.on("PUT", "/tunnels/", move |_| {
            fake.rule("GET", "/tunnels", 200, json!([after]));
            fake.emit(CoreEvent::TunnelChanged { id: SWAP_ID.parse().unwrap() });
        });
        install_scout_lines(&h, &three_hits()[..1]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        if code.is_empty() {
            assert_eq!(gw["stage"], "done", "{name}: {gw}");
        } else {
            assert_eq!(gw["errorCode"], code, "{name}: {gw}");
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: ожидание кончает `tunnel.changed`, а не срок; без события туннель не перечитывается.
// Мутация: событие не отмечается → таймаут; опрос → красный.
#[tokio::test]
async fn get_warp_connection_is_seen_by_event() {
    let mut h = gw_module_with("fv-gw-event", json!([]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = start_and_wait_written(&h, json!({})).await;
    let reads = count(&h, "GET", "/tunnels");
    tokio::time::sleep(WAIT_SHORT).await;
    assert_eq!(count(&h, "GET", "/tunnels"), reads, "опрос");

    let mut t = h_tunnel(&h).await;
    t["state"] = json!("running");
    t["handshake"] = json!(1_797_900_100u64);
    h.fake.rule("GET", "/tunnels", 200, json!([t]));
    h.fake.emit(CoreEvent::TunnelChanged { id: "t-gwnew2".parse().unwrap() });
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..1]));
    assert_eq!(m.stop().await, exit::OK);
}

/// Запускает операцию и ждёт, пока она запишет туннель и один раз его прочитает: дальше решают
/// только события, посланные тестом, отмена и срок.
async fn start_and_wait_written(h: &H, body: Value) -> mpsc::UnboundedReceiver<Recorded> {
    if *h.core_mode.lock().unwrap() == CoreMode::Live {
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
    }
    let mut events = h.hits("POST", "/events");
    let mut reads = h.hits("GET", "/tunnels");
    let (s, v) = h.post("/api/m/freevpn/get-warp/start", &body).await;
    assert_eq!(s, 200, "{v}");
    loop {
        wait_event_reason(&mut events, "get_warp_stage").await;
        let gw = get_warp_state(h).await;
        if gw["result"].is_object() {
            assert_eq!((&gw["running"], &gw["step"]), (&json!(true), &json!(4)), "{gw}");
            break;
        }
    }
    loop {
        let all = h.fake.requests();
        let write = all.iter().rposition(|r| r.path.starts_with("/tunnels") && r.method != "GET").unwrap();
        if all[write..].iter().any(|r| r.method == "GET" && r.path == "/tunnels") {
            return events;
        }
        recv_timeout(&mut reads, "чтение туннеля после записи").await;
    }
}

/// Туннель, каким его сейчас отдаёт ядро.
async fn h_tunnel(h: &H) -> Value {
    let core = awgm_proto::core::Core::new(PathBuf::from(&h.env[ev::CORE_SOCK]), NAME.parse().unwrap());
    serde_json::to_value(&core.tunnels().await.unwrap()[0]).unwrap()
}

// B52: у kernel события о рукопожатии нет — решает одно чтение по сроку; опроса между ними нет.
// Неудавшееся первое чтение ничего не решает; первое удачное — уже по сроку применения — начинает
// срок связи. Считаются чтения, а не время между ними: под нагрузкой оно любое; что опроса нет,
// проверяет `get_warp_connection_is_seen_by_event`. Мутация: без чтения по сроку / срок связи не
// начат → красный.
#[tokio::test]
async fn get_warp_reads_the_tunnel_once_more_at_the_deadline() {
    let busy = (500, json!({"code": "internal", "message": "ядро занято"}));
    // Связь видна в чтении `connected`.
    for (name, first, connected) in
        [("starting", None, 2), ("unread", Some(busy.clone()), 2), ("late", Some(busy), 3)]
    {
        let mut h = gw_module_with(&format!("fv-gw-deadline-{name}"), json!([]), |_| false).await;
        // Первое чтение удалось — идёт срок связи, нет — ещё срок применения.
        h.waits = Waits { apply: WAIT_SHORT, connect: WAIT_SHORT };
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        install_scout_lines(&h, &three_hits());
        // Сколько раз туннель прочитан после записи.
        let reads = Arc::new(Mutex::new(None::<u32>));
        let (posted, fake) = (reads.clone(), h.fake.clone());
        h.fake.on("POST", "/tunnels", move |_| {
            *posted.lock().unwrap() = Some(0);
            if let Some((status, body)) = &first {
                fake.rule("GET", "/tunnels", *status, body.clone());
            }
        });
        let (seen, fake) = (reads.clone(), h.fake.clone());
        h.fake.on("GET", "/tunnels", move |_| {
            let mut seen = seen.lock().unwrap();
            let Some(seen) = seen.as_mut() else { return };
            *seen += 1;
            if *seen >= 2 {
                let mut t = tunnel_json("t-gwnew2", "WARP FRA", THREE[0], Some("freevpn"));
                t["endpoint"] = json!(THREE[0]);
                if *seen < connected {
                    t["handshake"] = Value::Null;
                }
                fake.rule("GET", "/tunnels", 200, json!([t]));
            }
        });
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({})).await;
        assert_eq!(gw["stage"], "done", "{name}: {gw}");
        assert_eq!(gw["result"]["endpoint"], THREE[0]);
        assert_eq!(*reads.lock().unwrap(), Some(connected), "{name}: сразу после записи и по срокам");
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// Туннель операции меняется в ядре, и оно об этом сообщает.
async fn core_changes(h: &H, change: impl FnOnce(&mut Value)) {
    let mut t = h_tunnel(h).await;
    change(&mut t);
    let id = t["id"].as_str().unwrap().parse().unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([t]));
    h.fake.emit(CoreEvent::TunnelChanged { id });
}

// B52: срок связи идёт с чтения, где ядро уже на новом адресе. Применение дольше него сервер не
// бракует: `PUT` следующего оборвал бы почти поднятый туннель. Мутация: срок от записи → второй
// `PUT`, красный.
#[tokio::test]
async fn get_warp_connection_wait_starts_when_the_core_applied_the_write() {
    for swap in [false, true] {
        let tunnels = if swap { json!([own_warp_tunnel("162.159.192.1:2408")]) } else { json!([]) };
        let mut h = gw_module(&format!("fv-gw-applied-{swap}"), tunnels).await;
        h.waits = Waits { apply: WAIT_FOREVER, connect: WAIT_SHORT };
        *h.core_mode.lock().unwrap() = CoreMode::Accepts;
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let body = if swap { json!({"targetId": SWAP_ID}) } else { json!({}) };
        let mut events = start_and_wait_written(&h, body).await;
        tokio::time::sleep(WAIT_SHORT * 3).await;
        let gw = get_warp_state(&h).await;
        assert_eq!((&gw["running"], &gw["step"]), (&json!(true), &json!(4)), "{gw}");
        core_changes(&h, |t| {
            t["endpoint"] = json!(THREE[0]);
            t["handshake"] = json!(1_797_900_100u64);
        })
        .await;
        wait_event_reason(&mut events, "get_warp_finished").await;
        let gw = get_warp_state(&h).await;
        assert_eq!(gw["stage"], "done", "{gw}");
        assert_eq!(written_endpoints(&h), pairs(if swap { "PUT" } else { "POST" }, &THREE[..1]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: ядро перешло на новый адрес — с этого чтения идёт срок связи, и сервер, не ответивший за
// него, сменяется. Мутация: срок применения остаётся в силе → таймаут.
#[tokio::test]
async fn get_warp_silent_server_is_judged_by_the_connection_wait() {
    let mut h = gw_module_with("fv-gw-applied-silent", json!([]), |ep| ep == THREE[1]).await;
    h.waits = Waits { apply: WAIT_FOREVER, connect: WAIT_SHORT };
    *h.core_mode.lock().unwrap() = CoreMode::Accepts;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = start_and_wait_written(&h, json!({})).await;
    *h.core_mode.lock().unwrap() = CoreMode::Live;
    core_changes(&h, |t| t["endpoint"] = json!(THREE[0])).await;
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["result"]["endpoint"]), (&json!("done"), &json!(THREE[1])), "{gw}");
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B52: ядро так и не применило запись — операция не виснет, но и других серверов не шлёт: дело не
// в сервере, и код об этом говорит. Мутация: перебор по сроку применения → второй `PUT`, красный;
// `not_connected` → красный.
#[tokio::test]
async fn get_warp_gives_up_when_the_core_does_not_apply_the_write() {
    let old = own_warp_tunnel("162.159.192.1:2408");
    let mut h = gw_module("fv-gw-never-applied", json!([old])).await;
    h.waits = Waits { apply: Duration::from_secs(1), connect: WAIT_FOREVER };
    *h.core_mode.lock().unwrap() = CoreMode::Accepts;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(
        (&gw["stage"], &gw["failedStage"], &gw["errorCode"], &gw["error"]),
        (
            &json!("failed"),
            &json!("swap"),
            &json!("freevpn.tunnel_error"),
            &json!("Роутер не применил настройки за 1 с")
        ),
        "{gw}"
    );
    assert_eq!(gw["result"]["endpoint"], THREE[0]);
    assert_eq!(written_endpoints(&h), pairs("PUT", &THREE[..1]));
    assert_eq!(m.stop().await, exit::OK);
}

// B52: пока операция ждёт, пользователь сменил у туннеля сервер или нажал «Стоп»: туннель его —
// операция кончается отменой, следующий сервер поверх его правки не пишется. Мутация: своя запись
// не сверяется → красный; «Стоп» — успех → `done`, красный.
#[tokio::test]
async fn get_warp_leaves_the_tunnel_to_the_user_who_edits_it() {
    for swap in [false, true] {
        for stop in [false, true] {
            let tunnels = if swap { json!([own_warp_tunnel("162.159.192.1:2408")]) } else { json!([]) };
            let mut h = gw_module_with(&format!("fv-gw-taken-{swap}-{stop}"), tunnels, |_| false).await;
            h.waits.connect = WAIT_FOREVER;
            install_scout_lines(&h, &three_hits());
            let m = h.started().await;
            let body = if swap { json!({"targetId": SWAP_ID}) } else { json!({}) };
            let mut events = start_and_wait_written(&h, body).await;
            core_changes(&h, |t| {
                if stop {
                    t["enabled"] = json!(false);
                    t["state"] = json!("stopped");
                } else {
                    // Новый адрес ядро приняло и уже соединилось с ним.
                    t["peer"]["endpoint"] = json!("198.51.100.7:51820");
                    t["endpoint"] = json!("198.51.100.7:51820");
                    t["state"] = json!("running");
                    t["handshake"] = json!(1_797_900_100u64);
                }
            })
            .await;
            wait_event_reason(&mut events, "get_warp_finished").await;
            let gw = get_warp_state(&h).await;
            assert_eq!(
                (&gw["stage"], &gw["running"], &gw["aborted"]),
                (&json!("cancelled"), &json!(false), &json!(true)),
                "{gw}"
            );
            assert_eq!(gw["result"]["endpoint"], THREE[0]);
            assert!(gw.get("errorCode").is_none_or(|c| c == ""), "{gw}");
            assert_eq!(written_endpoints(&h), pairs(if swap { "PUT" } else { "POST" }, &THREE[..1]));
            assert_eq!(count(&h, "DELETE", "/tunnels"), 0);
            assert_eq!(m.stop().await, exit::OK);
        }
    }
}

// B52: «Стоп» пришёлся между последним чтением молчавшего сервера и записью следующего: это тоже
// вмешательство, а не туннель, выключенный до операции. Мутация: признак берётся из второй
// записи → `done`, красный.
#[tokio::test]
async fn get_warp_stop_between_servers_is_not_success() {
    let mut h = gw_module_with("fv-gw-stop-between", json!([]), |_| false).await;
    h.waits.connect = WAIT_SHORT;
    *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
    let reads = Arc::new(Mutex::new(None::<u32>));
    let posted = reads.clone();
    h.fake.on("POST", "/tunnels", move |_| *posted.lock().unwrap() = Some(0));
    let fake = h.fake.clone();
    h.fake.on("GET", "/tunnels", move |_| {
        let mut reads = reads.lock().unwrap();
        let Some(n) = reads.as_mut() else { return };
        *n += 1;
        // Первое — сразу, второе — по сроку, третье — снимок перед `PUT`.
        if *n >= 3 {
            let ep = if *n == 3 { THREE[0] } else { THREE[1] };
            let mut t = own_warp_tunnel(ep);
            t["id"] = json!("t-gwnew2");
            t["enabled"] = json!(false);
            t["state"] = json!("stopped");
            fake.rule("GET", "/tunnels", 200, json!([t]));
        }
    });
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "cancelled", "{gw}");
    assert_eq!(gw["result"]["endpoint"], THREE[1]);
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B52: модуль перезапущен, пока операция ждала связи: её состояние было в памяти, туннель остаётся
// своим и с последним записанным сервером, перебор никто не продолжает.
#[tokio::test]
async fn get_warp_module_restart_keeps_the_tunnel() {
    let mut h = gw_module_with("fv-gw-restart", json!([]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let _events = start_and_wait_written(&h, json!({})).await;
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["running"]), (&json!("idle"), &json!(false)), "{gw}");
    let t = target_of(&h, "t-gwnew2").await;
    assert_eq!(t["endpoint"], THREE[0], "{t}");
    assert_eq!(h.disk::<Value>()["owned"], json!(["t-gwnew2"]));
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..1]));
    assert_eq!(count(&h, "DELETE", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B52: NDMS на миг не ответил ядру — туннель тут ни при чём: операция ждёт дальше, и лишь по сроку
// это отказ. Мутация: любая `error` решает сразу → красный.
#[tokio::test]
async fn get_warp_waits_out_a_silent_ndms() {
    for recovers in [true, false] {
        let mut h = gw_module_with(&format!("fv-gw-ndms-{recovers}"), json!([]), |_| false).await;
        h.waits.connect = if recovers { WAIT_FOREVER } else { WAIT_SHORT };
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        let fake = h.fake.clone();
        h.fake.on("POST", "/tunnels", move |_| {
            let mut t = tunnel_json("t-gwnew2", "WARP FRA", THREE[0], Some("freevpn"));
            t["endpoint"] = json!(THREE[0]);
            t["handshake"] = Value::Null;
            t["state"] = json!("error");
            t["reason"] = json!(NDMS_SILENT);
            fake.rule("GET", "/tunnels", 200, json!([t]));
        });
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let gw = if recovers {
            let mut events = start_and_wait_written(&h, json!({})).await;
            core_changes(&h, |t| {
                t["state"] = json!("starting");
                t.as_object_mut().unwrap().remove("reason");
                t["handshake"] = json!(1_797_900_100u64);
            })
            .await;
            wait_event_reason(&mut events, "get_warp_finished").await;
            get_warp_state(&h).await
        } else {
            run_get_warp(&h, json!({})).await
        };
        if recovers {
            assert_eq!(gw["stage"], "done", "{gw}");
        } else {
            assert_eq!(
                (&gw["stage"], &gw["errorCode"], &gw["error"]),
                (&json!("failed"), &json!("freevpn.tunnel_error"), &json!(NDMS_SILENT)),
                "{gw}"
            );
        }
        assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..1]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: ядро не подняло туннель — отказ сразу, с его причиной; другие серверы не помогут.
// Причина, которая была и до правки, ничего не решает, пока не пережила срок. Мутация: перебор
// при `error` / старая причина решает сразу → красный.
#[tokio::test]
async fn get_warp_core_error_stops_at_once() {
    let error = |endpoint: &str, reason: &str| {
        let mut t = own_warp_tunnel(endpoint);
        t["state"] = json!("error");
        t["reason"] = json!(reason);
        t
    };
    for (name, before, after, wait) in [
        ("new", "нет связи с провайдером", "адрес занят", WAIT_FOREVER),
        ("same", "нет связи с провайдером", "нет связи с провайдером", WAIT_SHORT),
    ] {
        let old = error("162.159.192.1:2408", before);
        let mut h = gw_module(&format!("fv-gw-err-{name}"), json!([old])).await;
        h.waits = Waits { apply: wait, connect: wait };
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        let mut after_t = error(THREE[0], after);
        // Ошибка — правка не применена: ядро на прежнем адресе.
        after_t["endpoint"] = json!("162.159.192.1:2408");
        let fake = h.fake.clone();
        h.fake.on("PUT", "/tunnels/", move |_| {
            fake.rule("GET", "/tunnels", 200, json!([after_t]));
        });
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!(
            (&gw["stage"], &gw["errorCode"], &gw["error"]),
            (&json!("failed"), &json!("freevpn.tunnel_error"), &json!(after)),
            "{name}: {gw}"
        );
        assert_eq!(gw["result"]["endpoint"], THREE[0], "{name}");
        assert_eq!(count(&h, "PUT", "/tunnels"), 1, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // Старая причина видна, пока правка применяется; потом туннель подключился.
    let old = error("162.159.192.1:2408", "нет связи с провайдером");
    let mut h = gw_module("fv-gw-err-gone", json!([old])).await;
    h.waits = Waits { apply: WAIT_FOREVER, connect: WAIT_FOREVER };
    *h.core_mode.lock().unwrap() = CoreMode::Accepts;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = start_and_wait_written(&h, json!({"targetId": SWAP_ID})).await;
    let mut t = own_warp_tunnel(THREE[0]);
    t["handshake"] = json!(1_797_900_000u64);
    h.fake.rule("GET", "/tunnels", 200, json!([t]));
    h.fake.emit(CoreEvent::TunnelChanged { id: SWAP_ID.parse().unwrap() });
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(m.stop().await, exit::OK);
}

// B48: отмена, пока операция ждёт связи: серверов больше не пробуется, туннель остаётся, итог —
// `cancelled` с ним. Остановка модуля ожидание тоже прерывает.
#[tokio::test]
async fn get_warp_cancel_while_waiting_keeps_the_tunnel() {
    for shutdown in [false, true] {
        let mut h = gw_module_with(&format!("fv-gw-wait-cancel-{shutdown}"), json!([]), |_| false).await;
        h.waits.connect = WAIT_FOREVER;
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let _events = start_and_wait_written(&h, json!({})).await;
        if !shutdown {
            let stop = json!({});
            let (s, v) = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.post("/api/m/freevpn/get-warp/stop", &stop))
                .await
                .expect("ожидание связи не прервано");
            assert_eq!(s, 200, "{v}");
            let gw = get_warp_state(&h).await;
            assert_eq!((&gw["stage"], &gw["aborted"]), (&json!("cancelled"), &json!(true)), "{gw}");
            assert_eq!(gw["result"]["endpoint"], THREE[0]);
        }
        assert_eq!(m.stop().await, exit::OK);
        assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..1]));
        assert_eq!(h.disk::<Value>()["owned"], json!(["t-gwnew2"]));
    }
}

// B48: отмена, пока второму серверу отправлена правка: ядро её приняло — `result` о том сервере,
// что у туннеля, `selectedHit` — о нём же, а итог всё равно `cancelled`. Мутация: поздний итог
// отброшен / `selectedHit` прежний → красный.
#[tokio::test]
async fn get_warp_cancel_during_the_second_write_tells_the_actual_server() {
    let mut h = gw_module_with("fv-gw-cancel-second", json!([]), |_| false).await;
    h.waits.connect = WAIT_SHORT;
    let mut core = SilentCore::install(&mut h);
    core.hold("PUT /tunnels/");
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/get-warp/start", &json!({})).await;
    assert_eq!(s, 200, "{v}");
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    let (s, v) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
    assert_eq!(s, 200, "{v}");
    let gw = get_warp_state(&h).await;
    assert_eq!(gw["stage"], "cancelled", "{gw}");
    assert_eq!(gw["result"]["endpoint"], THREE[0]);
    wait_event_reason(&mut events, "get_warp_finished").await;
    core.release.notify_one();
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["aborted"]), (&json!("cancelled"), &json!(true)), "{gw}");
    assert_eq!(gw["result"]["endpoint"], THREE[1]);
    assert_eq!(gw["result"]["name"], "WARP ARN");
    assert_eq!(gw["selectedHit"]["endpoint"], THREE[1]);
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..2]));
}

// B52: у выключенного туннеля связи не бывает — смена сервера кончается записью.
#[tokio::test]
async fn get_warp_swap_of_disabled_tunnel_does_not_wait() {
    let mut tun = own_warp_tunnel("162.159.192.1:2408");
    tun["enabled"] = json!(false);
    let mut h = gw_module_with("fv-gw-disabled", json!([tun]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(written_endpoints(&h), pairs("PUT", &THREE[..1]));
    assert_eq!(m.stop().await, exit::OK);
}

// B52: туннель удалили, пока операция ждала связи: ждать и перебирать нечего.
#[tokio::test]
async fn get_warp_tunnel_deleted_while_waiting() {
    let mut h = gw_module_with("fv-gw-wait-gone", json!([]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = start_and_wait_written(&h, json!({})).await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-gwnew2".parse().unwrap() });
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!(gw["errorCode"], "freevpn.tunnel_gone", "{gw}");
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B39, B41: прямой `/apply` связи не ждёт и серверы не перебирает.
#[tokio::test]
async fn freevpn_apply_does_not_wait_for_connection() {
    let mut h = gw_module_with("fv-apply-nowait", json!([]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    let m = h.started().await;
    for body in [
        json!({"action": "create", "endpoint": THREE[0], "reuseAccount": true}),
        json!({"action": "swap", "targetId": "t-gwnew2", "endpoint": THREE[1]}),
    ] {
        let (s, v) = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.post("/api/m/freevpn/apply", &body))
            .await
            .expect("`/apply` ждёт связи");
        assert_eq!(s, 200, "{v}");
        assert!(v.get("before").is_none(), "{v}");
    }
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..2]));
    assert_eq!(m.stop().await, exit::OK);
}

pub(super) fn swap_to(endpoint: &str, colo: &str) -> Value {
    json!({"action": "swap", "targetId": SWAP_ID, "endpoint": endpoint, "colo": colo})
}

pub(super) fn put_bodies(h: &H) -> Vec<Value> {
    h.fake.requests().into_iter().filter(|r| r.method == "PUT").map(|r| r.body).collect()
}

// B64: туннель создаётся с проверкой WARP раз в 30 с. Мутация: без `method` / другой период → красный.
#[tokio::test]
async fn create_sends_warp_check() {
    let h = gw_module("fv-check-create", json!([])).await;
    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "create", "endpoint": "162.159.192.9:2408", "colo": "HEL",
                    "reuseAccount": true}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        created_body(&h)["check"],
        json!({"method": "warp", "intervalSec": 30, "excludeColos": ["DME", "LED"]})
    );
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}
