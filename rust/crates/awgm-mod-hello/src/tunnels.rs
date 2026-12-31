//! Туннель-образец `demo` (MODULES.md §6, BEHAVIOR.md B14–B17). Пути голые: их читает ядро, из панели не видно.
//! Интерфейс настоящий, класса Wireguard: номер выбирает и метку ставит ядро.

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use awgm_proto::body;
use awgm_proto::card::l10n;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::guest_tunnel::{GuestState, GuestTunnel, GuestTunnels, SetEnabled};
use awgm_proto::invalidate::invalidate;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::{CreateIface, IfaceClass};
use awgm_proto::whole::whole;
use awgm_proto::{exit, log};
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use tokio::sync::Mutex;

use crate::NAME;
use crate::api::{St, stored};
use crate::data::{self, Data};

pub const RESOURCE: &str = "hello.tunnels";
pub const TOGGLE_PATH: &str = "/tunnels/{id}/enabled";
const DEMO: &str = "demo";
/// Хук удаления не снял интерфейс; причина — в строке `E`.
const FAILED: u8 = 1;

#[derive(Default)]
pub struct Demo {
    /// Одна смена за раз: пока роутер отвечает, запись под ней не меняется.
    turn: Mutex<()>,
    /// B16: на старте интерфейс не восстановлен.
    broken: AtomicBool,
}

fn demo_id() -> OwnId {
    DEMO.parse().expect("буквы")
}

/// B14.
pub async fn list(State(st): State<St>) -> Json<GuestTunnels> {
    let iface = st.store.get().demo.clone();
    let broken = st.demo.broken.load(Relaxed);
    let (enabled, state, interface) = match iface {
        None => (false, GuestState::Stopped, None),
        Some(_) if broken => (true, GuestState::Error, None),
        id => (true, GuestState::Running, id),
    };
    let note = (state == GuestState::Error).then(|| l10n("Интерфейс не создан, причина в журнале", "No interface, see the log for the reason").into());
    let demo = GuestTunnel { id: demo_id(), name: "Образец".into(), kind: "DEMO".into(), enabled, state, note, interface, href: None };
    Json(GuestTunnels { tunnels: vec![demo] })
}

/// B15: ушедший клиент начатого не обрывает — иначе интерфейс остался бы без записи.
pub async fn toggle(State(st): State<St>, Path(id): Path<String>, b: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    if id != DEMO {
        return Err(Fail::common(Code::NotFound, "нет такого туннеля"));
    }
    let SetEnabled { enabled } = body::json(b)?;
    whole(switch(st, enabled)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn switch(st: St, on: bool) -> Result<(), Fail> {
    let _turn = st.demo.turn.lock().await;
    let next = match (on, st.store.get().demo.clone()) {
        (true, Some(_)) if !st.demo.broken.load(Relaxed) => return Ok(()),
        (true, _) => Some(create(&st.core).await?),
        (false, Some(id)) => {
            st.core.ndms_drop_iface(&id).await?;
            None
        }
        (false, None) => return Ok(()),
    };
    record(&st, next).await?;
    st.demo.broken.store(false, Relaxed);
    invalidate(&st.core, RESOURCE, "toggled").await;
    Ok(())
}

/// B16: включённому туннелю — его интерфейс, где бы он ни пропал. Не вышло — модуль работает, туннель в `error`.
pub async fn restore(st: &St) {
    if st.store.get().demo.is_none() {
        return;
    }
    let done = async { record(st, Some(create(&st.core).await?)).await };
    if let Err(Fail(_, e)) = done.await {
        log::error(format_args!("туннель-образец: интерфейс не восстановлен: {}", e.message));
        st.demo.broken.store(true, Relaxed);
    }
}

async fn record(st: &St, iface: Option<String>) -> Result<(), Fail> {
    let set = move |d: &mut Data| {
        d.demo = iface;
        Ok::<(), Infallible>(())
    };
    stored(st.store.update(set).await).map(drop)
}

async fn create(core: &Core) -> Result<String, CoreError> {
    let want = CreateIface { class: IfaceClass::Wireguard, own_id: demo_id(), description: "Образец".into() };
    core.ndms_ensure_iface(&want).await.map(|(id, _)| id)
}

/// B12: хук удаления. Файл не меняется: с сохранёнными настройками B16 создаст интерфейс заново.
pub async fn uninstall(get: impl Fn(&str) -> Option<String>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => {
            log::error(e);
            return exit::CONFIG;
        }
    };
    let iface = match awgm_store::load::<Data>(env.data_file.clone(), data::HELLO_SCHEMA, |w| log::warn(w)) {
        Ok(store) => store.get().demo.clone(),
        Err(e) => {
            log::warn(format_args!("{e}; интерфейс образца снимет ядро по метке"));
            None
        }
    };
    let Some(id) = iface else { return exit::OK };
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    match core.ndms_drop_iface(&id).await {
        Ok(()) => exit::OK,
        Err(e) => {
            log::error(format_args!("{id} не снят: {e}"));
            FAILED
        }
    }
}

#[cfg(test)]
#[path = "tunnels_tests.rs"]
mod tests;
