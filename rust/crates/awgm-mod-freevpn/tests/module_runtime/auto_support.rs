//! Обвязка автозамены.

use super::*;

// ── Автоподмена (B66–B69) ──

pub(super) const OLD: &str = "162.159.192.1:2408";

/// Свой туннель, который лежит: три провала подряд, ответа нет.
pub(super) fn down_tunnel(id: &str, endpoint: &str) -> Value {
    let mut t = own_warp_tunnel(endpoint);
    t["id"] = json!(id);
    set_check(&mut t, "down", Some("no_link"));
    t
}

/// Меняет туннель в ядре; событий не шлёт.
pub(super) fn core_set(h: &H, id: &str, edit: impl FnOnce(&mut Value)) {
    let mut list = h.tunnels.lock().unwrap();
    let t = list.as_array_mut().unwrap().iter_mut().find(|t| t["id"] == id).expect("туннель ядра");
    edit(t);
    h.fake.rule("GET", "/tunnels", 200, list.clone());
}

pub(super) const PARENT: &str = "t-parent";

/// Живой туннель, через который может идти свой.
pub(super) fn with_parent(h: &H) {
    with_tunnel(h, tunnel_json(PARENT, "Родитель", OLD, None));
}

/// Добавляет туннель ядру.
pub(super) fn with_tunnel(h: &H, t: Value) {
    let mut list = h.tunnels.lock().unwrap();
    list.as_array_mut().unwrap().push(t);
    h.fake.rule("GET", "/tunnels", 200, list.clone());
}

pub(super) fn check_event(h: &H, id: &str, state: CheckEvent) {
    h.fake.emit(CoreEvent::TunnelCheck { id: id.parse().unwrap(), state, cause: None, at: None });
}

/// Туннель лёг: состояние и событие, как у ядра.
pub(super) fn goes_down(h: &H, id: &str) {
    core_set(h, id, |t| set_check(t, "down", Some("no_link")));
    check_event(h, id, CheckEvent::Failed);
}

/// Туннель работает, но отвечает медленно: признак и событие, как у ядра.
pub(super) fn goes_slow(h: &H, id: &str) {
    core_set(h, id, |t| {
        set_check(t, "ok", None);
        t["check"]["slow"] = json!(true);
        t["check"]["last"]["latencyMs"] = json!(240);
    });
    check_event(h, id, CheckEvent::Slow);
}

pub(super) fn changed(h: &H, id: &str) {
    h.fake.emit(CoreEvent::TunnelChanged { id: id.parse().unwrap() });
}

/// Модуль с работающим туннелем: автоподмене пока нечего делать.
pub(super) async fn auto_module(name: &str, answers: impl Fn(&str) -> bool + Send + Sync + 'static) -> H {
    let mut h = gw_module_with(name, json!([own_warp_tunnel(OLD)]), answers).await;
    h.waits.connect = WAIT_SHORT;
    h
}

/// Ждёт, пока в `/state` у туннеля не станет `phase`. Сообщения модуля — только повод перечитать: о
/// том, какая перемена за ними, они не говорят.
pub(super) async fn phase_is(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>, id: &str, phase: &str) {
    while !autoswap_rows(h).await.iter().any(|r| r["tunnelId"] == id && r["phase"] == phase) {
        recv_timeout(events, phase).await;
    }
}

/// Ждёт итога первой смены.
pub(super) async fn verdict_is(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>, verdict: &str) {
    while swap_items(h)[0].get("verdict").is_none() {
        recv_timeout(events, "итог").await;
    }
    assert_eq!(swap_items(h)[0]["verdict"], verdict);
}

/// Ждёт конца начатой автоподмены вместе с записью её исхода; отдаёт строку туннеля из `autoswap`.
pub(super) async fn auto_end(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>) -> Value {
    wait_event_reason(events, "get_warp_started").await;
    phase_is(h, events, SWAP_ID, "idle").await;
    auto_row(h, SWAP_ID).await
}

pub(super) async fn auto_row(h: &H, id: &str) -> Value {
    let rows = autoswap_rows(h).await;
    rows.into_iter().find(|r| r["tunnelId"] == id).unwrap_or_else(|| panic!("нет строки {id}"))
}

/// Ждёт, пока операция поставит первую находку и начнёт ждать связи. Записи в файле мало: она появляется,
/// когда `PUT` модуля ещё не закончен и он отвечает `409`.
pub(super) async fn first_hit_placed(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>) {
    let placed = || {
        let all = h.fake.requests();
        let put = all.iter().position(|r| r.method == "PUT");
        put.is_some_and(|n| all[n..].iter().any(|r| r.body["reason"] == "get_warp_stage"))
    };
    while !placed() {
        recv_timeout(events, "первая находка поставлена").await;
    }
}

/// Последняя операция поставила сервер: отказа за ней не записано.
pub(super) fn assert_swapped(row: &Value) {
    assert_eq!((row.get("lastAttempt"), row["total"] != 0), (None, true), "{row}");
}

/// Сколько операций поиска началось с прошлого вызова.
pub(super) fn searches(events: &mut mpsc::UnboundedReceiver<Recorded>) -> usize {
    let mut n = 0;
    while let Ok(ev) = events.try_recv() {
        n += usize::from(ev.body["reason"] == "get_warp_started");
    }
    n
}

/// Ждёт, пока исполнитель разберёт всё, что прислали до вызова. Сигналы он берёт по одному и на
/// каждый `tunnel.check` читает туннели один раз; `reads` заведён до первого из `sent` событий.
pub(super) async fn settled(h: &H, reads: &mut mpsc::UnboundedReceiver<Recorded>, sent: usize) {
    check_event(h, "t-barrie", CheckEvent::Failed);
    for _ in 0..=sent {
        recv_timeout(reads, "GET /tunnels исполнителя").await;
    }
}

pub(super) fn swap_items(h: &H) -> Vec<Value> {
    h.disk::<Value>()["swaps"][SWAP_ID]["items"].as_array().cloned().unwrap_or_default()
}

/// Подменный помощник, который отвечает `line`, когда откроют FIFO; отдаёт журнал и FIFO.
pub(super) fn install_gated_scout(h: &H, line: &Value) -> (PathBuf, PathBuf) {
    let (log, gate) = (h.d.join("scout-stdin.jsonl"), h.d.join("scout-go"));
    fifo(&gate);
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nread -r _ < '{}'\nprintf '%s\\n' '{line}'\n",
        log.display(),
        gate.display(),
    ));
    (log, gate)
}

/// Открытие FIFO на запись ждёт читателя — помощника; он отвечает, когда файл закрыт. Свой поток:
/// `spawn_blocking` держал бы упавший тест, пока читатель не придёт.
pub(super) async fn open_gate(gate: &Path) -> std::fs::File {
    let gate = gate.to_owned();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || tx.send(std::fs::File::options().write(true).open(&gate)));
    within("помощник не ждёт", rx).await.unwrap().unwrap()
}

/// Модуль запускается, туннель `SWAP_ID` ложится; отдаёт модуль и его события.
pub(super) async fn started_down(h: &H) -> (Running, mpsc::UnboundedReceiver<Recorded>) {
    let m = h.started().await;
    let events = h.hits("POST", "/events");
    goes_down(h, SWAP_ID);
    (m, events)
}

/// Лежит и новый сервер: поиск начинается со счёта с начала, модуль после него останавливается.
pub(super) async fn next_search_starts_over(
    h: &H,
    m: Running,
    events: &mut mpsc::UnboundedReceiver<Recorded>,
    line: &Value,
) {
    let log = install_scout_lines(h, std::slice::from_ref(line));
    goes_down(h, SWAP_ID);
    auto_end(h, events).await;
    assert_eq!(scout_runs(&log)[0]["max_candidates"], 400);
    assert_eq!(m.stop().await, exit::OK);
}
