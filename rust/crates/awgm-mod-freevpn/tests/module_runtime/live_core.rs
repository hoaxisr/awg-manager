//! Модуль с живым ядром и подставным сканером.

use super::*;

/// Подменный помощник: дописывает свой stdin строкой в журнал и печатает `lines`.
pub(super) fn install_scout_lines(h: &H, lines: &[Value]) -> PathBuf {
    let log = h.d.join("scout-stdin.jsonl");
    let out = h.d.join("scout-out.jsonl");
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&out, text).unwrap();
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\ncat '{}'\n",
        log.display(),
        out.display()
    ));
    log
}

/// Подменный помощник, у которого каждый запуск печатает свои строки; последние — и дальше.
pub(super) fn install_scout_runs(h: &H, runs: &[Vec<Value>]) -> PathBuf {
    let log = h.d.join("scout-stdin.jsonl");
    for (i, lines) in runs.iter().enumerate() {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(h.d.join(format!("scout-out-{}.jsonl", i + 1)), text).unwrap();
    }
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{log}'\nn=$(wc -l < '{log}')\n[ $n -le {last} ] || n={last}\ncat '{dir}'/scout-out-$((n)).jsonl\n",
        log = log.display(),
        last = runs.len(),
        dir = h.d.display()
    ));
    log
}

pub(super) fn scout_done(scanned: u32) -> Value {
    json!({"type": "done", "scanned": scanned, "hits": 0, "elapsed_ms": 10})
}

/// Что получал помощник: по записи на запуск.
pub(super) fn scout_runs(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

pub(super) fn scout_hit(endpoint: &str, ping_ms: u32, colo: &str, loc: &str) -> Value {
    json!({"type": "hit", "endpoint": endpoint, "handshake_ms": 10, "ping_ms": ping_ms,
           "colo": colo, "loc": loc, "warp": "on", "tg_ok": true})
}

pub(super) fn scout_reject(endpoint: &str, reason: &str, ping_ms: i32, colo: &str) -> Value {
    json!({"type": "reject", "endpoint": endpoint, "reason": reason, "colo": colo, "loc": "RU",
           "ping_ms": ping_ms, "handshake_ms": 9})
}

pub(super) const SWAP_ID: &str = "t-swpaaa";

/// Тексты неизвестного исхода видит пользователь: ни кодов, ни сообщений ядра.
pub(super) const SWAP_UNKNOWN: &str =
    "неизвестно, применилась ли смена сервера — проверьте туннель, прежде чем повторять";
pub(super) const CREATE_UNKNOWN: &str = "неизвестно, создан ли туннель: он мог появиться — проверьте список туннелей, прежде чем создавать снова";

/// Свой туннель WARP на ключе основного аккаунта: `endpoint` и в карточке, и действующий.
pub(super) fn own_warp_tunnel(endpoint: &str) -> Value {
    let mut t = tunnel_json(SWAP_ID, "WARP HEL", endpoint, Some("freevpn"));
    t["publicKey"] = json!(sample_acct("gw-prim", "tok-gw-prim", [81u8; 32]).public_key);
    t["endpoint"] = json!(endpoint);
    t
}

/// Сервер поставил модуль, площадка неизвестна.
pub(super) fn unknown_place(endpoint: &str) -> Place {
    Place { colo: String::new(), endpoint: endpoint.to_owned(), since: 0 }
}

/// Модуль с аккаунтом и отдельным слотом поиска: Cloudflare операции не нужен.
pub(super) async fn gw_module(name: &str, tunnels: Value) -> H {
    gw_module_with(name, tunnels, |_| true).await
}

/// То же; связь есть только с серверами, для которых `answers` — `true`.
pub(super) async fn gw_module_with(
    name: &str,
    tunnels: Value,
    answers: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> H {
    let mut h = H::new(name).await;
    // Серверы туннелей поставил модуль, площадки у них неизвестны.
    let places = tunnels
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["createdBy"] == "freevpn")
        .map(|t| {
            let place = unknown_place(t["peer"]["endpoint"].as_str().unwrap());
            (t["id"].as_str().unwrap().to_owned(), place)
        })
        .collect();
    let init = ModuleData {
        account: Some(sample_acct("gw-prim", "tok-gw-prim", [81u8; 32])),
        scan_account: Some(sample_acct("gw-scan", "tok-gw-scan", [82u8; 32])),
        places,
        ..ModuleData::default()
    };
    h.seed(&init);
    live_core(&h, "t-gwnew2", tunnels, answers);
    // Нынешний сервер очень медленный: любая находка быстрее (B88).
    h.pinger = tunnel_ping(Some(10_000));
    h
}

/// Замер задержки нынешнего сервера: через интерфейс туннеля и до того же узла, что у поиска; `None` — молчит.
pub(super) fn tunnel_ping(ms: Option<u32>) -> awgm_mod_freevpn::proton_http::Pinger {
    Arc::new(move |ips, iface, _| {
        let node = std::net::Ipv4Addr::new(1, 1, 1, 1);
        assert_eq!((ips, iface.as_deref()), (vec![node], Some("opkgtun3")));
        Box::pin(async move { Ok(ms.map(|ms| (node, ms)).into_iter().collect()) })
    })
}

/// Ядро с туннелями: принятая запись видна в следующем `GET /tunnels`, созданный получает `new_id`.
/// С отвечающим сервером туннель сразу на связи, с молчащим — `starting`; о том и другом —
/// `tunnel.changed`.
pub(super) fn live_core(
    h: &H,
    new_id: &'static str,
    tunnels: Value,
    answers: impl Fn(&str) -> bool + Send + Sync + 'static,
) {
    h.fake.rule("GET", "/tunnels", 200, tunnels.clone());
    h.fake.rule("POST", "/tunnels", 201, json!({"id": new_id}));
    h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
    *h.tunnels.lock().unwrap() = tunnels;
    let list = h.tunnels.clone();
    let fake = h.fake.clone();
    let mut shakes = 1_797_900_000u64;
    let dead_key = h.dead_key.clone();
    let link = Mutex::new(move |t: &mut Value| {
        let ep = t["peer"]["endpoint"].clone();
        let up = answers(ep.as_str().unwrap()) && t["publicKey"] != dead_key.lock().unwrap().as_str();
        shakes += 1;
        t["endpoint"] = ep;
        t["state"] = json!(if up { "running" } else { "starting" });
        t["handshake"] = if up { json!(shakes) } else { Value::Null };
    });
    let mode = h.core_mode.clone();
    let written = Arc::new(move |list: &Value, id: &str| {
        fake.rule("GET", "/tunnels", 200, list.clone());
        if matches!(*mode.lock().unwrap(), CoreMode::Live | CoreMode::Fails { .. }) {
            fake.emit(CoreEvent::TunnelChanged { id: id.parse().unwrap() });
        }
    });
    let link = Arc::new(link);
    let (list_c, link_c, written_c) = (list.clone(), link.clone(), written.clone());
    let (mode_post, mode_put) = (h.core_mode.clone(), h.core_mode.clone());
    h.fake.on("POST", "/tunnels", move |r| {
        // `/tunnels/{id}/adopt` — не создание.
        if r.path != "/tunnels" || *mode_post.lock().unwrap() == CoreMode::Refuses {
            return;
        }
        let mut list = list_c.lock().unwrap();
        list.as_array_mut().unwrap().retain(|t| t["id"] != new_id);
        let mut t = tunnel_json(new_id, r.body["name"].as_str().unwrap(), "", Some("freevpn"));
        t["backend"] = r.body["backend"].clone();
        t["enabled"] = r.body["enabled"].clone();
        t["interface"]["addresses"] = r.body["interface"]["addresses"].clone();
        t["interface"]["awg"] = r.body["interface"]["awg"].clone();
        t["peer"]["endpoint"] = r.body["peer"]["endpoint"].clone();
        edit_check(&mut t, &r.body);
        if *mode_post.lock().unwrap() == CoreMode::Accepts {
            t["state"] = json!("starting");
            for k in ["endpoint", "handshake"] {
                t.as_object_mut().unwrap().remove(k);
            }
        } else {
            link_c.lock().unwrap()(&mut t);
        }
        list.as_array_mut().unwrap().push(t);
        written_c(&list, new_id);
    });
    h.fake.on("PUT", "/tunnels/", move |r| {
        if *mode_put.lock().unwrap() == CoreMode::Refuses {
            return;
        }
        let mut list = list.lock().unwrap();
        for t in list.as_array_mut().unwrap() {
            if r.path.ends_with(t["id"].as_str().unwrap()) {
                edit_check(t, &r.body);
                if r.body["peer"].is_null() {
                    continue;
                }
                // Смена сервера останавливает проверку, пока ядро её применяет: прошлой пробы уже нет.
                if t["peer"]["endpoint"] != r.body["peer"]["endpoint"] {
                    set_unprobed(t, "paused");
                }
                for k in ["endpoint", "publicKey"] {
                    t["peer"][k] = r.body["peer"][k].clone();
                }
                if r.body["name"].is_string() {
                    t["name"] = r.body["name"].clone();
                }
                if r.body["interface"]["awg"].is_object() {
                    t["interface"]["awg"] = r.body["interface"]["awg"].clone();
                }
                if let Some(key) = r.body["interface"]["privateKey"].as_str() {
                    t["publicKey"] = json!(public_key_of(key).unwrap());
                }
                if r.body["interface"]["addresses"].is_array() {
                    t["interface"]["addresses"] = r.body["interface"]["addresses"].clone();
                }
                let waits = t["peer"]["endpoint"] != t["endpoint"];
                match *mode_put.lock().unwrap() {
                    CoreMode::Accepts => t["stale"] = json!(waits),
                    CoreMode::Fails { applied } if waits => {
                        t["stale"] = json!(!applied);
                        t["state"] = json!("error");
                        t["reason"] = json!(CORE_REFUSAL);
                    }
                    CoreMode::Fails { .. } => {
                        t["stale"] = json!(false);
                        t["state"] = json!("starting");
                        t.as_object_mut().unwrap().remove("reason");
                    }
                    _ => link.lock().unwrap()(t),
                }
            }
        }
        written(&list, r.path.rsplit('/').next().unwrap());
    });
}

/// Ядро отвечает на `PUT` 502: `applied` — правка принята, `refused` — нет, `silent` — и на
/// следующий `GET /tunnels` ответа нет.
pub(super) fn put_answers_5xx(h: &H, outcome: &str) {
    h.fake.rule("PUT", "/tunnels/", 502, json!({"code": "internal", "message": "сбой"}));
    let after = match outcome {
        "applied" => return,
        "refused" => (200, json!([own_warp_tunnel("162.159.192.1:2408")])),
        _ => (500, json!({"code": "internal", "message": "ядро занято"})),
    };
    let fake = h.fake.clone();
    h.fake.on("PUT", "/tunnels/", move |_| fake.rule("GET", "/tunnels", after.0, after.1.clone()));
}

pub(super) fn count(h: &H, method: &str, path: &str) -> usize {
    h.fake
        .requests()
        .iter()
        .filter(|r| r.method == method && r.path.starts_with(path))
        .count()
}

pub(super) async fn get_warp_state(h: &H) -> Value {
    let (s, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s, 200, "{v}");
    v["getWarp"].clone()
}

/// Запускает операцию, ждёт её конца и отдаёт `getWarp` из `/state`.
pub(super) async fn run_get_warp(h: &H, body: Value) -> Value {
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/get-warp/start", &body).await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "get_warp_finished").await;
    get_warp_state(h).await
}

/// Запускает операцию с зависшим помощником и ждёт стадии поиска; отдаёт `runId`.
pub(super) async fn start_stuck_search(h: &H, body: Value) -> u64 {
    h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\nexec sleep 30\n");
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/get-warp/start", &body).await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "get_warp_stage").await;
    assert_eq!(get_warp_state(h).await["stage"], "search");
    v["runId"].as_u64().unwrap()
}
