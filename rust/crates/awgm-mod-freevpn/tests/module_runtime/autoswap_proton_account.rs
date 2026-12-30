//! Автоподмена у ProtonVPN и перемены его учётной записи: новый ключ, новый список (B67, B82).

use awgm_mod_freevpn::proton::generate_proton_keys;

use super::autoswap_proton::{proton_module, puts, server, stays_down};
use super::autoswap_user::auto_module_with_proton;
use super::*;
use crate::common::{Gate, b64_key};
use crate::proton_api::{cert_ok, sample_logicals_json, session_ok};

const IMPORT: &str = "/api/m/freevpn/proton/import";

/// Импорт одного сервера с ключом из `seed`.
fn conf(seed: u8, server: &str, server_key: &str) -> Value {
    let keys = generate_proton_keys([seed; 32]);
    json!({"confs": [format!(
        "[Interface]\nPrivateKey = {}\nAddress = 10.2.0.2/32\n\n[Peer]\nPublicKey = {server_key}\nEndpoint = {server}\n",
        keys.wg_private_key
    )]})
}

/// API ProtonVPN: выдаёт сессию и сертификат, в списке — серверы `list`.
fn proton_api(req: &Value, list: &[u8]) -> (u16, String) {
    let url = req["url"].as_str().unwrap();
    if url.contains("/auth/v4/") {
        return session_ok("uid-new", "access-new", "refresh-new");
    }
    if url.ends_with("/vpn/v1/certificate") {
        return cert_ok(4_000_000_000, 3_900_000_000);
    }
    let named: Vec<[String; 3]> =
        list.iter().map(|n| [format!("NL-FREE#{n}"), format!("203.0.113.{n}0"), b64_key(*n)]).collect();
    let rows: Vec<_> = named
        .iter()
        .zip(list)
        .map(|([name, ip, key], n)| (name.as_str(), "NL", "Город", u32::from(*n), 0, 1, ip.as_str(), key.as_str(), 1))
        .collect();
    (200, sample_logicals_json(&rows))
}

// B67: ключ меняет человек — автоподмена, ждавшая связи с новым сервером, отменена до перевода, и адрес у
// туннеля остаётся со своим ключом пира. Мутация: `/proton/connect` или `/proton/import` автоподмену не
// отменяет → операция ждёт дальше, красный.
#[tokio::test]
async fn new_key_cancels_the_swap() {
    let own = "203.0.113.99:51820";
    for (name, body, kept, peer) in [
        ("connect", json!({}), server(2), b64_key(2)),
        ("import", conf(33, own, &b64_key(99)), own.to_owned(), b64_key(99)),
    ] {
        let mut h = proton_module(&format!("fv-pacct-{name}"), |_| false).await;
        h.waits.connect = WAIT_FOREVER;
        let _fetch = FetchServer::install(&mut h, |req| proton_api(req, &[1, 2, 3, 4, 5]));
        let (m, mut events) = started_down(&h).await;
        first_hit_placed(&h, &mut events).await;
        // О переводе на новый ключ ядро молчит: кончить операцию может только сама ручка.
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        let (s, v) = h.post(&format!("/api/m/freevpn/proton/{name}"), &body).await;
        assert_eq!(s, 200, "{name}: {v}");
        phase_is(&h, &mut events, SWAP_ID, "idle").await;
        let t = h.tunnels.lock().unwrap()[0].clone();
        assert_eq!((&t["peer"]["endpoint"], &t["peer"]["publicKey"]), (&json!(kept), &json!(peer)), "{name}");
        assert_eq!(t["publicKey"], v["publicKey"], "{name}");
        assert_eq!(written_endpoints(&h).len(), 2, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: ядро ещё пишет то, что начала автоподмена, — смена ключа отвечает `409` и ничего не сохраняет: у
// ProtonVPN и новый сервер, и возврат прежнего занимают запись его туннелей, а запись WARP узнаётся по
// самой автоподмене. Мутации: возврату записи не занимать / об идущей записи не спрашивать → `200`, красный.
#[tokio::test]
async fn new_key_waits_for_the_core() {
    for (name, held, code) in
        [("put", 1, "freevpn.conflict"), ("return", 2, "freevpn.conflict"), ("warp", 1, "freevpn.scanner_busy")]
    {
        let id = format!("fv-pacct-busy-{name}");
        let mut h = if name == "warp" {
            auto_module_with_proton(&id, false).await
        } else {
            proton_module(&id, |_| true).await
        };
        h.waits.apply = WAIT_FOREVER;
        *h.core_mode.lock().unwrap() = CoreMode::Fails { applied: false };
        install_scout_lines(&h, &three_hits());
        let key = h.disk::<Value>()["proton"]["publicKey"].clone();
        let mut core = SilentCore::install(&mut h);
        let m = h.started().await;
        core.hold("PUT /tunnels");
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        for n in 1..=held {
            recv_timeout(&mut core.held, "PUT автоподмены").await;
            if n < held {
                core.release.notify_one();
            }
        }
        core.hold("-");
        let (s, v) = h.post(IMPORT, &conf(33, "203.0.113.99:51820", &b64_key(99))).await;
        assert_eq!((s, &v["code"]), (409, &json!(code)), "{name}: {v}");
        assert_eq!(h.disk::<Value>()["proton"]["publicKey"], key, "{name}");
        core.release.notify_one();
        phase_is(&h, &mut events, SWAP_ID, "idle").await;
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: ядро не применило новый сервер, а ключ туннеля за это время сменился — прежний не возвращается: он от
// другой учётной записи. Мутация: ключ не сверять → второй `PUT`, с адресом одного сервера и ключом другого,
// красный.
#[tokio::test]
async fn server_does_not_return_to_a_new_key() {
    let mut h = proton_module("fv-pacct-return", |_| false).await;
    h.waits.apply = WAIT_FOREVER;
    // Вторым ключом учётной записи владеет и чужой туннель: переводить модуль не станет ни один.
    let other = b64_key(77);
    edit_disk(&h, |d| d["proton"]["oldKeys"] = json!([other]));
    let mut foreign = tunnel_json("t-foreig", "Чужой", OLD, None);
    foreign["publicKey"] = json!(other);
    with_tunnel(&h, foreign);
    *h.core_mode.lock().unwrap() = CoreMode::Accepts;
    let (m, mut events) = started_down(&h).await;
    first_hit_placed(&h, &mut events).await;
    core_set(&h, SWAP_ID, |t| {
        t["publicKey"] = json!(other);
        t["state"] = json!("error");
        t["reason"] = json!(CORE_REFUSAL);
    });
    changed(&h, SWAP_ID);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_eq!(auto_row(&h, SWAP_ID).await["lastAttempt"]["errorCode"], "freevpn.tunnel_error");
    assert_eq!(written_endpoints(&h), puts(&[2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B82: список обновился, пока операция ставила первый сервер, и второго в нём больше нет — ставится третий.
// Мутация: пропавший сервер не пропускать → один `PUT`, красный.
#[tokio::test]
async fn delisted_server_is_skipped() {
    let mut h = proton_module("fv-pacct-delisted", |ep| ep == "203.0.113.40:51820").await;
    let (gate, (asked_tx, mut asked)) = (Gate::new(), mpsc::unbounded_channel());
    let gate_in = gate.clone();
    let _fetch = FetchServer::install(&mut h, move |req| {
        if req["url"].as_str().unwrap().contains("/vpn/v1/logicals") {
            let _ = asked_tx.send(());
            gate_in.wait();
        }
        proton_api(req, &[2, 4, 5])
    });
    let _guard = gate.guard();
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let refresh = async {
        let (s, v) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(s, 200, "{v}");
    };
    let swap = async {
        recv_timeout(&mut asked, "запрос списка").await;
        core.hold("PUT /tunnels");
        goes_down(&h, SWAP_ID);
        recv_timeout(&mut core.held, "первый PUT").await;
        core.hold("-");
        gate.release();
    };
    let mut events = h.hits("POST", "/events");
    tokio::join!(refresh, swap);
    core.release.notify_one();
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(written_endpoints(&h), puts(&[2, 4]));
    assert_eq!(m.stop().await, exit::OK);
}

// B82: импорт — тоже новый список: кончившиеся попытки возвращаются и на прежнем ключе. Мутация: об импорте
// автоподмене не говорить → красный.
#[tokio::test]
async fn imported_list_gives_the_tries_back() {
    let h = proton_module("fv-pacct-import", |_| false).await;
    let (m, mut events) = started_down(&h).await;
    auto_end(&h, &mut events).await;
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    stays_down(&h, &mut events, 2).await;
    assert_eq!(auto_row(&h, SWAP_ID).await["exhausted"], true);
    let (s, v) = h.post(IMPORT, &conf(91, &server(9), &b64_key(9))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(auto_row(&h, SWAP_ID).await.get("exhausted"), None);
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    auto_end(&h, &mut events).await;
    assert_eq!(written_endpoints(&h), puts(&[2, 3, 4, 9]));
    assert_eq!(m.stop().await, exit::OK);
}
