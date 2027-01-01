//! Разрыв соединения: запись conntrack удаляется по netlink, потом — из снимка.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use awgm_proto::body;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::whole::whole;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;

use crate::keeper::Keeper;
use crate::snapshot::{TCP, UDP};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Conn {
    proto: String,
    src: IpAddr,
    src_port: u16,
    dst: IpAddr,
    dst_port: u16,
}

pub async fn kill(State(keeper): State<Arc<Keeper>>, b: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let c: Conn = body::json(b)?;
    let proto = match c.proto.as_str() {
        "tcp" => TCP,
        "udp" => UDP,
        _ => return Err(Fail::module(409, "connections.not_killable", "разорвать можно только соединение TCP или UDP")),
    };
    if c.src.is_ipv4() != c.dst.is_ipv4() {
        return Err(Fail::common(Code::InvalidBody, "src и dst — адреса разных семейств"));
    }
    // Запись снимается и у того, кто ответа не дождался: снимок должен об этом узнать.
    whole(async move {
        let (src, dst) = (SocketAddr::new(c.src, c.src_port), SocketAddr::new(c.dst, c.dst_port));
        let k = keeper.clone();
        let killed = tokio::task::spawn_blocking(move || (k.system.kill)(proto, src, dst)).await;
        killed.map_err(|e| Fail::common(Code::Internal, format!("разрыв оборвался: {e}")))?.map_err(|e| {
            log::warn(format_args!("разрыв соединения: {e}"));
            Fail::module(500, "connections.kill_failed", format!("роутер не разорвал соединение: {e}"))
                .with_details(json!({"errno": e.raw_os_error()}))
        })?;
        keeper.edit(|snap| snap.forget(proto, src, dst));
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
