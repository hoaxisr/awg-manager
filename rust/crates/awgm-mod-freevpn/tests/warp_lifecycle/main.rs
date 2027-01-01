//! Тесты рабочего асинхронного пути Cloudflare WARP (`warp_http` + `warp` + `fetch` + `data`)
//! через настоящий `FetchClient` (без мок-трейтов `WarpTransport` и `TunnelDirectory`).

#[path = "../common/account.rs"]
mod account;
#[path = "../common/disk.rs"]
mod disk;
#[path = "../common/tunnel_accounts.rs"]
mod tunnel_accounts;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use awgm_devkit::TmpDir;
use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_mod_freevpn::data::{DATA_SCHEMA_VERSION, ModuleData, PendingCreate, read_store, update_store};
use awgm_mod_freevpn::fetch::{FetchClient, FetchRoute};
use awgm_mod_freevpn::warp::WarpAccount;
use awgm_mod_freevpn::warp::{
    self, API_BASE_ALT, API_BASE_PRIMARY, ApplyRequest, AwgParams, AwgParamsPatch, ConfOptions,
    ConfigPatch, ExportRequest, LicenseWarning, Protocol, PublicTokenOrigin, RegisterRequest,
    TargetMode, TokenOrigin, TunnelAccount, TunnelRef, WARP_PEER_PUBLIC_KEY,
};
use awgm_mod_freevpn::warp_http::{self, CreateNewParams, LicenseSlot, RegisterParams, WARP_API_TIMEOUT_SEC};
use awgm_proto::tunnel::TunnelState;
use account::sample_acct;
use disk::{read_data};
use tunnel_accounts::dead_and_dedicated;
use awgm_store::StoreHandle;
use serde_json::{Value, json};
use tokio::sync::watch;

mod support;
mod register;
mod rotation;
mod license;
mod license_tunnel;
mod config;
mod retire;
use support::{assert_primary_replaced, stop_and_hold, store_with_account};
use support::{create_request, forced, new_params, new_tunnel, register_params};
use support::{FakeFetch, RecordedCall, exit, old_unknown, open_store, read_disk_data, reg_ok_json};
