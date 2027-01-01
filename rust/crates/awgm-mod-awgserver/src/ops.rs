//! Операции над серверами: по одной (B4), проверка → NDMS → запись (B5). Каждая доводится до конца, даже
//! если клиент ушёл.

use std::collections::BTreeMap;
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
use tokio::sync::watch::Receiver;

use crate::card;
use crate::data::{Data, Tried};
use crate::diag::Memo;
use crate::live::Live;
use crate::nat::Shift;

pub mod adopt;
pub mod apply;
pub mod create;
pub mod delete;
pub mod discard;
pub mod edit;
pub mod peernets;
pub mod peers;
pub mod toggle;
pub mod watch;

use crate::owned::{OwnedIface, orphans, prove, strays};
use discard::{NO_EXIT, discard, reached, unanswered};
use peernets::Broken;

const RESOURCE: &str = "awgserver.servers";

#[derive(Clone)]
pub struct St {
    pub store: StoreHandle<Data>,
    pub core: Core,
    /// Один замок на модуль, а не на сервер: проверка пересечений читает записи всех.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Отметки «не совпадает с записью» (B25): те же, что в файле, и те, которые в него не легли.
    mismatched: Arc<Mutex<BTreeMap<OwnId, Tried>>>,
    /// Чтение клиентов и накопленный трафик (B29, B30).
    pub live: Arc<Live>,
    /// Закрыт — модуль останавливается.
    pub down: Receiver<()>,
    /// Что панель видела на карточке (B36); `None` — её не спрашивали.
    pub shown: card::Shown,
    /// Что помнит диагностика (B37).
    pub memo: Arc<Memo>,
}

impl St {
    pub fn new(core: Core, store: StoreHandle<Data>, turn: Arc<tokio::sync::Mutex<()>>, live: Live, down: Receiver<()>) -> St {
        let mismatched = Arc::new(Mutex::new(store.get().mismatched.clone()));
        St { store, core, turn, mismatched, live: Arc::new(live), down, shown: Default::default(), memo: Default::default() }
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

    /// [`St::alone`] для правки сервера: отказ шага остаётся в памяти (B37).
    pub async fn alone_on<T: Send + 'static>(&self, server: &OwnId, change: impl Future<Output = Result<T, Fail>> + Send + 'static) -> Result<T, Fail> {
        let (st, id) = (self.clone(), server.clone());
        self.alone(async move { change.await.inspect_err(|fail| st.note(&id, fail)) }).await
    }

    /// Снять сирот (B27) и забыть принятое без записи (B33); `false` — снятие не дошло: роутер молчал.
    async fn sweep(&self, list: &[IfaceOut]) -> bool {
        let mut done = true;
        for id in strays(list, &self.store.get()) {
            adopt::unadopt(&self.core, id).await;
        }
        for iface in orphans(list, &self.store.get()) {
            done &= !discard(&self.core, &iface).await.is_err_and(|e| unanswered(&e));
        }
        done
    }

    /// Записи о сервере больше нет.
    async fn forget(&self, server: &OwnId) -> Result<(), Fail> {
        let gone = server.clone();
        self.record(move |data| data.forget(&gone)).await?;
        self.marks().remove(server);
        Ok(())
    }

    pub fn is_mismatched(&self, server: &OwnId) -> bool {
        self.marks().contains_key(server)
    }

    /// Роутер мог измениться, а запись — нет; `note` — что осталось за модулем. Отметка ложится в файл: перезапуск
    /// модуля роутер не чинит.
    async fn mark(&self, server: &OwnId, note: impl FnOnce(&mut Tried)) {
        note(self.marks().entry(server.clone()).or_default());
        let all = self.marks().clone();
        if let Err(fail) = self.record(move |data| data.mismatched = all).await {
            log::warn(format_args!("сервер {server}: отметка «не совпадает с записью» не записана: {}", fail.1.message));
        }
        self.changed("mismatch").await;
    }

    /// Отказ правки клиента или его маршрутов: отметка, если роутер мог разойтись с записью; отказ шага — ещё и в
    /// журнал (B40).
    async fn broken(&self, server: &OwnId, Broken { fail, unsure }: Broken) -> Fail {
        if unsure {
            self.mark(server, |_| ()).await;
        }
        named(server, fail)
    }

    /// Отказ правки сервера: что она успела поставить, снимет «Применить заново».
    async fn halted(&self, server: &OwnId, trail: Trail, fail: Fail) -> Fail {
        if trail.touched {
            self.mark(server, |tried| {
                tried.nat |= trail.nat;
                tried.policy |= trail.policy;
            })
            .await;
        }
        named(server, fail)
    }

    pub async fn changed(&self, reason: &str) {
        invalidate(&self.core, RESOURCE, reason).await;
        card::refresh(self, reason).await;
    }

    fn marks(&self) -> MutexGuard<'_, BTreeMap<OwnId, Tried>> {
        // Под замком только вставка, снятие и чтение: отравить его нечем.
        self.mismatched.lock().expect("отметки целы")
    }

    async fn record(&self, change: impl FnOnce(&mut Data) + Send + 'static) -> Result<(), Fail> {
        record(&self.store, change).await
    }
}

/// Правка файла данных.
pub async fn record(store: &StoreHandle<Data>, change: impl FnOnce(&mut Data) + Send + 'static) -> Result<(), Fail> {
    let done = store.update(|data| {
        change(data);
        Ok::<_, std::convert::Infallible>(())
    });
    match done.await {
        Ok(_) => Ok(()),
        Err(UpdateError::Rejected(never)) => match never {},
        Err(e @ (UpdateError::Io(_) | UpdateError::Closed)) => Err(at("record", Fail::common(Code::Internal, e.to_string()))),
    }
}

/// Отказ шага — ещё и в журнал.
fn named(server: &OwnId, fail: Fail) -> Fail {
    if let Some(step) = fail.1.details.as_ref().and_then(|d| d["step"].as_str()) {
        log::warn(format_args!("сервер {server}: отказ на шаге {step}: {}", fail.1.message));
    }
    fail
}

/// Свой интерфейс сервера по свежему списку (B2); нет его — команд не будет.
async fn on_router(st: &St, data: &Data, server: &OwnId) -> Result<OwnedIface, Fail> {
    proved(&st.core.ndms_interfaces(true).await?, data, server)
}

fn proved(list: &[IfaceOut], data: &Data, server: &OwnId) -> Result<OwnedIface, Fail> {
    prove(list, data, server)
        .ok_or_else(|| Fail::module(409, "awgserver.not_on_router", "сервера нет на роутере: его интерфейс удалён или больше не наш"))
}

pub fn no_random(e: io::Error) -> Fail {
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
pub fn at(step: &str, fail: impl Into<Fail>) -> Fail {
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

/// След правки из нескольких команд (B5): о поставленном запись ещё не знает.
#[derive(Default)]
struct Trail {
    /// До роутера дошла хоть одна.
    touched: bool,
    /// Роутер молчал: повтор имеет смысл.
    silent: bool,
    nat: bool,
    policy: bool,
}

impl Trail {
    /// Итог команды; отказ называет шаг.
    fn note<T>(&mut self, step: &str, sent: Result<T, CoreError>) -> Result<T, Fail> {
        self.touched |= sent.as_ref().err().is_none_or(reached);
        self.silent |= sent.as_ref().err().is_some_and(unanswered);
        sent.map_err(|e| at(step, e))
    }

    async fn write(&mut self, core: &Core, step: &str, cmds: Vec<Value>) -> Result<(), Fail> {
        self.send(core, step, cmds, &[]).await.map(drop)
    }

    /// Привязка политики или её снятие ([`crate::policy::shift`]).
    async fn policy(&mut self, core: &Core, command: Option<Value>) -> Result<(), Fail> {
        self.policy |= command.is_some();
        self.write(core, "policy", command.into_iter().collect()).await
    }

    /// Ответы — по одному на команду. Пустой набор ядро отвергает: он не посылается.
    async fn send(&mut self, core: &Core, step: &str, cmds: Vec<Value>, tolerate: &[&str]) -> Result<Vec<Value>, Fail> {
        if cmds.is_empty() {
            return Ok(Vec::new());
        }
        let tolerate = tolerate.iter().map(|t| (*t).to_owned()).collect();
        self.note(step, core.ndms_write(&WriteReq { cmds, tolerate }).await).map(|answer| answer.replies)
    }

    /// Переход NAT; ответ — выходы модуля после него. Новые ложатся в запись раньше команды: ответа на неё может не
    /// быть, а `ip static` без записи стал бы чужим.
    async fn nat(&mut self, st: &St, server: &OwnId, shift: &Shift) -> Result<Vec<String>, Fail> {
        if !shift.new.is_empty() {
            let (id, new) = (server.clone(), shift.new.clone());
            st.record(move |data| {
                if let Some(owned) = data.owned.get_mut(&id) {
                    let fresh: Vec<_> = new.into_iter().filter(|to| !owned.static_nat.contains(to)).collect();
                    owned.static_nat.extend(fresh);
                }
            })
            .await?;
        }
        self.nat |= shift.full;
        self.write(&st.core, "nat", shift.set.clone()).await?;
        let replies = self.send(&st.core, "nat", shift.unset.clone(), &[NO_EXIT]).await?;
        // Выход исчез между списком и командой: строка вернётся вместе с ним.
        let lost = shift.gone.iter().zip(&replies).filter(|(_, reply)| reply.to_string().to_lowercase().contains(NO_EXIT));
        Ok(shift.exits.iter().chain(lost.map(|(to, _)| to)).cloned().collect())
    }
}
