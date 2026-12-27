//! Ядро с паузой на чтении и создании.

use super::*;

struct PausedCoreState {
    tunnels: Value,
    post_tunnels: (u16, Value),
    last_post_body: Option<Value>,
    gate_get: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    gate_post: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    events_tx: mpsc::UnboundedSender<Value>,
}

#[derive(Clone)]
pub(super) struct PausedCore(Arc<std::sync::Mutex<PausedCoreState>>);

impl PausedCore {
    pub(super) async fn start(sock: &Path) -> (Self, mpsc::UnboundedReceiver<Value>) {
        let _ = std::fs::remove_file(sock);
        let listener = tokio::net::UnixListener::bind(sock).expect("bind paused core");
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let state = PausedCore(Arc::new(std::sync::Mutex::new(PausedCoreState {
            tunnels: json!([]),
            post_tunnels: (201, json!({"id": "t-gwlate"})),
            last_post_body: None,
            gate_get: None,
            gate_post: None,
            events_tx,
        })));
        let srv = state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let srv = srv.clone();
                let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let srv = srv.clone();
                    async move {
                        let method = req.method().as_str().to_owned();
                        let path = req.uri().path().to_owned();
                        let raw = req.into_body().collect().await.unwrap().to_bytes();
                        let body: Value = if raw.is_empty() {
                            Value::Null
                        } else {
                            serde_json::from_slice(&raw).unwrap_or(Value::Null)
                        };
                        if method == "POST" && path == "/events" {
                            let tx = srv.0.lock().unwrap().events_tx.clone();
                            let _ = tx.send(body);
                            return Ok::<_, std::convert::Infallible>(
                                hyper::Response::builder()
                                    .status(204)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            );
                        }
                        if method == "GET" && path == "/tunnels" {
                            let gate = srv.0.lock().unwrap().gate_get.take();
                            if let Some((entered_tx, release_rx)) = gate {
                                let _ = entered_tx.send(());
                                let _ = release_rx.await;
                            }
                            let payload = srv.0.lock().unwrap().tunnels.clone();
                            return Ok(hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(payload.to_string())))
                                .unwrap());
                        }
                        if method == "POST" && path == "/tunnels" {
                            srv.0.lock().unwrap().last_post_body = Some(body);
                            let gate = srv.0.lock().unwrap().gate_post.take();
                            if let Some((entered_tx, release_rx)) = gate {
                                let _ = entered_tx.send(());
                                let _ = release_rx.await;
                            }
                            let (status, payload) = {
                                let mut srv = srv.0.lock().unwrap();
                                let (status, payload) = srv.post_tunnels.clone();
                                if status == 201 {
                                    let body = srv.last_post_body.clone().unwrap();
                                    let t = connected_tunnel(payload["id"].as_str().unwrap(), &body);
                                    srv.tunnels.as_array_mut().unwrap().push(t);
                                }
                                (status, payload)
                            };
                            return Ok(hyper::Response::builder()
                                .status(status)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(payload.to_string())))
                                .unwrap());
                        }
                        if method == "GET" && path == "/ndms/interfaces" {
                            return Ok(hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from("[]")))
                                .unwrap());
                        }
                        if method == "GET" && path == "/ndms/rci/show/ip/route" {
                            return Ok(hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from("[]")))
                                .unwrap());
                        }
                        Ok(hyper::Response::builder()
                            .status(404)
                            .header("content-type", "application/json")
                            .body(Full::new(Bytes::from(r#"{"code":"not_found","message":"nf"}"#)))
                            .unwrap())
                    }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc),
                );
            }
        });
        (state, events_rx)
    }

    pub(super) fn set_tunnels(&self, tunnels: Value) {
        self.0.lock().unwrap().tunnels = tunnels;
    }

    pub(super) fn set_post_tunnels(&self, status: u16, body: Value) {
        self.0.lock().unwrap().post_tunnels = (status, body);
    }

    pub(super) fn last_post_body(&self) -> Option<Value> {
        self.0.lock().unwrap().last_post_body.clone()
    }

    pub(super) fn pause_next_get_tunnels(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        self.0.lock().unwrap().gate_get = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    pub(super) fn pause_next_post_tunnels(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        self.0.lock().unwrap().gate_post = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }
}

/// Туннель, созданный телом `body` и уже соединившийся со своим сервером.
/// Туннель из ответа ядра; проверка пройдена.
pub(super) fn core_tunnel() -> Value {
    let mut t: Value =
        serde_json::from_str(include_str!("../../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["check"]["state"] = json!("ok");
    t["check"]["settings"]["excludeColos"] = json!(["DME", "LED"]);
    t
}

pub(super) fn connected_tunnel(id: &str, body: &Value) -> Value {
    let mut t: Value = core_tunnel();
    t["id"] = json!(id);
    t["createdBy"] = json!("freevpn");
    t["name"] = body["name"].clone();
    t["peer"]["endpoint"] = body["peer"]["endpoint"].clone();
    t["endpoint"] = body["peer"]["endpoint"].clone();
    t
}
