//! Пускать ли запрос к `/v1/*` (B16): решается до обращения к сокету `fircd`.

use awgm_mod_firc::{Failure, Owner, PackageInfo};
use axum::http::Method;

/// Пакет не готов (B4) — отказ всему; владелец — пользователь (B32) — только чтение. `POST` без
/// записи (предпросмотр, проба) туда же: чужому `fircd` панель работы не задаёт.
pub fn admit(package: &PackageInfo, owner: Owner, method: &Method) -> Result<(), Failure> {
    if !matches!(package, PackageInfo::Ready { .. }) {
        return Err(Failure::not_ready(package));
    }
    if owner == Owner::User && !matches!(*method, Method::GET | Method::HEAD) {
        return Err(Failure::owner_user("правка"));
    }
    Ok(())
}
