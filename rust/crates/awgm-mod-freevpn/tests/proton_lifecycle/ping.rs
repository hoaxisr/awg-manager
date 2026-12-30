//! Задержка до серверов ProtonVPN: `POST /proton/ping` (B83).

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use awgm_net::NetError;
use awgm_mod_freevpn::proton_http::Pinger;

use super::*;
use super::path::{parent_tunnel, started_with};

const PING: &str = "/api/m/freevpn/proton/ping";
const NL: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 10);
const JP: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 20);

type Asked = mpsc::UnboundedReceiver<(Vec<Ipv4Addr>, Option<String>)>;

/// Замер отвечает `rtt`; отдаёт, что у него спросили.
fn answers(rtt: Result<&[(Ipv4Addr, u32)], NetError>) -> (Pinger, Asked) {
    let (tx, rx) = mpsc::unbounded_channel();
    let rtt = Mutex::new(Some(rtt.map(|r| r.iter().copied().collect::<BTreeMap<_, _>>())));
    let pinger: Pinger = Arc::new(move |ips, iface, _| {
        let _ = tx.send((ips, iface));
        let rtt = rtt.lock().unwrap().take().expect("замер один");
        Box::pin(async move { rtt })
    });
    (pinger, rx)
}

fn servers(v: &Value) -> Vec<(&str, Option<u64>)> {
    let list = v["servers"].as_array().unwrap_or_else(|| panic!("нет серверов: {v}"));
    list.iter().map(|s| (s["name"].as_str().unwrap(), s["pingMs"].as_u64())).collect()
}

// B83: меряется тем путём, каким пойдёт туннель; измеренные — первыми, быстрые выше, без ответа поля нет; то же
// в файле и в `/state`. Обновлённый список замеры хранит. Мутации: путь не передать / порядок прежний / замеры
// при обновлении терять → красный.
#[tokio::test]
async fn proton_ping_goes_the_way_of_the_tunnel() {
    let cases: [(Value, Option<&str>); 4] = [
        (json!({}), None),
        (json!({"wan": "auto"}), None),
        (json!({"wan": {"iface": "PPPoE0"}}), Some("ppp0")),
        (json!({"wan": {"tunnel": "t-parent"}}), Some("nwg3")),
    ];
    for (n, (body, iface)) in cases.into_iter().enumerate() {
        let mut h = H::with_clock(&format!("fv-p-ping-{n}"), 1_700_000_000).await;
        mock_pppoe0_wan(&h);
        let (pinger, mut asked) = answers(Ok(&[(JP, 15)]));
        h.pinger = pinger;
        let _fs = FetchServer::install(&mut h, |req| {
            let url = req["url"].as_str().unwrap();
            if url.contains("/vpn/v1/logicals") {
                let key = b64_key(2);
                let rows = [
                    ("CH-FREE#9", "CH", "Zurich", 5, 0, 1, "203.0.113.99", key.as_str(), 1),
                    ("JP-FREE#2", "JP", "Tokyo", 90, 0, 1, "203.0.113.20", key.as_str(), 1),
                ];
                return (200, sample_logicals_json(&rows));
            }
            cert_ok(1_701_200_000, 1_701_100_000)
        });
        let m = started_with(&h, json!([parent_tunnel("t-parent", "WARP HEL", "nativewg", true)])).await;
        let (s, v) = h.post(PING, &body).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(asked.recv().await.unwrap(), (vec![NL, JP], iface.map(str::to_owned)), "{body}");
        let want = [("JP-FREE#2", Some(15)), ("NL-FREE#1", None)];
        assert_eq!(servers(&v), want);
        assert_eq!(servers(&h.disk::<Value>()["proton"]), want);
        assert_eq!(servers(&h.get("/api/m/freevpn/state").await.1["proton"]), want);
        if n == 0 {
            let (s, v) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
            assert_eq!(s, 200, "{v}");
            assert_eq!(servers(&v), [("JP-FREE#2", Some(15)), ("CH-FREE#9", None)]);
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B83: отказ называет причину, прежние замеры целы. Мутация: без пути мерить через WAN / отказ замера считать
// молчанием серверов → красный.
#[tokio::test]
async fn proton_ping_refusals() {
    let mut unlinked = parent_tunnel("t-unlink", "WARP FRA", "nativewg", true);
    unlinked.as_object_mut().unwrap().remove("link");
    for (case, body, status, code, named) in [
        ("iface", json!({"wan": {"iface": "PPPoE7"}}), 503, "freevpn.ping_failed", "PPPoE7"),
        ("unlinked", json!({"wan": {"tunnel": "t-unlink"}}), 503, "freevpn.ping_failed", "WARP FRA"),
        ("absent", json!({"wan": {"tunnel": "t-absent"}}), 404, "freevpn.tunnel_gone", "t-absent"),
        ("down", json!({}), 503, "freevpn.ping_failed", "интерфейс не поднят"),
    ] {
        let mut h = H::with_clock(&format!("fv-p-ping-no-{case}"), 1_700_000_000).await;
        mock_pppoe0_wan(&h);
        let (pinger, mut asked) = answers(Err(NetError::InterfaceDown));
        h.pinger = pinger;
        let m = started_with(&h, json!([unlinked])).await;
        let before = h.disk::<Value>();
        let (s, v) = h.post(PING, &body).await;
        assert_eq!((s, v["code"].as_str()), (status, Some(code)), "{case}: {v}");
        assert!(v["message"].as_str().unwrap().contains(named), "{case}: {v}");
        assert_eq!(asked.try_recv().is_ok(), case == "down", "{case}");
        assert_eq!(h.disk::<Value>(), before, "{case}");
        assert_eq!(m.stop().await, exit::OK);
    }
    let h = H::with_clock("fv-p-ping-no-account", 1_700_000_000).await;
    let m = h.started().await;
    let (_, v) = h.post(PING, &json!({})).await;
    assert_eq!(v["code"], "freevpn.no_account", "{v}");
    assert_eq!(m.stop().await, exit::OK);
}

/// Сообщает, что замер брошен.
struct Dropped(mpsc::UnboundedSender<&'static str>);

impl Drop for Dropped {
    fn drop(&mut self) {
        let _ = self.0.send("брошен");
    }
}

// B83: закрыли страницу или остановили модуль — замер обрывается сразу, в файле прежнее. Мутация: вынести замер в
// отдельную задачу / не смотреть на остановку → красный (срок).
#[tokio::test]
async fn proton_ping_is_dropped_with_the_request_and_the_module() {
    for case in ["request", "module"] {
        let mut h = H::with_clock(&format!("fv-p-ping-drop-{case}"), 1_700_000_000).await;
        let (tx, mut seen) = mpsc::unbounded_channel();
        h.pinger = Arc::new(move |_, _, _| {
            let _ = tx.send("начат");
            let guard = Dropped(tx.clone());
            Box::pin(async move {
                let _guard = guard;
                std::future::pending().await
            })
        });
        let m = started_with(&h, json!([])).await;
        let before = h.disk::<Value>();
        let sock = h.send_and_hold(PING, &json!({})).await;
        assert_eq!(recv_timeout(&mut seen, "начат").await, "начат");
        if case == "request" {
            drop(sock);
            assert_eq!(recv_timeout(&mut seen, "брошен").await, "брошен");
            assert_eq!(m.stop().await, exit::OK);
        } else {
            assert_eq!(within("остановка", m.stop()).await, exit::OK);
            assert_eq!(seen.recv().await, Some("брошен"));
        }
        assert_eq!(h.disk::<Value>(), before, "{case}");
    }
}
