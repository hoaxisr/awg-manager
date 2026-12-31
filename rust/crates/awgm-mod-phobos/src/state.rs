//! Туннель на странице компонента (B53, B58): запись ядра, параметры и процесс в одном ответе. Ключа здесь
//! нет и поля для него нет (B65).

use std::net::SocketAddr;

use awgm_proto::tunnel::{Tunnel, TunnelId};
use serde::Serialize;

use crate::cause::Cause;
use crate::data::{Masking, Params};
use crate::module::NAME;
use crate::runner::Phase;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Running,
    Starting,
    Stopped,
    NoAddress,
    NoEngine,
    NoParams,
    Error,
}

/// Незаданный параметр — `null`: в том же виде их ждёт правка.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    id: TunnelId,
    name: String,
    /// Как введён; `endpoint` — адрес, на который смотрит процесс.
    server: String,
    endpoint: Option<SocketAddr>,
    relay_port: Option<u16>,
    has_key: bool,
    masking: Option<Masking>,
    idle_timeout: Option<u32>,
    in_timeout: Option<u32>,
    max_dummy: Option<u16>,
    obfuscate_bytes: Option<u16>,
    media_pt: Option<u8>,
    media_ssrc: Option<u32>,
    media_clock: Option<u16>,
    state: State,
    reason: Option<String>,
    reason_code: Option<Cause>,
}

/// Туннель с реле, созданный этим модулем (B58).
pub fn own(t: &Tunnel) -> bool {
    t.relay_port.is_some() && t.created_by.as_ref().is_some_and(|m| m.as_str() == NAME)
}

pub fn view(t: Tunnel, params: Option<&Params>, engine: bool, phase: Option<Phase>) -> View {
    let (state, reason, reason_code) = state(&t, params.is_some(), engine, phase);
    View {
        id: t.id,
        name: t.name,
        server: t.peer.endpoint,
        endpoint: t.endpoint,
        relay_port: t.relay_port,
        has_key: params.is_some(),
        masking: params.and_then(|p| p.masking),
        idle_timeout: params.and_then(|p| p.idle_timeout),
        in_timeout: params.and_then(|p| p.in_timeout),
        max_dummy: params.and_then(|p| p.max_dummy),
        obfuscate_bytes: params.and_then(|p| p.obfuscate_bytes),
        media_pt: params.and_then(|p| p.media_pt),
        media_ssrc: params.and_then(|p| p.media_ssrc),
        media_clock: params.and_then(|p| p.media_clock),
        state,
        reason,
        reason_code,
    }
}

fn state(t: &Tunnel, params: bool, engine: bool, phase: Option<Phase>) -> (State, Option<String>, Option<Cause>) {
    if !params {
        let why = "параметров обфускатора нет: импортируйте конфигурацию заново, задайте ключ или удалите туннель";
        return (State::NoParams, Some(why.to_owned()), Some(Cause::ParamsMissing));
    }
    if !t.enabled {
        return (State::Stopped, None, None);
    }
    match phase {
        Some(Phase::Running) => (State::Running, None, None),
        Some(Phase::Starting) => (State::Starting, None, None),
        Some(Phase::Failed(cause, why)) => (State::Error, Some(why), Some(cause)),
        None if !engine => (State::NoEngine, None, None),
        // Почему адреса нет, знает ядро, и только словами: кода причины оно не отдаёт.
        None if t.endpoint.is_none() => (State::NoAddress, t.reason.clone(), Some(Cause::NoAddress)),
        None => (State::Starting, None, None),
    }
}

#[cfg(test)]
mod tests;
