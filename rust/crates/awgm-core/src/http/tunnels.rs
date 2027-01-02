//! Ручки туннелей.

use super::*;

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
        public_key: record::public_key(i),
        has_preshared_key: p.preshared_key.is_some(),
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
        relay_port: t.relay_port(),
        link: t.link().map(|l| proto::TunnelLink { ndms: l.ndms().to_owned(), kernel: l.kernel().to_owned() }),
        state,
        reason,
        active_wan: o.active_wan.clone(),
        endpoint: o.endpoint,
        handshake: o.handshake,
        up_since: o.up_since,
        rx: o.rx,
        tx: o.tx,
        stale: o.stale,
        router_mtu: o.router_mtu,
        check: v.check.clone(),
        created_by: t.created_by().cloned(),
        adopted_by: t.adopted_by().cloned(),
    }
}

pub(super) async fn list(State(t): State<Tunnels>) -> Response {
    let views = t.list().await;
    Json(views.iter().map(out).collect::<Vec<_>>()).into_response()
}

pub(super) async fn view(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<Response, ApiError> {
    let id = id(&s)?;
    let v = t.view(&id).await.ok_or(ApiError::from(TunnelError::Record(RecordError::NotFound(id))))?;
    Ok(Json(out(&v)).into_response())
}

/// Тело туннеля; вместо `interface` и `peer` может быть `conf` — текст `.conf` (panel В2). Ни
/// текст, ни ключи из него в отказ не попадают.
pub(crate) fn tunnel_body<T: DeserializeOwned>(b: &Bytes, edit: bool) -> Result<T, ApiError> {
    let mut v: Value = tunnel_json(b)?;
    let Some(o) = v.as_object_mut() else { return tunnel_json(b) };
    let Some(conf) = o.remove("conf") else { return tunnel_json(b) };
    let bad = |m: String| ApiError::new(Code::InvalidBody, m);
    if o.contains_key("interface") || o.contains_key("peer") {
        return Err(bad("conf — вместо interface и peer, а не вместе с ними".to_owned()));
    }
    let Value::String(text) = conf else { return Err(bad("conf: ожидается текст .conf".to_owned())) };
    let (interface, mut peer) = parse::conf(&text).map_err(|e| bad(format!("conf: {e}")))?;
    // Правка заменяет пира целиком: без PresharedKey в файле прежний снимается.
    if edit {
        peer.preshared_key.get_or_insert_default();
    }
    o.insert("interface".to_owned(), serde_json::json!(interface));
    o.insert("peer".to_owned(), serde_json::json!(peer));
    // Через текст: `from_value` — второй разбор всех типов туннеля, ~40 КиБ в бинаре под mipsel.
    let b = serde_json::to_vec(&v).map_err(|e| tunnel_error(e, false))?;
    serde_json::from_slice(&b).map_err(|e| tunnel_error(e, false))
}

/// [`body`] для тела туннеля.
pub(super) fn tunnel_json<T: DeserializeOwned>(b: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(b).map_err(|e| tunnel_error(e, true))
}

/// В теле туннеля бывают ключи, а serde повторяет значение: наружу — имя поля или место.
/// `placed` — разбирался текст вызывающего, место ему понятно.
fn tunnel_error(e: serde_json::Error, placed: bool) -> ApiError {
    let m = e.to_string();
    // Незнакомое имя поля — тоже ввод вызывающего: длинное не повторяется.
    let unknown = m.strip_prefix("unknown field `").and_then(|r| r.split_once('`')).is_some_and(|(n, _)| n.len() <= 40);
    let m = if unknown || m.starts_with("missing field `") {
        m
    } else if placed {
        format!("неверное значение в теле: строка {}, столбец {}", e.line(), e.column())
    } else {
        "неверное значение в теле".to_owned()
    };
    ApiError::new(Code::InvalidBody, m)
}

/// Реле ведёт модуль, и порт его задаёт он же (tunnels B40).
fn no_relay(port: Option<u16>) -> Result<(), ApiError> {
    port.map_or(Ok(()), |_| Err(ApiError::new(Code::InvalidBody, "relayPort задаёт только компонент")))
}

pub(super) async fn create(State(t): State<Tunnels>, Raw(b): Raw) -> Result<Response, ApiError> {
    let c: TunnelCreate = tunnel_body(&b, false)?;
    no_relay(c.relay_port)?;
    let id = t.create(c).await?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response())
}

pub(super) async fn edit(State(t): State<Tunnels>, Path(s): Path<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let id = id(&s)?;
    let e: TunnelEdit = tunnel_body(&b, true)?;
    no_relay(e.relay_port)?;
    t.edit(&id, e).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn delete(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.delete(&id(&s)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Намерение — только через `set_enabled` (единственный писатель `intent_rev`).
pub(super) async fn start(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.set_enabled(&id(&s)?, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn stop(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.set_enabled(&id(&s)?, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn kmod_reload(State(t): State<Tunnels>) -> Result<StatusCode, ApiError> {
    t.kmod_reload().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn restart(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    if t.restart(&id(&s)?)? { Ok(StatusCode::NO_CONTENT) } else { Err(ApiError::new(Code::TunnelNotRunning, "туннель выключен")) }
}

/// Вернуть роутеру MTU записи (B55); принять его значение — обычный `PUT`.
pub(super) async fn restore_mtu(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.restore_mtu(&id(&s)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Текст `.conf` — единственный ответ с закрытыми ключами. `POST`: такой запрос со страницы чужого
/// сайта отвергается (ADR-0014).
pub(super) async fn export(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<Response, ApiError> {
    let conf = t.export(&id(&s)?)?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(serde_json::json!({ "conf": conf }))).into_response())
}
