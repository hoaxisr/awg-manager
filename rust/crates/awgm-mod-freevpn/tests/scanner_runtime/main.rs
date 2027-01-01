//! Офлайн-тесты сканера WARP, адаптивной маскировки, `find-junk` и единой операции «Получить WARP».
//!
//! Без реальной сети и без внешних целей: исполнитель `awgm-warpscout` подменяется
//! локальным скриптом в `TmpDir`.

#[path = "../common/account.rs"]
mod account;
#[path = "../common/disk.rs"]
mod disk;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use account::sample_acct;
use disk::{read_data, write_data};
use awgm_devkit::rig::call;
use awgm_devkit::{TmpDir, executable, pipe_line, soon, within};
use awgm_mod_freevpn::api::St;
use awgm_mod_freevpn::data::{DATA_SCHEMA_VERSION, ModuleData};
use awgm_mod_freevpn::fetch::FetchClient;
use awgm_mod_freevpn::get_warp::{
    GetWarpCoordinator, GetWarpRequest, GetWarpStage, GetWarpStatus, build_get_warp_filters,
    validate_get_warp_request,
};
use awgm_mod_freevpn::module::NAME;
use awgm_mod_freevpn::runtime::{
    MAX_EVENT_BODY_BYTES, bounded_find_junk_stream_event, bounded_get_warp_stream_event,
    bounded_scan_stream_event,
};
use awgm_mod_freevpn::scanner::{
    DEFAULT_PREFIXES, EngineEvent, FindJunkApplyRequest, FindJunkCoordinator, FindJunkRequest,
    FindJunkStatus, Hit, JunkAttempt, MAX_ENGINE_LINE_BYTES, ScanAccountPlan, ScanBuildContext,
    ScanCoordinator, ScanRequest, ScanStage, ScanStatus, adaptive_budget_ms, adaptive_candidate,
    adaptive_profiles_for, build_sample_endpoints, build_scan_params_for_route,
    generate_find_junk_candidate, normalize_find_junk_request,
    parse_engine_event_line, plan_auto_scan_account, plan_scan_account_for_route,
    resolve_scan_route,
};
use awgm_mod_freevpn::scanner_exec::{ProcessOutcome, ScannerRuntime, run_warpscout_process};
use awgm_mod_freevpn::warp::{
    self, AwgParams, DEFAULT_EXCLUDE_COLOS, Filters, FreeVpnConfig, Protocol, TargetMode,
    TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount, current_unix_u32,
    normalize_awg_params, normalize_filters,
};
use awgm_proto::core::Core;
use awgm_proto::testkit::FakeCore;
use awgm_proto::tunnel::TunnelState;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

mod support;
mod scan;
mod adaptive;
mod find_junk_auto;
mod engine;
mod get_warp;
mod paused_core;
mod in_flight;
mod accounts;
use support::{GatedReg, KILL_GRACE, empty_core, engine, events, licensed, make_runtime_state, one_hit, own_tunnel, running_scan, attempt_salt, find_junk_of, find_junk_run, sample_account, sample_tunnel, save, saved, second_run_finished, start_get_warp, state_in, with_tunnel};
use get_warp::wait_get_warp_finished;
use paused_core::{PausedCore, connected_tunnel, core_tunnel};
