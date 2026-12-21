//! HTTP API ядра (ADR-0008): успех — голое тело, ошибка — `{"code","message"}`. Туннели —
//! только через `Tunnels`; секретов (`privateKey`, `presharedKey`) в ответах нет (Р2):
//! структуры ответа их полей не имеют.

use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::tunnel as proto;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::de::DeserializeOwned;

use crate::tunnel::observe::State as TunnelState;
use crate::tunnel::record::{RecordError, TunnelCreate, TunnelEdit, TunnelId};
use crate::tunnel::supervisor::{TunnelError, TunnelView, Tunnels};

pub fn router(t: Tunnels) -> Router {
    Router::new()
        .route("/api/health", get(|| async { Json(serde_json::json!({ "version": crate::VERSION })) }))
        .route("/api/tunnels", get(list).post(create))
        .route("/api/tunnels/{id}", get(view).put(edit).delete(delete))
        .route("/api/tunnels/{id}/start", post(start))
        .route("/api/tunnels/{id}/stop", post(stop))
        .route("/api/kmod", get(|State(t): State<Tunnels>| async move { Json(t.kmod()) }))
        .route("/api/kmod/reload", post(kmod_reload))
        .fallback(|| async { ApiError::new(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async {
            ApiError::new(Code::MethodNotAllowed, "метод не поддерживается")
        })
        .with_state(t)
}

/// Ошибка API (ADR-0008): статус выводится из кода контракта.
#[derive(Debug)]
pub(crate) struct ApiError {
    code: Code,
    message: String,
    details: Option<serde_json::Value>,
}

impl ApiError {
    pub(crate) fn new(code: Code, message: impl Into<String>) -> ApiError {
        ApiError { code, message: message.into(), details: None }
    }

    pub(crate) fn with_details(mut self, details: serde_json::Value) -> ApiError {
        self.details = Some(details);
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // Статусы таблицы `Code::status` — все из стандартного диапазона 100..=999.
        let status = StatusCode::from_u16(self.code.status()).expect("status of Code is valid");
        let mut body = ErrorBody::new(self.code, self.message);
        body.details = self.details;
        (status, Json(body)).into_response()
    }
}

impl From<TunnelError> for ApiError {
    fn from(e: TunnelError) -> ApiError {
        let code = match &e {
            TunnelError::Record(RecordError::NotFound(_)) => Code::NotFound,
            TunnelError::Record(RecordError::NotOwned(_)) => Code::NotOwned,
            TunnelError::Record(RecordError::Exists(_) | RecordError::HasChildren { .. }) => Code::Conflict,
            TunnelError::Record(RecordError::UnknownParent(_) | RecordError::Cycle(_) | RecordError::Invalid(_)) => Code::InvalidBody,
            TunnelError::Store(_) => Code::Internal,
            TunnelError::Failed(_) | TunnelError::Closed => Code::Unavailable,
        };
        ApiError::new(code, e.to_string())
    }
}

/// Тело разбирается здесь, а не экстрактором `Json`: отказ — в формате ADR-0008, с текстом
/// serde (у неизвестного поля — его имя), и без требования `Content-Type`.
pub(crate) fn body<T: DeserializeOwned>(b: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(b).map_err(|e| ApiError::new(Code::InvalidBody, e.to_string()))
}

/// Негодный id — такого туннеля нет.
pub(crate) fn id(s: &str) -> Result<TunnelId, ApiError> {
    s.parse().map_err(|_| ApiError::new(Code::NotFound, format!("туннеля {s} нет")))
}

pub(crate) fn out(v: &TunnelView) -> proto::Tunnel {
    let (t, o) = (&v.tunnel, &v.observed);
    let (i, p) = (t.interface(), t.peer());
    let (state, reason) = match &o.state {
        TunnelState::Stopped => (proto::TunnelState::Stopped, None),
        TunnelState::Starting => (proto::TunnelState::Starting, None),
        TunnelState::Running => (proto::TunnelState::Running, None),
        TunnelState::External => (proto::TunnelState::External, None),
        TunnelState::Error(r) => (proto::TunnelState::Error, Some(r.to_string())),
    };
    proto::Tunnel {
        id: v.id.clone(),
        name: t.name().to_owned(),
        enabled: t.enabled(),
        backend: t.backend(),
        default_route: t.default_route(),
        wan: t.wan().clone(),
        interface: proto::TunnelInterface {
            addresses: i.addresses.clone(),
            mtu: i.mtu,
            dns: i.dns.clone(),
            awg: i.awg.clone(),
        },
        peer: proto::TunnelPeer {
            public_key: p.public_key.clone(),
            endpoint: p.endpoint.clone(),
            allowed_ips: p.allowed_ips.clone(),
            persistent_keepalive: p.persistent_keepalive.clone(),
        },
        link: t.link().map(|l| proto::TunnelLink { ndms: l.ndms().to_owned(), kernel: l.kernel().to_owned() }),
        state,
        reason,
        active_wan: o.active_wan.clone(),
        endpoint: o.endpoint,
        handshake: o.handshake,
        rx: o.rx,
        tx: o.tx,
        stale: o.stale,
        created_by: t.created_by().cloned(),
    }
}

async fn list(State(t): State<Tunnels>) -> Response {
    let views = t.list().await;
    Json(views.iter().map(out).collect::<Vec<_>>()).into_response()
}

async fn view(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<Response, ApiError> {
    let id = id(&s)?;
    let v = t.view(&id).await.ok_or(ApiError::from(TunnelError::Record(RecordError::NotFound(id))))?;
    Ok(Json(out(&v)).into_response())
}

async fn create(State(t): State<Tunnels>, b: Bytes) -> Result<Response, ApiError> {
    let c: TunnelCreate = body(&b)?;
    let id = t.create(c).await?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response())
}

async fn edit(State(t): State<Tunnels>, Path(s): Path<String>, b: Bytes) -> Result<StatusCode, ApiError> {
    let id = id(&s)?;
    let e: TunnelEdit = body(&b)?;
    t.edit(&id, e).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.delete(&id(&s)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Намерение — только через `set_enabled` (единственный писатель `intent_rev`).
async fn start(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.set_enabled(&id(&s)?, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.set_enabled(&id(&s)?, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn kmod_reload(State(t): State<Tunnels>) -> Result<StatusCode, ApiError> {
    t.kmod_reload().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::sync::mpsc;
    use tower::ServiceExt;

    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::testutil::{FakeNdms, TmpDir};
    use crate::tunnel::observe::{Observed, State as St};
    use crate::tunnel::world::{World, test_world};
    use crate::tunnel::{conf, supervisor};

    const KN1810: &str = include_str!("ndms/testdata/show_interface_kn1810.json");
    const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const PSK: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";
    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    struct Hx {
        _f: FakeNdms,
        d: TmpDir,
        w: World,
        t: Tunnels,
        app: Router,
        _hooks: mpsc::Sender<Hook>,
    }

    async fn hx() -> Hx {
        let f = FakeNdms::start(KN1810).await;
        let d = TmpDir::new("http");
        let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let rand = Box::new(std::fs::File::open("/dev/urandom").unwrap());
        let t = supervisor::spawn(w.clone(), rx, rand, || 1);
        Hx { _f: f, d, w, t: t.clone(), app: router(t), _hooks: hooks }
    }

    fn create_body(name: &str, wan: Value) -> Value {
        json!({
            "name": name, "backend": "kernel", "defaultRoute": false, "wan": wan,
            "interface": {"privateKey": PRIV, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
                "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0,
                        "h1": "", "h2": "", "h3": "", "h4": ""}},
            "peer": {"publicKey": KEY, "presharedKey": PSK, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}
        })
    }

    impl Hx {
        /// Статус и тело как текст.
        async fn raw(&self, method: &str, path: &str, body: &str) -> (StatusCode, String) {
            let req = Request::builder().method(method).uri(path).body(Body::from(body.to_owned())).unwrap();
            let resp = self.app.clone().oneshot(req).await.unwrap();
            let status = resp.status();
            let b = resp.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8(b.to_vec()).unwrap())
        }

        async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
            let (s, text) = self.raw(method, path, &body.map(|b| b.to_string()).unwrap_or_default()).await;
            (s, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap() })
        }

        async fn create(&self, name: &str, wan: Value) -> String {
            let (s, v) = self.call("POST", "/api/tunnels", Some(create_body(name, wan))).await;
            assert_eq!(s, StatusCode::CREATED, "{v}");
            v["id"].as_str().unwrap().to_owned()
        }

        fn disk(&self) -> Value {
            serde_json::from_slice(&std::fs::read(self.d.join("core.json")).unwrap()).unwrap()
        }
    }

    #[tokio::test]
    async fn health_returns_version() {
        let x = hx().await;
        let (s, v) = x.call("GET", "/api/health", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["version"], crate::VERSION);
    }

    #[tokio::test]
    async fn http_tunnels_crud_roundtrip() {
        let x = hx().await;
        let id = x.create("tun", json!("auto")).await;
        let path = format!("/api/tunnels/{id}");
        let (s, v) = x.call("GET", &path, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!((v["id"].as_str(), v["state"].as_str(), v["enabled"].as_bool()), (Some(&*id), Some("stopped"), Some(false)));
        assert_eq!(v["link"], Value::Null);
        let (s, list) = x.call("GET", "/api/tunnels", None).await;
        assert_eq!((s, list.as_array().map(Vec::len)), (StatusCode::OK, Some(1)));
        let (s, _) = x.call("PUT", &path, Some(json!({"name": "renamed"}))).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(x.call("GET", &path, None).await.1["name"], "renamed");
        let (s, _) = x.call("DELETE", &path, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, v) = x.call("GET", &path, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(v["code"], "not_found");
        assert!(v["message"].as_str().is_some_and(|m| !m.is_empty()), "{v}");
    }

    // Р2. Мутация: поле `privateKey` в `proto::TunnelInterface` (или `presharedKey` в `TunnelPeer`) →
    // ключ в теле, красный.
    #[tokio::test]
    async fn http_tunnels_secrets_never_returned() {
        let x = hx().await;
        let id = x.create("tun", json!("auto")).await;
        for path in ["/api/tunnels".to_owned(), format!("/api/tunnels/{id}")] {
            let (s, text) = x.raw("GET", &path, "").await;
            assert_eq!(s, StatusCode::OK);
            assert!(text.contains(KEY), "публичный ключ должен быть в ответе: {text}");
            for secret in [PRIV, PSK, "privateKey", "presharedKey"] {
                assert!(!text.contains(secret), "{secret} в ответе {path}: {text}");
            }
        }
    }

    // Р21. Мутация: `private_key` правки без поля → пустая строка (а не `None`) — отказ
    // проверки или пустой ключ в старте; `preshared_key` без поля → снятие. Красный.
    #[tokio::test]
    async fn http_r21_put_without_secrets_accepted() {
        let x = hx().await;
        let id = x.create("tun", json!("auto")).await;
        let path = format!("/api/tunnels/{id}");
        let v = x.call("GET", &path, None).await.1;
        let mut put = json!({});
        for k in ["name", "defaultRoute", "wan", "interface", "peer"] {
            put[k] = v[k].clone();
        }
        put["interface"]["mtu"] = json!(1380);
        let (s, e) = x.call("PUT", &path, Some(put)).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{e}");
        let tid: TunnelId = id.parse().unwrap();
        let t = x.w.store.get().tunnels.get(&tid).unwrap().clone();
        assert_eq!(t.interface().mtu, 1380);
        assert_eq!(t.peer().preshared_key.as_deref(), Some(PSK));
        // Следующий запуск шлёт в ядро ровно этот текст (`awg setconf`, задача 10).
        let sent = conf::setconf(&t, None);
        assert!(sent.contains(&format!("PrivateKey = {PRIV}")), "{sent}");
        assert!(sent.contains(&format!("PresharedKey = {PSK}")), "{sent}");
    }

    #[tokio::test]
    async fn http_tunnels_error_shape_and_status() {
        let x = hx().await;
        let (s, v) = x.raw("POST", "/api/tunnels", "{oops").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let v: Value = serde_json::from_str(&v).unwrap();
        assert_eq!(v["code"], "invalid_body");
        let mut bad = create_body("tun", json!("auto"));
        bad["color"] = json!("red");
        let (s, v) = x.call("POST", "/api/tunnels", Some(bad)).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")));
        assert!(v["message"].as_str().unwrap().contains("color"), "{v}");
        // Значение негодно (mtu) — тот же код.
        let mut bad = create_body("tun", json!("auto"));
        bad["interface"]["mtu"] = json!(100);
        let (s, v) = x.call("POST", "/api/tunnels", Some(bad)).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{v}");
        // Неизвестное поле правки — тоже с именем.
        let parent = x.create("parent", json!("auto")).await;
        let (s, v) = x.call("PUT", &format!("/api/tunnels/{parent}"), Some(json!({"nmae": "x"}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v["message"].as_str().unwrap().contains("nmae"), "{v}");
        x.create("child", json!({"tunnel": parent})).await;
        let (s, v) = x.call("DELETE", &format!("/api/tunnels/{parent}"), None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::CONFLICT, Some("conflict")), "{v}");
        // Негодный id — 404, как отсутствующий.
        let (s, v) = x.call("POST", "/api/tunnels/../start", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
        let (s, v) = x.call("POST", "/api/tunnels/t-zzzzzz/start", None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    }

    // Задача 8а: пользователь правит и удаляет и модульный туннель; правка создателя не
    // трогает. Мутация: правка пересобирает запись без `created_by` → красный.
    #[tokio::test]
    async fn http_user_edit_keeps_creator() {
        let x = hx().await;
        let c: TunnelCreate = serde_json::from_value(create_body("mod", json!("auto"))).unwrap();
        let hello = "hello".parse().unwrap();
        let id = x.t.create_by(&crate::grant::granted(), &hello, c).await.unwrap().to_string();
        let path = format!("/api/tunnels/{id}");
        let (s, v) = x.call("PUT", &path, Some(json!({"name": "renamed"}))).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        let disk = x.disk();
        assert_eq!(disk["tunnels"][&id]["name"], "renamed");
        assert_eq!(disk["tunnels"][&id]["createdBy"], "hello");
        let (s, v) = x.call("DELETE", &path, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert!(x.disk()["tunnels"].get(&id).is_none());
    }

    #[tokio::test]
    async fn http_tunnels_start_writes_intent() {
        let x = hx().await;
        let id = x.create("tun", json!("auto")).await;
        assert_eq!(x.disk()["tunnels"][&id]["enabled"], false);
        let (s, _) = x.call("POST", &format!("/api/tunnels/{id}/start"), None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(x.disk()["tunnels"][&id]["enabled"], true);
        let (s, _) = x.call("POST", &format!("/api/tunnels/{id}/stop"), None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(x.disk()["tunnels"][&id]["enabled"], false);
    }

    #[tokio::test]
    async fn http_state_external_serialized() {
        let x = hx().await;
        let id: TunnelId = x.create("tun", json!("auto")).await.parse().unwrap();
        let tunnel = x.w.store.get().tunnels.get(&id).unwrap().clone();
        let observed =
            Observed { state: St::External, active_wan: None, endpoint: None, handshake: None, rx: 0, tx: 0, stale: true };
        let v = serde_json::to_value(out(&TunnelView { id, tunnel, observed })).unwrap();
        assert_eq!((v["state"].as_str(), v["stale"].as_bool()), (Some("external"), Some(true)));
        assert!(v.get("reason").is_none(), "{v}");
    }

    #[tokio::test]
    async fn http_unknown_api_path_is_json_404() {
        let x = hx().await;
        let (s, v) = x.call("GET", "/api/nope", None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    }

    // ADR-0008: и 405 — в едином формате. Мутация: без `method_not_allowed_fallback` →
    // пустое тело, красный.
    #[tokio::test]
    async fn http_wrong_method_is_json_405() {
        let x = hx().await;
        let (s, text) = x.raw("PATCH", "/api/tunnels", "").await;
        assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
        let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text:?}"));
        assert_eq!(v["code"], "method_not_allowed");
    }

    #[tokio::test]
    async fn http_kmod_status() {
        let x = hx().await;
        let (s, v) = x.call("GET", "/api/kmod", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["loaded"], true, "{v}");
        assert_eq!(v["restartNeeded"], false, "{v}");
    }
}
