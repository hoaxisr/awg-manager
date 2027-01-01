//! Единый асинхронный рабочий путь ProtonVPN поверх [`crate::fetch::FetchClient`],
//! `awgm-store` и `awgm_proto::Core`:
//! - официальный гостевой поток `https://vpn-api.proton.me` (`sessions` → `credentialless` → `certificate` → `logicals`);
//! - `Mode: "persistent"`, `Duration: "10080 min"`, `Renew: true` для уже зарегистрированного ключа;
//! - немедленная запись токенов после `/auth/v4/refresh` (с 4 с доведением при остановке и
//!   удержанием новых токенов в памяти при сбое диска) и срока сертификата до списка серверов;
//! - смена ключа без удаления собственных туннелей (`oldKeys` + `PUT /tunnels/{id}`);
//! - автопродление по `timerfd` (`CLOCK_REALTIME`, `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`)
//!   и целевым событиям (маршрут / WAN и туннели ProtonVPN) без таймерных повторов и опроса.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use awgm_net::NetError;
use awgm_proto::check::CheckState;
use awgm_proto::log;
use awgm_proto::tunnel::{Tunnel, WanRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use zeroize::Zeroize;

use crate::api::{Route, St, effective_route, ensure_not_getting_warp};
use crate::data::{ModuleData, Place};
use crate::error::FreeVpnError;
use crate::fetch::{FetchClient, FetchError, FetchRequest, FetchRoute};
use crate::proton::{
    PROTON_CERT_DURATION, PROTON_TUNNEL_IPV4, ParsedLogicals, ProtonAccount, ProtonApiError,
    ProtonApplyRequest, ProtonImportRequest, ProtonSecrets, ProtonServer, ProtonSource,
    PublicProtonAccount, apply_cert_times, check_owned_proton_target,
    check_proton_key_free_for_delete, check_proton_key_moveable, generate_proton_keys,
    merge_proton_servers, parse_import_confs, proton_cert_public_pem, proton_key_owners,
    proton_used_servers, sort_proton_servers, stream_parse_free_servers,
};
use crate::runtime::{self, CoreWriteError, SnapshotDir, TunnelCreateSpec};
use crate::scanner_exec::UserTurn;
use crate::warp::{self, ApplyResult, BeforeWrite, TunnelRef};
use crate::warp_http::random_secret_bytes;

mod state;
mod client;
mod session;
mod account;
mod move_keys;
mod address;
mod apply;
mod next;
mod path;
mod ping;
mod worker;
mod clock;
use move_keys::proton_place_from;
use address::check_address_free;
use apply::active_account;
use path::check_wan;
use session::{load_and_save_servers, refresh_proton_inner, update_proton_for_key};
use account::{ProtonRenewFailure, connect_or_rotate_inner};
use worker::{renew_why, route_key_from_config, watched_proton_endpoints};
use client::{fetch_free_servers, fetch_guest_session, refresh_access_token, register_certificate};
pub(crate) use state::{ProtonRuntime, RenewError, UnsavedProtonTokens, apply_tokens_overlay};
pub(crate) use session::refresh_proton;
pub(crate) use account::{connect_or_rotate, delete_proton, import_proton};
pub(crate) use move_keys::move_proton_tunnels;
pub(crate) use apply::{proton_create, proton_swap};
pub use ping::Pinger;
pub(crate) use ping::{PING_WINDOW, measure_servers, pinger, save_pings};
pub(crate) use next::{next_servers, server_for_auto};
pub(crate) use worker::{is_proton_retry_iface, is_proton_retry_tunnel, run_proton_worker};
pub use clock::{arm_realtime_timerfd, wait_realtime_timespec, watch_clock_set_target};

/// Официальный API ProtonVPN.
pub const PROTON_API_BASE: &str = "https://vpn-api.proton.me";
/// Заголовок `x-pm-appversion`, без которого API Proton отвечает 422.
pub const PROTON_APP_VERSION: &str = "android-vpn@5.22.38.0";
/// Заголовок `user-agent` клиента API Proton.
pub const PROTON_USER_AGENT: &str = "AWGM/3.0.0";

const PROTON_ACCEPT: &str = "application/vnd.protonmail.v1+json";
/// Предел тела и срок для коротких управляющих вызовов API Proton.
pub const PROTON_CTRL_MAX_BYTES: u64 = 4 << 20;
pub const PROTON_CTRL_TIMEOUT_SEC: u64 = 30;
/// Предел тела и срок для каталога `/vpn/v1/logicals` (8 МиБ для роутеров со 128 МБ ОЗУ).
pub const PROTON_LOGICALS_MAX_BYTES: u64 = 8 << 20;
pub const PROTON_LOGICALS_TIMEOUT_SEC: u64 = 60;
/// Время на завершение уже отправленного `/auth/v4/refresh` при остановке модуля
/// (меньше 5 с таймаута остановки ядра, чтобы успеть записать одноразовый токен на диск).
pub const PROTON_REFRESH_STOP_GRACE: Duration = Duration::from_secs(4);
/// Окно подавления собственного эха после неудачного `PUT /tunnels/{id}` (как `protonEcho` в 2.x).
pub const PROTON_FAILED_PUT_ECHO: Duration = Duration::from_secs(30);

/// v2 не отдаёт `Status` и `Load` логического сервера (проверено на настоящем API 26.12.2026).
const PROTON_LOGICALS_PATH: &str =
    "/vpn/v1/logicals?Tier=0&WithEntriesForProtocols=WireGuardUDP";
pub(crate) const PROTON_CLOCK_HINT: &str =
    "по часам роутера ключ истёк сразу после продления — проверьте время роутера";
pub(crate) const PROTON_CORE_WRITE_BUSY: &str =
    "изменение туннеля ProtonVPN уже выполняется в ядре — дождитесь завершения";
pub(crate) const PROTON_CREATE_UNKNOWN: &str =
    "неизвестно, создан ли туннель: он мог появиться — проверьте список туннелей, прежде чем создавать снова";
pub(crate) const PROTON_SWAP_UNKNOWN: &str =
    "неизвестно, применилась ли смена сервера — проверьте туннель, прежде чем повторять";
pub(crate) const PROTON_KEY_MOVE_UNKNOWN: &str =
    "неизвестно, применилась ли смена ключа — проверьте туннель, прежде чем повторять";
pub const PROTON_ERR_NEED_KEY: &str = "freevpn.proton_need_key";
pub const PROTON_ERR_CLOCK_SKEW: &str = "freevpn.proton_clock_skew";
pub const PROTON_ERR_RENEW_FAILED: &str = "freevpn.proton_renew_failed";
pub const PROTON_ERR_SERVERS_REFRESH_FAILED: &str = "freevpn.proton_servers_refresh_failed";
pub const PROTON_ERR_SERVERS_EMPTY: &str = "freevpn.proton_servers_empty";
