//! Потоковая загрузка стороннего компонента из локального файла: `POST /api/modules/probe-file`.

use std::io::Write;
use std::sync::atomic::Ordering;
use std::time::Duration;

use awgm_proto::error::Code;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use http_body_util::BodyExt;
use tokio::sync::mpsc;
use tokio::task::spawn_blocking;
use tokio::time::{Instant, timeout_at};

use super::{ApiError, App, refused};
use crate::module::disk;
use crate::module::install::{FETCH_BOUND, THIRD_ARCHIVE_MAX, Upload};

/// Предел простоя между фрагментами тела: «тихий» обрыв сети не держит слот установщика вечно.
pub(crate) const UPLOAD_IDLE_BOUND: Duration = Duration::from_secs(60);
/// Общий предел времени приёма тела — наравне с `FETCH_BOUND`.
pub(crate) const UPLOAD_TOTAL_BOUND: Duration = FETCH_BOUND;

fn is_octet_stream(header: Option<&str>) -> bool {
    header
        .and_then(|v| v.split(';').next())
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/octet-stream"))
}

fn too_large() -> ApiError {
    ApiError::new(Code::BodyTooLarge, format!("файл архива длиннее {THIRD_ARCHIVE_MAX} байт"))
}

fn io_error(e: std::io::Error) -> ApiError {
    if e.kind() == std::io::ErrorKind::StorageFull {
        return ApiError::new(Code::NoSpace, "закончилось место");
    }
    ApiError::new(Code::Internal, e.to_string())
}

/// Принять сырой `.tar.zst` потоком на носитель (без накопления архива в памяти) и передать
/// штатной цепочке `probe` → `pending` → `confirm`/`cancel`.
pub(super) async fn probe_file(State(a): State<App>, req: Request) -> Result<StatusCode, ApiError> {
    if !is_octet_stream(req.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok())) {
        return Err(ApiError::new(Code::InvalidBody, "нужен Content-Type: application/octet-stream"));
    }
    if let Some(len) = req.headers().get(CONTENT_LENGTH) {
        let len: u64 = len
            .to_str()
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| ApiError::new(Code::InvalidBody, "некорректный Content-Length"))?;
        if len == 0 {
            return Err(ApiError::new(Code::InvalidBody, "пустое тело запроса: нужен архив .tar.zst"));
        }
        if len > THIRD_ARCHIVE_MAX {
            return Err(too_large());
        }
    }
    let mut upload = a.installer.begin_upload().map_err(|e| refused("", e))?;
    let mut body = req.into_body();
    let (modules, path, live) = (upload.modules().to_path_buf(), upload.path().to_path_buf(), upload.live());
    let file = spawn_blocking(move || {
        if !live.load(Ordering::Acquire) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "загрузка отменена"));
        }
        let f = disk::create_upload(&modules, &path)?;
        if !live.load(Ordering::Acquire) {
            drop(f);
            let _ = std::fs::remove_file(&path);
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "загрузка отменена"));
        }
        Ok(f)
    })
    .await
    .unwrap_or_else(|e| Err(std::io::Error::other(e)))
    .map_err(io_error)?;
    if upload.is_cancelled() {
        return Err(ApiError::new(Code::Conflict, "загрузка отменена"));
    }
    let (tx, mut rx) = mpsc::channel::<Bytes>(2);
    let writer = spawn_blocking(move || -> std::io::Result<()> {
        let mut f = std::io::BufWriter::new(file);
        while let Some(chunk) = rx.blocking_recv() {
            f.write_all(&chunk)?;
        }
        f.flush()
    });
    let res = stream_body(&mut body, &mut upload, tx).await;
    let wrote = writer.await.unwrap_or_else(|e| Err(std::io::Error::other(e)));
    match (res, wrote) {
        (Ok(()), Ok(())) => {
            upload.finish().map_err(|e| refused("", e))?;
            Ok(StatusCode::ACCEPTED)
        }
        (Err(e), Ok(())) => Err(e),
        (_, Err(io)) => Err(io_error(io)),
    }
}

async fn stream_body(body: &mut axum::body::Body, upload: &mut Upload, tx: mpsc::Sender<Bytes>) -> Result<(), ApiError> {
    let mut total = 0u64;
    let total_deadline = Instant::now() + UPLOAD_TOTAL_BOUND;
    loop {
        let step_deadline = (Instant::now() + UPLOAD_IDLE_BOUND).min(total_deadline);
        let next = tokio::select! {
            biased;
            _ = upload.cancelled() => return Err(ApiError::new(Code::Conflict, "загрузка отменена")),
            r = timeout_at(step_deadline, body.frame()) => match r {
                Ok(frame) => frame,
                Err(_) => return Err(ApiError::new(Code::InvalidBody, "время приёма тела запроса вышло")),
            },
        };
        let Some(frame) = next else { break };
        let frame = frame.map_err(|e| ApiError::new(Code::InvalidBody, format!("ошибка чтения тела запроса: {e}")))?;
        let Ok(data) = frame.into_data() else { continue };
        if data.is_empty() {
            continue;
        }
        total = total.saturating_add(data.len() as u64);
        if total > THIRD_ARCHIVE_MAX {
            return Err(too_large());
        }
        // Писатель завершился с ошибкой диска (например, ENOSPC) — её вернёт `writer.await`.
        if tx.send(data).await.is_err() {
            return Ok(());
        }
    }
    if total == 0 {
        return Err(ApiError::new(Code::InvalidBody, "пустое тело запроса: нужен архив .tar.zst"));
    }
    Ok(())
}
