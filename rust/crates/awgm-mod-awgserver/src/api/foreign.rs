//! Серверы WireGuard, заведённые в Keenetic (B33, B35): список и принятие под управление.

use std::net::Ipv4Addr;

use awgm_proto::body;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::IfaceOut;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::StatusCode;
use axum::response::Json;
use serde::{Deserialize, Serialize};

use crate::api::servers::Created;
use crate::observe::State as Conf;
use crate::ops::{St, adopt};

#[derive(Serialize)]
pub struct Row {
    ndms: String,
    /// Описание, без него — номер.
    name: String,
    /// Адрес сервера с префиксом; не задан — поля нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    subnet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    peers: usize,
    awg: bool,
    state: Conf,
    builtin: bool,
}

/// Чего нет ни среди своих, ни среди подключений: сервер без клиентов от недоделанного подключения не отличить, кроме
/// встроенного.
pub async fn list(State(st): State<St>) -> Result<Json<Vec<Row>>, Fail> {
    let ifaces = st.core.ndms_interfaces(true).await?;
    let all = st.core.ndms_wireguard().await?.into_iter();
    let rows = all.filter(|w| w.server && !w.own && (w.builtin || w.peers > 0)).map(|w| {
        let iface = ifaces.iter().find(|i| i.id == w.id);
        Row {
            name: if w.description.is_empty() { w.id.clone() } else { w.description },
            ndms: w.id,
            subnet: iface.and_then(subnet),
            port: w.port,
            peers: w.peers,
            awg: w.awg,
            state: if iface.is_some_and(|i| i.conf == "running") { Conf::Running } else { Conf::Stopped },
            builtin: w.builtin,
        }
    });
    Ok(Json(rows.collect()))
}

fn subnet(i: &IfaceOut) -> Option<String> {
    let mask: Ipv4Addr = i.mask.parse().ok()?;
    (!i.address.is_empty()).then(|| format!("{}/{}", i.address, u32::from(mask).leading_ones()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    ndms: String,
}

pub async fn take_over(State(st): State<St>, body: Result<Bytes, BytesRejection>) -> Result<(StatusCode, Json<Created>), Fail> {
    let Which { ndms } = body::json(body)?;
    let id = st.alone(adopt::adopt(st.clone(), ndms)).await?;
    Ok((StatusCode::CREATED, Json(Created { id })))
}
