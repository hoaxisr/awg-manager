//! API за прокси ядра. Типы ответов секретных полей не имеют (B7), кроме `.conf` клиента и новой маскировки.

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::{DIAGNOSTICS_PATH, SHARED_PATH};
use axum::Router;
use axum::routing::{get, post, put};

use crate::ops::St;
use crate::{card, diag, shared};

mod foreign;
mod live;
mod options;
mod peer_options;
mod peers;
mod servers;
mod view;

pub const SERVERS_PATH: &str = "/api/m/awgserver/servers";

pub fn router(st: St) -> Router {
    let app = Router::new()
        .route(SERVERS_PATH, get(servers::list).post(servers::create))
        .route("/api/m/awgserver/servers/{id}", get(servers::one).put(servers::edit).delete(servers::delete))
        .route("/api/m/awgserver/servers/{id}/start", post(servers::start))
        .route("/api/m/awgserver/servers/{id}/stop", post(servers::stop))
        .route("/api/m/awgserver/servers/{id}/apply", post(servers::apply))
        .route("/api/m/awgserver/servers/{id}/take", post(servers::take))
        .route("/api/m/awgserver/servers/{id}/release", post(servers::release))
        .route("/api/m/awgserver/foreign", get(foreign::list))
        .route("/api/m/awgserver/adopt", post(foreign::take_over))
        .route("/api/m/awgserver/servers/{id}/asc/generate", post(servers::masking))
        .route("/api/m/awgserver/servers/{id}/peer-options", get(peer_options::get))
        .route("/api/m/awgserver/servers/{id}/peers", post(peers::add))
        .route("/api/m/awgserver/servers/{id}/peers/{pid}", put(peers::edit).delete(peers::delete))
        .route("/api/m/awgserver/servers/{id}/peers/{pid}/conf", get(peers::conf))
        .route("/api/m/awgserver/servers/{id}/peers/{pid}/traffic/reset", post(live::reset))
        .route("/api/m/awgserver/servers/{id}/live", get(live::stream))
        .route("/api/m/awgserver/options", get(options::get))
        .route("/api/m/awgserver/card", get(card::get))
        .route(DIAGNOSTICS_PATH, get(diag::get))
        .route(&format!("{SHARED_PATH}/awgserver.clients"), get(shared::clients));
    same_version(refusals(app)).with_state(st)
}

/// Не id — то же, что незнакомый id.
fn server_id(text: &str) -> Result<OwnId, Fail> {
    text.parse().map_err(|_| Fail::common(Code::NotFound, "такого сервера нет"))
}
