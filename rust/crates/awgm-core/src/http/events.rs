//! Поток событий панели `/api/events`.

use super::*;

/// Поток панели (В7): `retry`, `connected`, затем инвалидации и потоки модулей; из событий ядра —
/// только туннели и модули, как инвалидация. Конец подписки или входа — конец потока.
struct PanelEvents {
    /// `retry` и `connected`.
    head: std::array::IntoIter<sse::Event, 2>,
    sub: Sub,
    ended: Pin<Box<dyn Future<Output = ()> + Send>>,
}

/// Комментарий после молчания: nginx KeenDNS рвёт молчащее соединение через 60 с.
pub const SSE_PING: Duration = Duration::from_secs(25);

/// Через сколько браузер сам открывает прерванный поток заново (panel Q2).
const SSE_RETRY: Duration = Duration::from_secs(2);

/// Ядро останавливается: пустой поток, а не отказ — после отказа браузер сам уже не вернётся (panel Q2).
pub(super) fn no_events() -> Response {
    ([(CONTENT_TYPE, "text/event-stream"), (CACHE_CONTROL, "no-cache")], format!("retry: {}\n\n", SSE_RETRY.as_millis())).into_response()
}

fn invalidated(resource: &Key, reason: impl Serialize) -> sse::Event {
    let data = serde_json::json!({ "resource": resource.as_str(), "reason": reason });
    sse::Event::default().event("resource:invalidated").data(data.to_string())
}

/// Кадр панели; `None` — событие ей не показывается. `tunnel.changed` после `tunnel.deleted`
/// и о неизвестном id — та же инвалидация списка.
fn panel_frame(e: &Event) -> Option<sse::Event> {
    Some(match e {
        Event::Invalidated { resource, reason } => invalidated(resource, reason),
        Event::Stream { name, data } => sse::Event::default().event(name).data(data.to_string()),
        Event::Core(CoreEvent::TunnelChanged { .. }) => invalidated(&Resource::Tunnels.into(), "changed"),
        Event::Core(CoreEvent::TunnelDeleted { .. }) => invalidated(&Resource::Tunnels.into(), "deleted"),
        Event::Core(CoreEvent::ModuleChanged { state, .. }) => invalidated(&Resource::Modules.into(), state),
        Event::Module { event: CoreEvent::PortChanged { state, .. }, .. } => invalidated(&Resource::Ports.into(), state),
        Event::Core(_) | Event::Module { .. } => return None,
    })
}

impl futures_core::Stream for PanelEvents {
    type Item = Result<sse::Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.ended.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        if let Some(h) = self.head.next() {
            return Poll::Ready(Some(Ok(h)));
        }
        loop {
            let Some(e) = ready!(Pin::new(&mut self.sub).poll_next(cx)) else { return Poll::Ready(None) };
            if let Some(f) = panel_frame(&e) {
                return Poll::Ready(Some(Ok(f)));
            }
        }
    }
}

pub(super) async fn events(State(a): State<App>, Extension(entry): Extension<Entry>) -> Response {
    let Some(sub) = a.bus.subscribe(SubKind::Panel) else { return no_events() };
    let connected = serde_json::json!({ "instanceId": a.bus.instance_id(), "version": crate::VERSION });
    let head = [sse::Event::default().retry(SSE_RETRY), sse::Event::default().event("connected").data(connected.to_string())];
    let events = PanelEvents { head: head.into_iter(), sub, ended: Box::pin(entry.ended()) };
    Sse::new(events).keep_alive(KeepAlive::new().interval(SSE_PING)).into_response()
}
