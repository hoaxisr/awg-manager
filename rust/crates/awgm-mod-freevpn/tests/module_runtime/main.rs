//! Интеграционные тесты запускаемого модуля `freevpn` с реальным `FakeCore`,
//! Unix-сокетом и фейковым `awgm-fetch` (MODULES.md §0–§5, все требования PR #1487).

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/proton_api.rs"]
mod proton_api;
#[path = "../common/tunnel_accounts.rs"]
mod tunnel_accounts;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_devkit::{fifo, pipe_line, within};
use awgm_devkit::fetch::FetchServer;
use awgm_devkit::rig::{Running, call};
use awgm_devkit::wired::{foreign_core, refuses_bad_data, wired};
use awgm_mod_freevpn::api::{RESOURCE_STATE, STREAM_FIND_JUNK, STREAM_GET_WARP, STREAM_SCAN};
use awgm_mod_freevpn::data::{DATA_SCHEMA_VERSION, ModuleData, PendingCreate, Place};
use awgm_mod_freevpn::fetch::FetchRoute;
use awgm_mod_freevpn::get_warp::Waits;
use awgm_mod_freevpn::module::{NAME, run};
use awgm_mod_freevpn::runtime::iface_ipv4;
use awgm_mod_freevpn::warp::{
    API_BASE_ALT, API_BASE_PRIMARY, TargetMode, TokenOrigin, TunnelAccount, WARP_PEER_PUBLIC_KEY,
    WarpAccount, public_key_of,
};
use awgm_mod_freevpn::warp_http::WARP_API_TIMEOUT_SEC;
use awgm_proto::check::CheckEvent;
use awgm_proto::events::CoreEvent;
use awgm_proto::manifest::{
    Capability, Executor, L10n, Manifest, MenuItem, Section, ShellSection, stamp,
};
use awgm_proto::testkit::Recorded;
use awgm_proto::tunnel::{NDMS_SILENT, TunnelId};
use awgm_proto::{VERSION, env as ev, exit};
use common::account::sample_acct;
use tunnel_accounts::dead_and_dedicated;
use common::{
    CoreMode, FifoTap, H, SilentCore, TEST_WAIT_TIMEOUT, held_channel, method_url, recv_timeout,
    sample_free_proton, wait_event_reason,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

mod support;
mod startup;
mod retire;
mod http_warp;
mod license_tunnel;
mod masking;
mod op_lock;
mod retire_recovery;
mod http_scanner;
mod http_guards;
mod targets;
mod targets_fresh;
mod live_core;
mod get_warp_swap;
mod get_warp_choice;
mod get_warp_wait;
mod user_server;
mod tunnel_kind;
mod tunnel_convert;
mod auto_support;
mod autoswap_verdict;
mod autoswap_user;
mod autoswap_runs;
mod autoswap_state;
mod autoswap_rekey;
mod autoswap_rekey_fate;
mod autoswap_rekey_restart;
mod autoswap_rekey_user;
mod autoswap_order;
mod autoswap_slow;
mod swap_faster;
mod autoswap_proton;
mod autoswap_proton_account;
mod adopt;
use autoswap_rekey::{Fates, NEW, OLD_KEY, deaf_module, fates, ids, key_puts, license_registrar, nudged, old_account, reg_calls, registrar, search_after_sparse};
use autoswap_runs::{assert_mask_of_run, logged};
use retire_recovery::delete_recorder;
use autoswap_state::{autoswap_rows, edit_disk, switch};
use autoswap_verdict::{scout_runs_or_none, user_server};
use auto_support::{OLD, PARENT, assert_swapped, auto_end, auto_module, auto_row, changed, check_event, core_set, down_tunnel, first_hit_placed, goes_down, goes_slow, install_gated_scout, next_search_starts_over, open_gate, phase_is, searches, settled, started_down, swap_items, verdict_is, with_parent, with_tunnel};
use get_warp_choice::created_body;
use get_warp_wait::{THREE, WAIT_FOREVER, WAIT_SHORT, pairs, put_bodies, swap_to, three_hits, written_endpoints};
use live_core::{CREATE_UNKNOWN, SWAP_ID, SWAP_UNKNOWN, count, get_warp_state, gw_module, gw_module_with, install_scout_lines, install_scout_runs, live_core, own_warp_tunnel, put_answers_5xx, run_get_warp, scout_done, scout_hit, scout_reject, scout_runs, start_stuck_search, tunnel_ping, unknown_place};
use support::{edit_check, post_unsaved, reg_disabled_json, reg_ok_json, set_check, set_unprobed, tunnel_json};

/// Причина отказа шага туннеля, как её отдаёт ядро.
const CORE_REFUSAL: &str = "NDMS отказал: unable to find interface";

// B47: негодные сохранённые данные до ядра не доходят и отказом роутера не называются.
#[tokio::test]
async fn get_warp_bad_saved_masking_is_invalid_input() {
    let h = gw_module("fv-gw-bad-mask", json!([])).await;
    let mut data = h.disk::<Value>();
    data["config"]["awg"]["signatureProfile"] = json!("stun");
    std::fs::write(h.data(), data.to_string()).unwrap();
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(
        (&gw["stage"], &gw["errorCode"]),
        (&json!("failed"), &json!("freevpn.invalid_input")),
        "{gw}"
    );
    assert_eq!(count(&h, "POST", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

mod scan_route;

mod secret_body;
