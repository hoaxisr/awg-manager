//! Тесты проверок связи туннеля и журнала.

use super::module_tunnels::DE;
use super::*;

pub(super) const UP: &str = "t-aaaaaa";

/// Поднятый туннель `UP`: первая проба закончилась этим итогом.
pub(super) async fn probed(cause: Option<CheckCause>) -> (Hx, Arc<FakeProbe>) {
    let p = Arc::new(FakeProbe::default());
    p.answer(Duration::ZERO, cause);
    let x = hx_with(Some(&p)).await;
    x.logged(1).await;
    (x, p)
}

impl Hx {
    /// Записей журнала стало `n`; ответ — журнал.
    pub(super) async fn logged(&self, n: usize) -> Value {
        let all = async {
            loop {
                let v = self.log("").await;
                if v["entries"].as_array().unwrap().len() >= n {
                    return v;
                }
                tokio::task::yield_now().await;
            }
        };
        let v = awgm_devkit::within("записи нет", all).await;
        assert_eq!(v["entries"].as_array().unwrap().len(), n, "{v}");
        v
    }

    async fn log(&self, query: &str) -> Value {
        let (s, v) = self.call("GET", &format!("/api/pingcheck/log{query}"), None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    /// Интерфейс `UP` опустили мимо ядра; запись остаётся включённой.
    pub(super) fn lower(&self) {
        self._f.set_iface("Wireguard2", json!({"state": "down", "summary": {"layer": {"conf": "disabled"}}, "conf-layer": "disabled"}));
        self.w.ndms.ifaces().mark_dirty();
    }

    pub(super) async fn run_check(&self, body: Value) {
        assert_eq!(self.call("POST", "/api/pingcheck/run", Some(body)).await, (StatusCode::ACCEPTED, Value::Null));
    }

    pub(super) async fn check_of(&self) -> Value {
        let (s, v) = self.call("GET", "/api/pingcheck", None).await;
        assert_eq!((s, v.as_array().unwrap().len(), v[0]["id"].as_str()), (StatusCode::OK, 1, Some(UP)), "{v}");
        v[0]["check"].clone()
    }
}

// Мутация: `after` не учтён, либо `next` — номер последней отданной записи (у пустого ответа — 0) → красный.
#[tokio::test]
async fn log_after_returns_newer_only() {
    let (x, _p) = probed(None).await;
    let first = x.log("").await;
    let next = first["next"].as_u64().unwrap();
    assert_eq!((first["entries"][0]["n"].as_u64(), &first["entries"][0]["ok"]), (Some(next), &json!(true)));
    x.run_check(json!({"id": UP})).await;
    x.logged(2).await;
    for q in [format!("?after={next}"), format!("?id={UP}&after={next}")] {
        let v = x.log(&q).await;
        assert_eq!((v["entries"].as_array().unwrap().len(), v["entries"][0]["n"].as_u64()), (1, Some(next + 1)), "{q}: {v}");
        assert_eq!(v["next"], next + 1, "{q}");
    }
    assert_eq!(x.log(&format!("?after={}", next + 1)).await, json!({"entries": [], "next": next + 1}));
    // Номер прошлого запуска ядра — журнал целиком, а `next` — уже этого.
    let v = x.log(&format!("?after={}", next + 100)).await;
    assert_eq!((v["entries"].as_array().unwrap().len(), v["next"].as_u64()), (2, Some(next + 1)));
    assert_eq!(x.log("?last=1").await["entries"].as_array().unwrap().len(), 1);
    for q in ["after=x", "last=-1"] {
        let (s, v) = x.call("GET", &format!("/api/pingcheck/log?{q}"), None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{q}");
    }
    // Чужой и негодный id журнал не трогают. Мутация: негодный — как без id → красный.
    assert_eq!(x.call("DELETE", "/api/pingcheck/log?id=t-zzzzzz", None).await.0, StatusCode::NO_CONTENT);
    assert_ne!(x.call("DELETE", "/api/pingcheck/log?id=x", None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(x.log("").await["entries"].as_array().unwrap().len(), 2);
    // Очистка нумерации не сбрасывает.
    assert_eq!(x.call("DELETE", "/api/pingcheck/log", None).await, (StatusCode::NO_CONTENT, Value::Null));
    assert_eq!(x.log("").await, json!({"entries": [], "next": next + 1}));
}

// Мутация: негодный id — как без id → красный.
#[tokio::test]
async fn log_of_unknown_id_is_empty() {
    let (x, _p) = probed(None).await;
    let next = x.log("").await["next"].clone();
    for id in ["t-bbbbbb", "BAD", ""] {
        assert_eq!(x.log(&format!("?id={id}")).await, json!({"entries": [], "next": next}), "{id}");
    }
}

// B20. Мутация: итог внеочередной пробы не засчитан → порога нет, красный.
#[tokio::test]
async fn run_is_202_and_counts_as_regular() {
    let (x, p) = probed(Some(CheckCause::SkippedPlace)).await;
    let c = x.check_of().await;
    assert_eq!((c["state"].as_str(), c["fails"].as_u64()), (Some("waiting"), Some(1)), "{c}");
    let mut tap = x.w.bus.tap();
    for (n, body) in [(2, json!({"id": UP})), (3, json!({}))] {
        x.run_check(body).await;
        x.logged(n).await;
    }
    let c = x.check_of().await;
    assert_eq!((c["state"].as_str(), c["fails"].as_u64(), p.count()), (Some("down"), Some(3), 3), "{c}");
    // Причина и время — те же, что у последней пробы.
    let failed = CoreEvent::TunnelCheck { id: UP.parse().unwrap(), state: awgm_proto::check::CheckEvent::Failed, cause: Some(CheckCause::SkippedPlace), at: c["last"]["at"].as_u64() };
    let seen = async { while *tap.recv().await.unwrap() != Event::Core(failed.clone()) {} };
    awgm_devkit::within("события нет", seen).await;
}

// B18–B20 у туннелей модулей. Мутации: список, журнал, очистка или внеочередная проба — только о туннелях ядра.
#[tokio::test]
async fn module_tunnels_share_check_endpoints() {
    let mut x = hx().await;
    x.guests();
    x.record_guest().await;
    let own = x.create("tun", json!("auto")).await;
    let (_, v) = x.call("GET", "/api/pingcheck", None).await;
    assert_eq!((&v[0]["id"], &v[1]["id"], &v[1]["check"]["state"]), (&json!(own), &json!(DE), &json!("paused")));
    let ids = |v: Value| v["entries"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    x.run_check(json!({"id": DE})).await;
    assert_eq!(ids(x.logged(1).await), [DE]);
    x.run_check(json!({})).await;
    x.logged(3).await;
    assert_eq!(ids(x.log(&format!("?id={DE}")).await), [DE, DE]);
    assert_eq!(x.call("DELETE", &format!("/api/pingcheck/log?id={DE}"), None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(ids(x.log("").await), [own]);
    assert_eq!(x.call("POST", "/api/pingcheck/run", Some(json!({"id": "x-foo:nl"}))).await.0, StatusCode::NOT_FOUND);
}

// Мутация: `check_now` без поиска записи → 202, красный.
#[tokio::test]
async fn run_unknown_tunnel_404() {
    let x = hx().await;
    let run = |b: Value| x.call("POST", "/api/pingcheck/run", Some(b));
    let (s, v) = run(json!({"id": "t-bbbbbb"})).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    let (s, v) = run(json!({"tunnel": "t-bbbbbb"})).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")));
    assert_eq!(run(json!({})).await.0, StatusCode::ACCEPTED);
}

fn streams(tap: &mut mpsc::UnboundedReceiver<Arc<Event>>) -> usize {
    std::iter::from_fn(|| tap.try_recv().ok()).filter(|e| matches!(**e, Event::Stream { .. })).count()
}

// B18. Мутация: публиковать всегда → красный.
#[tokio::test]
async fn stream_only_with_viewer() {
    let (x, _p) = probed(None).await;
    let mut tap = x.w.bus.tap();
    x.run_check(json!({})).await;
    x.logged(2).await;
    assert_eq!(streams(&mut tap), 0);
    let (mut body, mut buf) = (x.events().await, Vec::new());
    assert_eq!(frame(&mut body, &mut buf).await.0, "connected");
    x.run_check(json!({})).await;
    let (name, v) = frame(&mut body, &mut buf).await;
    let log = x.logged(3).await;
    assert_eq!((name.as_str(), &v["entry"], &v["check"]), ("pingcheck", &log["entries"][2], &x.check_of().await));
    assert_eq!(v["check"]["last"]["latencyMs"], 40);
    drop(body);
    streams(&mut tap);
    x.run_check(json!({})).await;
    x.logged(4).await;
    assert_eq!(streams(&mut tap), 0);
}

// B18: рядовая проба — кадр потока и только он. Мутация: инвалидация на каждую → красный.
#[tokio::test]
async fn stream_does_not_invalidate() {
    let (x, _p) = probed(None).await;
    let (mut body, mut buf) = (x.events().await, Vec::new());
    assert_eq!(frame(&mut body, &mut buf).await.0, "connected");
    for n in 2..5 {
        x.run_check(json!({})).await;
        x.logged(n).await;
    }
    x.t.sync().await;
    x.w.bus.publish(Event::Invalidated { resource: Key::module("end"), reason: "r".into() });
    for want in ["pingcheck", "pingcheck", "pingcheck", "resource:invalidated"] {
        let (name, v) = frame(&mut body, &mut buf).await;
        assert_eq!(name, want, "{v}");
        assert!(name == "pingcheck" || v["resource"] == "end", "{v}");
    }
}

// B21. Мутации: проба с настройками туннеля → адрес не общий; итог — в счёт → красный.
#[tokio::test]
async fn connectivity_leaves_counters() {
    let (x, p) = probed(Some(CheckCause::SkippedPlace)).await;
    let (log, check) = (x.log("").await, x.check_of().await);
    let path = format!("/api/tunnels/{UP}/test/connectivity");
    p.answer(Duration::ZERO, None);
    assert_eq!(x.call("POST", &path, None).await, (StatusCode::OK, json!({"ok": true, "latencyMs": 40})));
    assert_eq!(p.runs().iter().map(|(_, s)| s.target.clone()).collect::<Vec<_>>(), ["http://a.example", DEFAULT_URL]);
    p.answer(Duration::ZERO, Some(CheckCause::NoLink));
    assert_eq!(x.call("POST", &path, None).await, (StatusCode::OK, json!({"ok": false, "reason": "NoLink"})));
    x.t.sync().await;
    assert_eq!((x.log("").await, x.check_of().await), (log, check));
    // Проверка выключена — связность проверить можно.
    let off = json!({"check": {"enabled": false}});
    assert_eq!(x.call("PUT", &format!("/api/tunnels/{UP}"), Some(off)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(x.call("POST", &path, None).await.0, StatusCode::OK);
}

// B21. Мутация: без проверки `is_up` → 200, красный.
#[tokio::test]
async fn connectivity_needs_running_tunnel() {
    let (x, p) = probed(None).await;
    let stopped = x.create("tun", json!("auto")).await;
    let post = async |id: &str| x.call("POST", &format!("/api/tunnels/{id}/test/connectivity"), None).await;
    let (s, v) = post(&stopped).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::CONFLICT, Some("tunnel_not_running")), "{v}");
    let (s, v) = post("t-bbbbbb").await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{v}");
    // Включён, но интерфейс опустили.
    x.lower();
    assert_eq!(post(UP).await.0, StatusCode::CONFLICT);
    assert_eq!(p.count(), 1);
}

// Мутация: пути проверки — `Open` в `guard::class` → 200, красный.
#[tokio::test]
async fn pingcheck_routes_guarded() {
    let (x, p) = probed(None).await;
    let test = format!("/api/tunnels/{UP}/test/connectivity");
    for (m, path) in [
        ("GET", "/api/pingcheck"),
        ("GET", "/api/pingcheck/log"),
        ("DELETE", "/api/pingcheck/log"),
        ("POST", "/api/pingcheck/run"),
        ("POST", test.as_str()),
    ] {
        assert_eq!(x.admitted(m, path, ("x-none", "1")).await.status(), StatusCode::UNAUTHORIZED, "{m} {path}");
    }
    assert_eq!((x.logged(1).await["entries"][0]["ok"].clone(), p.count()), (json!(true), 1));
    assert_eq!(x.admitted("GET", "/api/pingcheck", ("cookie", &x.login())).await.status(), StatusCode::OK);
}
