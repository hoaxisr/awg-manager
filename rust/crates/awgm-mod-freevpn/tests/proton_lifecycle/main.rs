//! Офлайн-тесты ProtonVPN (пункты 13–17 разбора #1486, #1480/#1482, ревью #1492):
//! реальный асинхронный рабочий путь `run_with` + `FakeCore` + Unix-сокет +
//! фейковый `awgm-fetch` через POSIX FIFO, без сети и без `sleep`.

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/proton_api.rs"]
mod proton_api;

use std::collections::BTreeSet;
use std::fs::File;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_devkit::{pipe_line, within};
use awgm_devkit::fetch::FetchServer;
use awgm_devkit::rig::{Running, call};
use awgm_proto::testkit::Recorded;
use awgm_mod_freevpn::data::ModuleData;
use awgm_mod_freevpn::fetch::FetchRoute;
use awgm_mod_freevpn::module::NAME;
use awgm_mod_freevpn::proton::{
    PROTON_CERT_DURATION, PROTON_CODE_KEY_CONFLICT, ProtonAccount, ProtonImportRequest,
    ProtonSecrets, ProtonServer, ProtonSource, apply_cert_times,
    ed25519_public_key_from_wg_private, generate_proton_keys, parse_proton_conf,
    proton_cert_public_pem, proton_used_servers, stream_parse_free_servers,
};
use awgm_mod_freevpn::proton_http::{
    PROTON_ERR_CLOCK_SKEW, PROTON_ERR_NEED_KEY, PROTON_ERR_RENEW_FAILED,
    PROTON_ERR_SERVERS_REFRESH_FAILED, PROTON_LOGICALS_MAX_BYTES, PROTON_REFRESH_STOP_GRACE,
};
use awgm_mod_freevpn::runtime::SnapshotDir;
use awgm_mod_freevpn::warp::{
    TargetMode, TokenOrigin, WARP_PEER_PUBLIC_KEY, WarpAccount, keypair_from_secret_bytes,
    public_key_of,
};
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use awgm_proto::tunnel::TunnelId;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use common::account::sample_acct;
use common::{
    Gate, H, SilentCore, b64_key, recv_timeout, sample_free_proton, wait_event_reason,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

mod support;
mod fake_api;
mod guest;
mod ownership;
mod renewal;
mod rotate;
mod stop_and_save;
mod interaction;
mod wan;
mod path;
mod own_route;
mod ping;
mod address;
mod refusals;
mod parity;
mod places;
mod core_write;
mod regressions;
mod clock;
mod partial_refresh;
use interaction::{dead_session, endless_scan, get_warp_beside, get_warp_running, sample_warp_account};
use parity::{apply_proton_puts, req_count};
use common::GateGuard;
use proton_api::{cert_ok, proton_conf, sample_logicals_json, session_ok};
use fake_api::{api_fail, counted_cert_api, expired_token_api, flaky_renew_api};
use fake_api::{guest_api_holding_cert, guest_nl_api, nl_api, nl_logicals, start_held_refresh, start_down_with_tunnels, start_with_api_down, started_renew_failed};
use support::{own_proton_tunnel, refresh_servers_down, seed_on_wan, seed_owned_proton, seed_proton};
use support::{api_calls, assert_key_moved, assert_servers_recovered, assert_servers_refresh_failed_text};
use support::{connect_502, foreign_proton_tunnel, wake_without_reason};
use support::{bytes_to_hex, hex_to_bytes32, mock_pppoe0_wan, other_running_tunnel_json, proton_tunnel_json};
