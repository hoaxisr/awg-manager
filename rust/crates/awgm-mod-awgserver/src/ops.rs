//! Операции над серверами: по одной (B4), проверка → NDMS → запись (B5). Каждая доводится до конца, даже
//! если клиент ушёл.

use std::collections::BTreeSet;
use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::{IfaceOut, WriteReq};
use awgm_proto::whole::whole;
use awgm_store::{StoreHandle, UpdateError};
use serde_json::{Map, Value};
use tokio::sync::watch;

use crate::data::Data;
use crate::live::Live;
use crate::owned::orphans;

pub mod create;
pub mod delete;
pub mod discard;
pub mod edit;
pub mod peernets;
pub mod peers;
pub mod toggle;

use crate::owned::{OwnedIface, prove};
use discard::{discard, reached, unanswered};
use peernets::Broken;

const RESOURCE: &str = "awgserver.servers";

#[derive(Clone)]
pub struct St {
    pub store: StoreHandle<Data>,
    pub core: Core,
    /// Один замок на модуль, а не на сервер: проверка пересечений читает записи всех.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Серверы, у которых правка прошла частично (B25). Живёт до удаления сервера или перезапуска модуля.
    mismatched: Arc<Mutex<BTreeSet<OwnId>>>,
    /// Чтение клиентов и накопленный трафик (B29, B30).
    pub live: Arc<Live>,
    /// Закрыт — модуль останавливается.
    pub down: watch::Receiver<()>,
}

impl St {
    pub fn new(core: Core, store: StoreHandle<Data>, turn: Arc<tokio::sync::Mutex<()>>, live: Live, down: watch::Receiver<()>) -> St {
        St { store, core, turn, mismatched: Arc::default(), live: Arc::new(live), down }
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

    /// Снять сирот (B27); `false` — роутер молчал: не прочитан список или не дошло снятие. Замок: сервер, который
    /// сейчас создаётся, ещё без записи и выглядит сиротой.
    pub async fn sweep(&self) -> bool {
        let _turn = self.turn.lock().await;
        let list = match self.core.ndms_interfaces(true).await {
            Ok(list) => list,
            Err(e) => {
                log::warn(format_args!("серверы без записи не искались: {e}"));
                return false;
            }
        };
        let mut done = true;
        for iface in orphans(&list, &self.store.get()) {
            done &= !discard(&self.core, &iface).await.is_err_and(|e| unanswered(&e));
        }
        done
    }

    pub fn is_mismatched(&self, server: &OwnId) -> bool {
        self.marks().contains(server)
    }

    /// Роутер мог измениться, а запись — нет.
    async fn mismatch(&self, server: &OwnId) {
        self.marks().insert(server.clone());
        self.changed("mismatch").await;
    }

    /// Отказ правки клиента или его маршрутов: отметка, если роутер мог разойтись с записью; отказ шага — ещё и в
    /// журнал (B40).
    async fn broken(&self, server: &OwnId, Broken { fail, unsure }: Broken) -> Fail {
        if unsure {
            self.mismatch(server).await;
        }
        if let Some(step) = fail.1.details.as_ref().and_then(|d| d["step"].as_str()) {
            log::warn(format_args!("сервер {server}: отказ на шаге {step}: {}", fail.1.message));
        }
        fail
    }

    pub async fn changed(&self, reason: &str) {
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

/// Свой интерфейс сервера по свежему списку (B2); нет его — команд не будет.
async fn on_router(st: &St, data: &Data, server: &OwnId) -> Result<OwnedIface, Fail> {
    proved(&st.core.ndms_interfaces(true).await?, data, server)
}

fn proved(list: &[IfaceOut], data: &Data, server: &OwnId) -> Result<OwnedIface, Fail> {
    prove(list, data, server)
        .ok_or_else(|| Fail::module(409, "awgserver.not_on_router", "сервера нет на роутере: его интерфейс удалён или больше не наш"))
}

fn no_random(e: io::Error) -> Fail {
    Fail::common(Code::Internal, format!("/dev/urandom: {e}"))
}

/// NDMS в отказе цитирует значение, а в команде есть ключи (B7).
fn without_secrets(fail: Fail, secrets: &[&str]) -> Fail {
    let clean = |text: String| {
        secrets.iter().filter(|k| !k.is_empty()).fold(text, |text, key| text.replace(key, "<ключ>"))
    };
    let Fail(status, mut body) = fail;
    body.message = clean(body.message);
    // В base64 и в замене нет знаков, которые JSON экранирует: разбор возвращает то же дерево.
    body.details = body.details.map(|d| clean(d.to_string()).parse().expect("JSON остался JSON"));
    Fail(status, body)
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
    Trail::default().write(core, step, cmds).await
}

/// След правки из нескольких команд: дошла ли до роутера хоть одна (B5).
#[derive(Default)]
struct Trail(bool);

impl Trail {
    fn touched(&self) -> bool {
        self.0
    }

    /// Итог команды; отказ называет шаг.
    fn note<T>(&mut self, step: &str, sent: Result<T, CoreError>) -> Result<T, Fail> {
        self.0 |= sent.as_ref().err().is_none_or(reached);
        sent.map_err(|e| at(step, e))
    }

    async fn write(&mut self, core: &Core, step: &str, cmds: Vec<Value>) -> Result<(), Fail> {
        if cmds.is_empty() {
            return Ok(());
        }
        self.note(step, core.ndms_write(&WriteReq { cmds, tolerate: Vec::new() }).await).map(drop)
    }
}
