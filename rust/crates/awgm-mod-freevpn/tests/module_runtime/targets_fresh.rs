//! Список интерфейсов для открытой страницы (R124).

use super::*;

// `?fresh=true` просит у ядра новый список. Мутации: `fresh` не передавать; просить всегда → красный.
#[tokio::test]
async fn freevpn_targets_fresh_asks_the_router_anew() {
    let h = H::new("fv-fresh").await;
    h.seed(&ModuleData { account: Some(sample_acct("fresh-prim", "tok-fresh", [93u8; 32])), ..ModuleData::default() });
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    let list = json!([{"id": "PPPoE0", "type": "PPPoE", "description": "Провайдер", "state": "up", "linkUp": true,
                       "conf": "running", "address": "198.51.100.7", "kernel": "ppp0"}]);
    h.fake.rule("GET", "/ndms/interfaces", 200, list);
    let asked = |from: usize| -> Vec<String> {
        let all = h.fake.requests().into_iter().skip(from);
        all.filter(|r| r.path == "/ndms/interfaces").map(|r| r.query).collect()
    };
    for (path, query) in [("/api/m/freevpn/targets", ""), ("/api/m/freevpn/targets?fresh=true", "fresh=true")] {
        let from = h.fake.requests().len();
        let (s, v) = h.get(path).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(asked(from), [query], "{path}");
        assert!(v.to_string().contains("Провайдер"), "{v}");
    }
    assert_eq!(m.stop().await, exit::OK);
}
