//! Список интерфейсов для открытой страницы (R124).

use super::*;

// `?fresh=true` просит у ядра новый список; не вышел — подключения остаются по известному. Мутации: `fresh` не
// передавать; просить всегда; без отката на известный → красный.
#[tokio::test]
async fn freevpn_targets_fresh_asks_the_router_anew() {
    let h = H::new("fv-fresh").await;
    h.seed(&ModuleData { account: Some(sample_acct("fresh-prim", "tok-fresh", [93u8; 32])), ..ModuleData::default() });
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    let list = json!([{"id": "PPPoE0", "type": "PPPoE", "description": "Провайдер", "state": "up", "linkUp": true,
                       "conf": "running", "address": "198.51.100.7", "kernel": "ppp0"}]);
    let fake = h.fake.clone();
    let busy = Arc::new(AtomicBool::new(false));
    let refuse = busy.clone();
    h.fake.on("GET", "/ndms/interfaces", move |r| {
        let failed = r.query == "fresh=true" && refuse.load(Ordering::SeqCst);
        let (status, body) = if failed { (504, json!({"code": "ndms_timeout", "message": "занят"})) } else { (200, list.clone()) };
        fake.rule("GET", "/ndms/interfaces", status, body);
    });
    let asked = |from: usize| -> Vec<String> {
        let all = h.fake.requests().into_iter().skip(from);
        all.filter(|r| r.path == "/ndms/interfaces").map(|r| r.query).collect()
    };
    for (path, fails, queries) in [
        ("/api/m/freevpn/targets", false, vec![""]),
        ("/api/m/freevpn/targets?fresh=true", false, vec!["fresh=true"]),
        ("/api/m/freevpn/targets?fresh=true", true, vec!["fresh=true", ""]),
    ] {
        busy.store(fails, Ordering::SeqCst);
        let from = h.fake.requests().len();
        let (s, v) = h.get(path).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(asked(from), queries, "{path}");
        assert!(v.to_string().contains("Провайдер"), "{v}");
    }
    assert_eq!(m.stop().await, exit::OK);
}
