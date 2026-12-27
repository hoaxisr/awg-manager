//! События потоков в пределах 16 КиБ.

use super::*;
use crate::scanner::Hit;
use crate::warp::AwgParams;

/// Потолок тела события `POST /events` в ядре (`MODULES.md` §2).
pub const MAX_EVENT_BODY_BYTES: usize = 16 * 1024;

fn truncate_utf8_bytes(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

fn try_stream_event<T: Serialize>(stream: &str, payload: &T) -> Option<Publish> {
    let data = serde_json::to_value(payload).ok()?;
    let p = Publish::Stream {
        stream: stream.to_owned(),
        data,
    };
    serde_json::to_vec(&p)
        .ok()
        .filter(|v| v.len() <= MAX_EVENT_BODY_BYTES)
        .map(|_| p)
}

/// Единый построитель событий потоков с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
///
/// Если исходный снимок не помещается, двоичным поиском подбирает максимальное число элементов
/// `0..item_count`, помечает `truncated = true` через `apply_len`, а при переполнении даже с 0
/// элементов применяет запасное усечение `fallback_shrink` (текст ошибки / `awg`).
fn bounded_stream_event<T: Serialize + Clone>(
    stream: &str,
    status: &T,
    item_count: usize,
    apply_len: impl Fn(&T, usize) -> T,
    fallback_shrink: impl Fn(&mut T) -> bool,
) -> Option<Publish> {
    if let Some(p) = try_stream_event(stream, status) {
        return Some(p);
    }
    if item_count > 0 {
        let mut lo = 0usize;
        let mut hi = item_count - 1;
        let mut best: Option<Publish> = None;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let cand = apply_len(status, mid);
            if let Some(p) = try_stream_event(stream, &cand) {
                best = Some(p);
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        if best.is_some() {
            return best;
        }
    }
    let mut trimmed = apply_len(status, 0);
    while fallback_shrink(&mut trimmed) {
        if let Some(p) = try_stream_event(stream, &trimmed) {
            return Some(p);
        }
    }
    try_stream_event(stream, &trimmed)
}

/// Запасное усечение: сначала длинный текст ошибки. `false` — резать в нём нечего.
fn shrink_error(error: &mut String) -> bool {
    if error.len() <= 256 {
        return false;
    }
    truncate_utf8_bytes(error, 256);
    true
}

/// Части статуса с находками, которые режет усечение: находки, отметка, текст ошибки, маскировка.
type HitParts<'a> = (
    &'a mut Vec<Hit>,
    &'a mut bool,
    &'a mut String,
    &'a mut Option<AwgParams>,
);

/// Событие статуса с находками: сначала режутся они, затем текст ошибки и маскировка.
fn bounded_hits_event<T: Serialize + Clone>(
    stream: &str,
    status: &T,
    hits: usize,
    parts: fn(&mut T) -> HitParts<'_>,
) -> Option<Publish> {
    bounded_stream_event(
        stream,
        status,
        hits,
        |base, keep| {
            let mut s = base.clone();
            let (hits, truncated, ..) = parts(&mut s);
            hits.truncate(keep);
            *truncated = true;
            s
        },
        |s| {
            let (_, truncated, error, awg) = parts(s);
            *truncated = true;
            shrink_error(error) || awg.take().is_some()
        },
    )
}

/// Собирает событие потока `freevpn.scan` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_scan_stream_event(status: &ScanStatus) -> Option<Publish> {
    bounded_hits_event(crate::api::STREAM_SCAN, status, status.hits.len(), |s| {
        (&mut s.hits, &mut s.truncated, &mut s.error, &mut s.awg)
    })
}

/// Собирает событие потока `freevpn.find_junk` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_find_junk_stream_event(status: &FindJunkStatus) -> Option<Publish> {
    bounded_stream_event(
        crate::api::STREAM_FIND_JUNK,
        status,
        status.attempts.len(),
        |base, keep| {
            let mut s = base.clone();
            let drop_prefix = s.attempts.len().saturating_sub(keep);
            s.attempts.drain(..drop_prefix);
            s.truncated = true;
            s
        },
        |s| {
            s.truncated = true;
            shrink_error(&mut s.error)
        },
    )
}

/// Собирает событие потока `freevpn.get_warp` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_get_warp_stream_event(status: &GetWarpStatus) -> Option<Publish> {
    bounded_hits_event(crate::api::STREAM_GET_WARP, status, status.hits.len(), |s| {
        (&mut s.hits, &mut s.truncated, &mut s.error, &mut s.selected_awg)
    })
}

async fn publish_stream_event(core: &Core, stream: &str, event: Option<Publish>) {
    let Some(p) = event else {
        log::warn(format_args!(
            "событие потока {stream} превышает 16 КиБ и пропущено"
        ));
        return;
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!("поток {stream} не опубликован: {e}"));
    }
}

pub async fn publish_scan_stream(core: &Core, status: &ScanStatus) {
    publish_stream_event(core, crate::api::STREAM_SCAN, bounded_scan_stream_event(status)).await;
}

pub async fn publish_find_junk_stream(core: &Core, status: &FindJunkStatus) {
    publish_stream_event(
        core,
        crate::api::STREAM_FIND_JUNK,
        bounded_find_junk_stream_event(status),
    )
    .await;
}

pub async fn publish_get_warp_stream(core: &Core, status: &GetWarpStatus) {
    publish_stream_event(
        core,
        crate::api::STREAM_GET_WARP,
        bounded_get_warp_stream_event(status),
    )
    .await;
}
