//! SSE синхронизации списков.

use super::*;

async fn next_bytes(
    body: &mut Body,
    buf: &mut Vec<u8>,
    marker: &[u8],
) -> Vec<u8> {
    loop {
        if let Some(pos) = buf.windows(marker.len()).position(|w| w == marker) {
            let frame: Vec<u8> = buf.drain(..pos + marker.len()).collect();
            return frame;
        }
        let frame = body
            .frame()
            .await
            .expect("поток оборвался до кадра")
            .expect("кадр тела")
            .into_data()
            .expect("кадр данных");
        buf.extend_from_slice(&frame);
    }
}

struct SseStream {
    step: u8,
    go: oneshot::Receiver<()>,
    closed: Option<oneshot::Sender<()>>,
}

impl Stream for SseStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.step {
            0 => {
                self.step = 1;
                Poll::Ready(Some(Ok(Bytes::from_static(
                    b"event: progress\ndata: {\"n\":1}\n\n",
                ))))
            }
            1 => {
                match Pin::new(&mut self.go).poll(cx) {
                    Poll::Ready(_) => {
                        self.step = 2;
                        Poll::Ready(Some(Ok(Bytes::from_static(
                            b"event: done\ndata: {\"n\":2}\n\n",
                        ))))
                    }
                    Poll::Pending => Poll::Pending,
                }
            }
            _ => Poll::Ready(None),
        }
    }
}

impl Drop for SseStream {
    fn drop(&mut self) {
        if let Some(tx) = self.closed.take() {
            let _ = tx.send(());
        }
    }
}

struct SseFixture {
    x: Fx,
    go: Option<oneshot::Sender<()>>,
    closed: oneshot::Receiver<()>,
}

async fn sse_fixture(name: &str) -> SseFixture {
    let (go_tx, go_rx) = oneshot::channel();
    let (closed_tx, closed_rx) = oneshot::channel();
    let slot = Arc::new(Mutex::new(Some((go_rx, closed_tx))));
    let dir = TmpDir::new(name);
    let (sock, hits) = start_fircd(&dir, move |_| {
        let (go, closed) = slot.lock().unwrap().take().expect("один SSE-запрос");
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(SseStream {
                step: 0,
                go,
                closed: Some(closed),
            }))
            .expect("SSE-ответ")
    })
    .await;
    let fake = FakeCore::start(&dir.join("core.sock")).await;
    let core = Core::new(dir.join("core.sock"), "firc".parse().expect("имя модуля"));
    SseFixture {
        x: Fx { _dir: dir, sock, hits, core, fake },
        go: Some(go_tx),
        closed: closed_rx,
    }
}

#[tokio::test]
async fn b20_sse_requires_viewer_and_streams_chunks() {
    let mut f = sse_fixture("sse").await;
    let proxy = Proxy::new(f.x.sock.clone());
    let uri = "/api/m/firc/v1/groups/g1/sync/events";

    let resp = proxy.handle(request("GET", uri, &[], ""), &f.x.core).await;
    let (status, _, value) = read_json(resp).await;
    assert_eq!(
        (status, value["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("firc.viewer_required"))
    );
    assert!(f.x.hits.lock().unwrap().is_empty(), "без зрителя сокет не открыт");

    proxy.set_viewers(true);
    assert!(proxy.viewers());
    let resp = proxy.handle(request("GET", uri, &[], ""), &f.x.core).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get(header::CONTENT_TYPE).unwrap(), "text/event-stream");
    let (_, mut body) = resp.into_parts();
    let mut buf = Vec::new();
    assert_eq!(
        next_bytes(&mut body, &mut buf, b"\n\n").await,
        b"event: progress\ndata: {\"n\":1}\n\n"
    );
    // Второй кадр ещё не отправлен — поток не буферизует ответ целиком.
    f.go.take().unwrap().send(()).unwrap();
    assert_eq!(
        next_bytes(&mut body, &mut buf, b"\n\n").await,
        b"event: done\ndata: {\"n\":2}\n\n"
    );
    assert!(body.collect().await.unwrap().to_bytes().is_empty());
    let hits = f.x.hits.lock().unwrap().clone();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "/api/v1/groups/g1/sync/events");
    assert_eq!(hits[0].method, "GET");
}

#[tokio::test]
async fn b20_viewer_loss_and_client_drop_close_upstream_sse() {
    // Зритель исчез — поток закрывается, соединение с fircd рвётся.
    let f = sse_fixture("sse-viewer").await;
    let proxy = Proxy::new(f.x.sock.clone());
    proxy.set_viewers(true);
    let resp = proxy
        .handle(request("GET", "/api/m/firc/v1/groups/g1/sync/events", &[], ""), &f.x.core)
        .await;
    let (_, mut body) = resp.into_parts();
    let mut buf = Vec::new();
    next_bytes(&mut body, &mut buf, b"\n\n").await;
    proxy.set_viewers(false);
    let rest = body.collect().await.unwrap().to_bytes();
    assert!(rest.is_empty(), "{rest:?}");
    f.closed.await.unwrap();

    // Клиент оборвал ответ — задача прокси закрывает поток к fircd.
    let f = sse_fixture("sse-client").await;
    let proxy = Proxy::new(f.x.sock.clone());
    proxy.set_viewers(true);
    let resp = proxy
        .handle(request("GET", "/api/m/firc/v1/groups/g1/sync/events", &[], ""), &f.x.core)
        .await;
    let (_, mut body) = resp.into_parts();
    let mut buf = Vec::new();
    next_bytes(&mut body, &mut buf, b"\n\n").await;
    drop(body);
    f.closed.await.unwrap();
}

/// Один кадр, дальше тишина; `0` — кадр забран.
struct OneFrame(Option<oneshot::Sender<()>>);

impl Stream for OneFrame {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let Some(taken) = self.0.take() else { return Poll::Pending };
        let _ = taken.send(());
        Poll::Ready(Some(Ok(Bytes::from_static(b"next"))))
    }
}

// B20: клиент не читает, отправка стоит — уход зрителя всё равно закрывает поток.
// Мутация: зритель проверяется только между кадрами → тест не кончается.
#[tokio::test]
async fn b20_viewer_loss_closes_stream_of_stalled_client() {
    let (tx, mut rx) = mpsc::channel(1);
    tx.try_send(Ok(Bytes::from_static(b"stalled"))).unwrap();
    let (viewers, viewer) = watch::channel(true);
    let (taken_tx, taken) = oneshot::channel();
    let task = tokio::spawn(forward_stream(Body::from_stream(OneFrame(Some(taken_tx))), tx, viewer));
    // Рантайм теста однопоточный: кадр забран — задача уже стоит в отправке.
    taken.await.unwrap();
    viewers.send_replace(false);
    task.await.unwrap();
    assert_eq!(rx.recv().await.unwrap().unwrap(), "stalled");
    assert!(rx.recv().await.is_none());
}
