//! Ручки пакета FIRC (B31): установка и обновление через `opkg`. Ответ — в конце операции; ход виден
//! в `op` статуса, обрыв клиента её не отменяет (B33).

use std::sync::Arc;

use awgm_mod_firc::Action;
use awgm_proto::fail::Fail;
use axum::extract::State;
use axum::http::StatusCode;

use crate::api::{St, operation};

pub async fn install(State(st): State<St>) -> Result<StatusCode, Fail> {
    let packages = Arc::clone(&st.packages);
    operation(st, Action::Install, move |m, op| m.install_package(&packages, op)).await
}

pub async fn upgrade(State(st): State<St>) -> Result<StatusCode, Fail> {
    let packages = Arc::clone(&st.packages);
    operation(st, Action::Upgrade, move |m, op| m.upgrade_package(&packages, op)).await
}
