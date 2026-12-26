//! `GET /api/system`: что за роутер и сборка.

use axum::Json;
use axum::extract::State;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::App;
use crate::module::disk::ARCH;
use crate::ndms::firmware::Release;

/// Неизменное за жизнь процесса — для `GET /api/system` (system B15).
#[derive(Default)]
pub struct System {
    pub release: Option<Release>,
    /// Старт ядра, секунды Unix.
    pub started: u64,
}

/// Пояс — справочное: занятый NDMS не должен держать весь ответ `/api/system`, его ждёт «Добавить туннель».
pub(super) const OFFSET_TIMEOUT: Duration = Duration::from_secs(3);

/// system B15: что за роутер и сборка. Флагов «какая прошивка» нет — только возможности.
pub(super) async fn system(State(a): State<App>) -> Json<serde_json::Value> {
    let offset = tokio::time::timeout(OFFSET_TIMEOUT, a.tunnels.utc_offset()).await.ok().flatten();
    let r = a.system.release.as_ref();
    Json(serde_json::json!({
        "version": crate::VERSION,
        "arch": ARCH,
        "model": r.map(|r| &r.model),
        "firmware": r.map(|r| format!("{}.{:02}.{}.{}", r.fw.major, r.fw.minor, r.stage, r.build)),
        "time": SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        "offset": offset,
        "startedAt": a.system.started,
        "backends": { "nativewg": r.is_some_and(Release::supports_nativewg), "kernel": a.tunnels.kmod() },
    }))
}
