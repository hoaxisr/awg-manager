//! `PUT tunnels/{id}` (B55, B56): сервер и порт — в запись ядра, параметры движка — в файл данных. Проверки те
//! же, что у импорта (B18–B21).

use std::convert::Infallible;

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::tunnel::Tunnel;
use awgm_proto::whole::whole;
use awgm_proto::body;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;

use crate::data::Params;
use crate::engine::{self, Engine};
use crate::{params, refusal};

/// Форма целиком: `null` или нет поля — параметр не задан. Только `key` без значения остаётся прежним. Без
/// `Debug`: в `key` секрет.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    server: String,
    relay_port: i64,
    key: Option<String>,
    masking: Option<String>,
    idle_timeout: Option<i64>,
    in_timeout: Option<i64>,
    max_dummy: Option<i64>,
    obfuscate_bytes: Option<i64>,
    media_pt: Option<i64>,
    media_ssrc: Option<i64>,
    media_clock: Option<i64>,
}

fn bad(field: &str) -> Fail {
    refusal::config(field, "негодное значение")
}

/// Число по правилам импорта: `name` — имя ключа движка, `field` — поле запроса, `T` вмещает его пределы.
fn number<T: TryFrom<u32>>(name: &str, field: &str, value: Option<i64>) -> Result<Option<T>, Fail> {
    let Some(value) = value else { return Ok(None) };
    let checked = params::number(name, &value.to_string()).and_then(|n| T::try_from(n).ok());
    checked.map(Some).ok_or_else(|| bad(field))
}

/// Прежнего ключа нет у туннеля без параметров: там он обязателен (B53).
fn checked(r: Request, old_key: Option<String>) -> Result<(String, u16, Params), Fail> {
    let port = number("source-lport", "relayPort", Some(r.relay_port))?.ok_or_else(|| bad("relayPort"))?;
    params::target(&r.server).ok_or_else(|| bad("server"))?;
    let key = match r.key {
        Some(key) => params::key(&key).ok_or_else(|| bad("key"))?.to_owned(),
        None => old_key.ok_or_else(|| refusal::config("key", "ключ не задан"))?,
    };
    let masking = r.masking.map(|m| params::masking(&m).ok_or_else(|| bad("masking"))).transpose()?;
    let params = Params {
        key,
        masking,
        idle_timeout: number("idle-timeout", "idleTimeout", r.idle_timeout)?,
        in_timeout: number("in-timeout", "inTimeout", r.in_timeout)?,
        max_dummy: number("max-dummy", "maxDummy", r.max_dummy)?,
        obfuscate_bytes: number("obfuscate-bytes", "obfuscateBytes", r.obfuscate_bytes)?,
        media_pt: number("media-pt", "mediaPt", r.media_pt)?,
        media_ssrc: number("media-ssrc", "mediaSsrc", r.media_ssrc)?,
        media_clock: number("media-clock", "mediaClock", r.media_clock)?,
    };
    Ok((r.server, port, params))
}

pub async fn put(State(engine): State<Engine>, Path(id): Path<String>, raw: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let request: Request = body::secret(raw)?;
    let tunnel = super::tunnel(&engine, &id).await?;
    let old_key = engine.store.get().tunnels.get(&tunnel.id).map(|p| p.key.clone());
    let (server, port, params) = checked(request, old_key)?;
    // Половина правки хуже никакой: начатое доводится до конца и без клиента.
    whole(save(engine, tunnel, server, port, params)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn save(engine: Engine, tunnel: Tunnel, server: String, port: u16, params: Params) -> Result<(), Fail> {
    let Tunnel { id, mut peer, mut interface, .. } = tunnel;
    peer.endpoint = server;
    // Пир целиком, без `presharedKey`: у ядра он остаётся прежним.
    let mut body = json!({"peer": peer, "relayPort": port});
    // Интерфейс — тоже целиком, без `privateKey`: у ядра он остаётся прежним.
    let lowered = params::over_stun(params.masking, interface.mtu).then_some(interface.mtu);
    if lowered.is_some() {
        interface.mtu = params::STUN_MTU;
        body["interface"] = json!(interface);
    }
    engine.core.edit_tunnel(&id, &body).await?;
    if let Some(was) = lowered {
        params::log_lowered(&id, was);
    }
    let mine = id.clone();
    let saved = engine.store.update(move |d| {
        d.tunnels.insert(mine, params);
        Ok::<(), Infallible>(())
    });
    saved.await.map_err(|_| Fail::common(Code::Internal, "сервер сохранён, параметры нет: повторите сохранение"))?;
    engine.runner.edited(id);
    invalidate(&engine.core, engine::RESOURCE, "edit").await;
    Ok(())
}
