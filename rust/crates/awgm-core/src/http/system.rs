//! `GET /api/system`: что за роутер и сборка.

use axum::Json;
use axum::extract::State;
use std::time::Duration;

use super::App;
use crate::module::disk::ARCH;
use crate::ndms::firmware::Release;
use crate::run::crash::Crash;
use crate::sys::clock::unix_now;

/// Неизменное за жизнь процесса — для `GET /api/system` (system B15).
#[derive(Default)]
pub struct System {
    pub release: Option<Release>,
    /// Старт ядра, секунды Unix.
    pub started: u64,
    /// Последняя авария ядра с загрузки роутера (B17).
    pub crash: Option<Crash>,
}

/// Пояс — справочное: занятый NDMS не должен держать весь ответ `/api/system`, его ждёт «Добавить туннель».
pub(super) const OFFSET_TIMEOUT: Duration = Duration::from_secs(3);

/// system B15: что за роутер и сборка. Флагов «какая прошивка» нет — только возможности.
pub(super) async fn system(State(a): State<App>) -> Json<serde_json::Value> {
    Json(body(&a).await)
}

pub(crate) async fn body(a: &App) -> serde_json::Value {
    let offset = tokio::time::timeout(OFFSET_TIMEOUT, a.tunnels.utc_offset()).await.ok().flatten();
    let r = a.system.release.as_ref();
    let mut out = serde_json::json!({
        "version": crate::VERSION,
        "arch": ARCH,
        "model": r.map(|r| &r.model),
        "firmware": r.map(|r| format!("{}.{:02}.{}.{}", r.fw.major, r.fw.minor, r.stage, r.build)),
        "time": unix_now(),
        "offset": offset,
        "startedAt": a.system.started,
        "backends": { "nativewg": r.is_some_and(Release::supports_nativewg), "kernel": a.tunnels.kmod() },
    });
    if let Some(c) = &a.system.crash {
        out["crash"] = serde_json::json!(c);
    }
    out
}
