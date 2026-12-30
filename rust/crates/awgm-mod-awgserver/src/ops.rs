//! Операции над серверами: по одной (B4), проверка → NDMS → запись (B5). Каждая доводится до конца, даже
//! если клиент ушёл.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use awgm_proto::core::Core;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::WriteReq;
use awgm_proto::whole::whole;
use awgm_store::{StoreHandle, UpdateError};
use serde_json::{Map, Value};

use crate::data::Data;
use crate::forms;
use crate::owned::{OwnedIface, orphans};

pub mod create;
pub mod delete;
pub mod toggle;

pub const RESOURCE: &str = "awgserver.servers";

#[derive(Clone)]
pub struct St {
    pub store: StoreHandle<Data>,
    pub core: Core,
    /// Один замок на модуль, а не на сервер: проверка пересечений читает записи всех.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Серверы, у которых правка прошла частично (B25). Живёт до успешной правки или перезапуска модуля.
    mismatched: Arc<Mutex<BTreeSet<OwnId>>>,
}

impl St {
    pub fn new(core: Core, store: StoreHandle<Data>, turn: Arc<tokio::sync::Mutex<()>>) -> St {
        St { store, core, turn, mismatched: Arc::default() }
    }

    /// Правка в свою очередь.
    pub async fn alone<T: Send + 'static>(&self, change: impl Future<Output = Result<T, Fail>> + Send + 'static) -> Result<T, Fail> {
        let turn = self.turn.clone();
        whole(async move {
            let _turn = turn.lock().await;
            change.await
        })
        .await
    }

    pub fn is_mismatched(&self, server: &OwnId) -> bool {
        self.marks().contains(server)
    }

    /// Роутер мог измениться, а запись — нет.
    async fn mismatch(&self, server: &OwnId) {
        self.marks().insert(server.clone());
        self.changed("mismatch").await;
    }

    async fn changed(&self, reason: &str) {
        invalidate(&self.core, RESOURCE, reason).await;
    }

    fn marks(&self) -> MutexGuard<'_, BTreeSet<OwnId>> {
        // Под замком только вставка, снятие и чтение: отравить его нечем.
        self.mismatched.lock().expect("отметки целы")
    }

    async fn record(&self, change: impl FnOnce(&mut Data) + Send + 'static) -> Result<(), Fail> {
        let done = self.store.update(|data| {
            change(data);
            Ok::<_, std::convert::Infallible>(())
        });
        match done.await {
            Ok(_) => Ok(()),
            Err(UpdateError::Rejected(never)) => match never {},
            Err(e @ (UpdateError::Io(_) | UpdateError::Closed)) => Err(at("record", Fail::common(Code::Internal, e.to_string()))),
        }
    }
}

/// Отказ с названием шага (B5); остальное в `details` — от ядра.
fn at(step: &str, fail: impl Into<Fail>) -> Fail {
    let mut fail = fail.into();
    let mut details = match fail.1.details.take() {
        Some(Value::Object(details)) => details,
        _ => Map::new(),
    };
    details.insert("step".into(), step.into());
    fail.with_details(details.into())
}

async fn write(core: &Core, step: &str, cmds: Vec<Value>) -> Result<(), Fail> {
    core.ndms_write(&WriteReq { cmds, tolerate: Vec::new() }).await.map_err(|e| at(step, e))?;
    Ok(())
}

/// Снять сирот (B27); `true` — было что снимать.
pub async fn sweep(core: &Core, data: &Data) -> bool {
    let list = core.ndms_interfaces(true).await.unwrap_or_else(|e| {
        log::warn(format_args!("серверы без записи не искались: {e}"));
        Vec::new()
    });
    let left = orphans(&list, data);
    for iface in &left {
        discard(core, iface).await;
    }
    !left.is_empty()
}

/// Снять сервер с роутера без записи о нём: откат создания и сироты (B8, B27). Привязки, которые не
/// снялись, интерфейс не держат: сервер без записи хуже строки `ip nat` без интерфейса. Отказы — в журнал.
async fn discard(core: &Core, iface: &OwnedIface) {
    let unbound = async {
        let cmds = forms::unbind(iface, &core.ndms_egress(iface.id()).await?);
        if cmds.is_empty() { Ok(()) } else { write(core, "unbind", cmds).await }
    };
    if let Err(e) = unbound.await {
        log::warn(format_args!("{}: привязки не сняты: {}", iface.id(), e.1.message));
    }
    match core.ndms_delete_iface(iface.id()).await {
        Ok(()) => log::info(format_args!("{} снят: сервера нет в записях", iface.id())),
        Err(e) => log::warn(format_args!("{} не снят: {e}", iface.id())),
    }
}
