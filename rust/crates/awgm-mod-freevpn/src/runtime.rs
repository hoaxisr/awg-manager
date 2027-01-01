//! Адаптер рантайма к ядру (`MODULES.md` §1): чтение/создание/правка туннелей
//! через `awgm_proto::Core`, сборка тел `POST/PUT /tunnels` и публикация событий.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::IpAddr;
use std::sync::Arc;

use awgm_proto::check::CheckMethod;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::events::Publish;
use awgm_proto::log;
use awgm_proto::ndms::IfaceOut;
use awgm_proto::tunnel::{
    AwgParams as ProtoAwgParams, Backend, Tunnel, TunnelId, TunnelState, WanRef,
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::address_holder::{AddressHolder, address_holders};
use crate::data::{Ifaces, ModuleData};
use crate::error::FreeVpnError;
use crate::get_warp::GetWarpStatus;
use crate::wan_ifaces::is_wan_ndms_iface;
pub use crate::wan_ifaces::parse_default_route_iface;
use crate::scanner::{FindJunkStatus, ScanStatus};
use crate::signature::is_generated_profile;
use crate::tunnel_status::Status;
use crate::warp::{
    self, AwgParams as WarpAwgParams, DEFAULT_MTU, DEFAULT_TUNNEL_IPV4, ObfuscationSource,
    Protocol, RouteRef, SwapOptions, Target, TargetMode, TargetsSnapshot, TunnelRef, WARP_JITTER_KEEPALIVE,
    WARP_KEEPALIVE_TIMEOUT, WARP_MAX_HANDSHAKE_ATTEMPTS, WARP_PEER_PUBLIC_KEY,
    WARP_REJECT_AFTER_TIME, WARP_REKEY_AFTER_TIME, WARP_REKEY_TIMEOUT, WarpAccount, WarpCreatePlan,
};

mod snapshot;
mod whose;
mod write_body;
mod stream;
pub use snapshot::{IfaceIpv4, SnapshotDir, created_tunnel_ref, iface_ipv4, snapshot, snapshot_with_routes, tunnel_id};
pub use write_body::{CoreWriteError, EditSwapBody, TunnelCreateSpec, build_create_body, build_proton_edit_body, build_return_body, build_swap_body, build_tunnel_create_body, read_error, write_error};
pub(crate) use write_body::written_awg;
pub(crate) use whose::{is_adopted, is_created};
pub use stream::{MAX_EVENT_BODY_BYTES, bounded_find_junk_stream_event, bounded_get_warp_stream_event, bounded_scan_stream_event, publish_find_junk_stream, publish_get_warp_stream, publish_scan_stream};

fn mode_of(backend: Backend) -> TargetMode {
    match backend {
        Backend::Kernel => TargetMode::Kernel,
        Backend::NativeWg => TargetMode::Native,
    }
}

fn backend_of(mode: TargetMode) -> &'static str {
    match mode {
        TargetMode::Kernel => "kernel",
        TargetMode::Native => "nativewg",
    }
}

/// Преобразует параметры обфускации ядра в доменные (`targets.obfuscationSources`).
pub fn warp_awg_from_proto(p: &ProtoAwgParams) -> WarpAwgParams {
    let u16c = |v: u32| v.min(u32::from(u16::MAX)) as u16;
    let has_sig = !p.i1.is_empty()
        || !p.i2.is_empty()
        || !p.i3.is_empty()
        || !p.i4.is_empty()
        || !p.i5.is_empty();
    WarpAwgParams {
        signature_profile: if has_sig {
            "custom".to_owned()
        } else {
            "none".to_owned()
        },
        jc: u16c(p.jc),
        jmin: u16c(p.jmin),
        jmax: u16c(p.jmax),
        i1: p.i1.clone(),
        i2: p.i2.clone(),
        i3: p.i3.clone(),
        i4: p.i4.clone(),
        i5: p.i5.clone(),
        timing_jitter: !p.rekey_after_time.is_empty()
            || !p.rekey_timeout.is_empty()
            || !p.reject_after_time.is_empty()
            || !p.keepalive_timeout.is_empty()
            || !p.max_handshake_attempts.is_empty(),
        content_padding: p.content_padding_addition.clone(),
        random_trailers: p.random_trailers,
        disable_cookies: p.disable_cookies,
    }
}

/// Маскировка туннеля для страницы. Вида сигнатуры ядро не хранит, поэтому та же, что в настройках,
/// показывается как там; настройки без собранной сигнатуры — не маскировка туннеля.
pub(crate) fn shown_awg(p: &ProtoAwgParams, saved: &WarpAwgParams) -> WarpAwgParams {
    let built = !saved.i1.is_empty() || !is_generated_profile(&saved.signature_profile);
    let written = ProtoAwgParams { qlen: p.qlen, ..proto_awg_from_warp(saved, None) };
    if built && written == *p { saved.clone() } else { warp_awg_from_proto(p) }
}

/// Отпечаток всего, что смена сервера перезаписывает; `qlen` она сохраняет.
pub(crate) fn mask_print(awg: &ProtoAwgParams) -> String {
    let awg = ProtoAwgParams {
        qlen: 0,
        ..awg.clone()
    };
    warp::hex_encode(&Sha256::digest(serde_json::to_vec(&awg).unwrap_or_default()))
}

/// Отпечаток маскировки, с которой туннель уходит в ядро. `None` — её дал пользователь.
pub(crate) fn generated_mask_print(
    awg: &WarpAwgParams,
    protocol: Option<Protocol>,
) -> Option<String> {
    (awg.signature_profile != "custom").then(|| mask_print(&proto_awg_from_warp(awg, protocol)))
}

/// Преобразует доменные параметры маскировки в поле `awg` тела `POST`/`PUT /tunnels`.
pub fn proto_awg_from_warp(a: &WarpAwgParams, protocol: Option<Protocol>) -> ProtoAwgParams {
    if protocol == Some(Protocol::Wg) {
        return ProtoAwgParams::default();
    }
    let (jc, jmin, jmax) = if a.jc > 0 {
        (u32::from(a.jc), u32::from(a.jmin), u32::from(a.jmax))
    } else {
        (0, 0, 0)
    };
    ProtoAwgParams {
        qlen: 0,
        jc,
        jmin,
        jmax,
        s1: 0,
        s2: 0,
        s3: 0,
        s4: 0,
        h1: "1".to_owned(),
        h2: "2".to_owned(),
        h3: "3".to_owned(),
        h4: "4".to_owned(),
        i1: a.i1.clone(),
        i2: a.i2.clone(),
        i3: a.i3.clone(),
        i4: a.i4.clone(),
        i5: a.i5.clone(),
        header_protection_key: String::new(),
        content_padding_addition: a.content_padding.trim().to_owned(),
        rekey_after_time: if a.timing_jitter {
            WARP_REKEY_AFTER_TIME.to_owned()
        } else {
            String::new()
        },
        rekey_timeout: if a.timing_jitter {
            WARP_REKEY_TIMEOUT.to_owned()
        } else {
            String::new()
        },
        reject_after_time: if a.timing_jitter {
            WARP_REJECT_AFTER_TIME.to_owned()
        } else {
            String::new()
        },
        keepalive_timeout: if a.timing_jitter {
            WARP_KEEPALIVE_TIMEOUT.to_owned()
        } else {
            String::new()
        },
        max_handshake_attempts: if a.timing_jitter {
            WARP_MAX_HANDSHAKE_ATTEMPTS.to_owned()
        } else {
            String::new()
        },
        random_trailers: a.random_trailers,
        disable_cookies: a.disable_cookies,
    }
}
