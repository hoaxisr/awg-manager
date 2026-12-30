//! Путь запросов к Proton: свой, отдельный от Cloudflare (B72).

use super::*;

const CONNECT: &str = "/api/m/freevpn/proton/connect";
const IMPORT: &str = "/api/m/freevpn/proton/import";

fn route(ifname: &str) -> FetchRoute {
    FetchRoute::new(ifname, &["1.1.1.1".to_owned()]).unwrap()
}

/// Пути запросов, ушедших с прошлого вызова: имя интерфейса, `null` — основное подключение.
fn paths(fs: &FetchServer, seen: &mut usize) -> BTreeSet<String> {
    let calls = fs.calls();
    let new = calls[*seen..].iter().map(|c| c["interface"].as_str().unwrap_or("null").to_owned()).collect();
    *seen = calls.len();
    new
}

/// Сохранённые пути: Proton и Cloudflare.
fn saved(h: &H) -> (Option<FetchRoute>, Option<FetchRoute>) {
    let config = h.disk::<ModuleData>().config;
    (config.proton_api_route, config.warp_api_route)
}

fn one(name: &str) -> BTreeSet<String> {
    BTreeSet::from([name.to_owned()])
}

// B72: вход идёт названным путём и сохраняет его с учётной записью; при отказе настройка прежняя, а путь
// Cloudflare не читается и не меняется. Мутации: читать `warpApiRoute`; сохранять путь до запроса; не
// сохранять; `null` считать «не прислано» → красный.
#[tokio::test]
async fn login_saves_its_route_only_on_success() {
    let mut h = H::with_clock("fv-p-route-login", 1_700_000_000).await;
    let mut data = ModuleData::default();
    data.config.warp_api_route = Some(route("opkgtun9"));
    h.seed(&data);
    // 0 — вход закрыт, 1 — нет списка серверов, 2 — работает всё.
    let mode = Arc::new(AtomicUsize::new(0));
    let mode_in = mode.clone();
    let k1 = b64_key(1);
    let fs = FetchServer::install(&mut h, move |req| {
        let mode = mode_in.load(Ordering::SeqCst);
        if mode == 0 || (mode == 1 && req["url"].as_str().unwrap().contains("/logicals")) {
            return api_fail(503, 503, "down");
        }
        guest_nl_api(req, ("u", "a", "r"), 10, &k1, || cert_ok(1_700_604_800, 1_700_518_400))
    });
    let m = h.started().await;
    let (warp, mut seen) = (Some(route("opkgtun9")), 0);

    let via_eth3 = json!({"protonApiRoute": {"ifname": "eth3", "dns": ["1.1.1.1"]}});
    assert_eq!(h.post(CONNECT, &via_eth3).await.0, 502);
    assert_eq!(paths(&fs, &mut seen), one("eth3"));
    assert_eq!(saved(&h), (None, warp.clone()), "отказ входа настройку не меняет");

    mode.store(2, Ordering::SeqCst);
    assert_eq!(h.post(CONNECT, &json!({})).await.0, 200);
    assert_eq!(paths(&fs, &mut seen), one("null"), "путь Cloudflare — не для Proton");

    // Ключ уже выдан, не пришёл только список: учётная запись сохранена, путь — вместе с ней.
    mode.store(1, Ordering::SeqCst);
    assert_eq!(h.post(CONNECT, &via_eth3).await.0, 502);
    assert_eq!(saved(&h), (Some(route("eth3")), warp.clone()));
    let _ = h.wait_worker_idle().await;
    paths(&fs, &mut seen);

    mode.store(2, Ordering::SeqCst);
    assert_eq!(h.post(CONNECT, &json!({})).await.0, 200);
    assert_eq!(paths(&fs, &mut seen), one("eth3"), "без поля — сохранённый путь");
    assert_eq!(h.post(CONNECT, &json!({"protonApiRoute": null})).await.0, 200);
    assert_eq!(paths(&fs, &mut seen), one("null"));
    assert_eq!(saved(&h), (None, warp));

    for (body, code) in [
        (json!({"protonApiRoute": {"ifname": "eth3", "dns": []}}), "invalid_body"),
        (json!({"protonApiRoute": null, "ifname": "eth3", "dns": ["1.1.1.1"]}), "freevpn.invalid_input"),
    ] {
        let (status, v) = h.post(CONNECT, &body).await;
        assert_eq!((status, v["code"].as_str()), (400, Some(code)), "{v}");
    }
    assert!(paths(&fs, &mut seen).is_empty());
    assert_eq!(m.stop().await, exit::OK);
}

// B73: импорт сам в сеть не ходит, но путь для замены ключа сохраняет так же. Мутации: не сохранять;
// сохранять до разбора файлов → красный.
#[tokio::test]
async fn import_saves_its_route_only_on_success() {
    let h = H::with_clock("fv-p-route-import", 1_700_000_000).await;
    let m = h.started().await;
    let good = proton_conf(7, "203.0.113.55:51820", &b64_key(5));
    let to = json!({"ifname": "eth3", "dns": ["1.1.1.1"]});
    let (status, v) = h.post(IMPORT, &json!({"confs": ["мусор"], "protonApiRoute": to})).await;
    assert_eq!(status, 400, "{v}");
    let (_, state) = h.get("/api/m/freevpn/state").await;
    assert!(state["config"].get("protonApiRoute").is_none(), "{state}");

    let (status, v) = h.post(IMPORT, &json!({"confs": [good], "protonApiRoute": to})).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(saved(&h).0, Some(route("eth3")));
    let (status, _) = h.post(IMPORT, &json!({"confs": [good]})).await;
    assert_eq!((status, saved(&h).0), (200, Some(route("eth3"))), "без поля путь прежний");
    let (_, state) = h.get("/api/m/freevpn/state").await;
    assert_eq!(state["config"]["protonApiRoute"], to);
    assert_eq!(m.stop().await, exit::OK);
}
