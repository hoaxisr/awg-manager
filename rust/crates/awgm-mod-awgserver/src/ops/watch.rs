//! Работа по событиям ядра: уборка сирот (B27) и выходы static NAT (B23). Нужное копится в [`Due`] и делается по
//! поводу; роутер молчал — ждёт следующего события, а не срока.

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, Ordering};

use awgm_proto::events::HookName;
use awgm_proto::log;
use awgm_proto::ndms::IfaceOut;
use tokio::sync::Notify;

use crate::data::{Data, Nat, Server};
use crate::nat;
use crate::ops::discard::unanswered;
use crate::ops::{St, Trail};
use crate::owned::prove;

pub struct Due {
    sweep: AtomicBool,
    exits: Mutex<Exits>,
    event: Notify,
}

struct Exits {
    due: bool,
    /// Ещё не поднятые и не выходы: `ip global` ядро ставит туннелю при первом старте, позже `ifcreated`. `None` —
    /// выходы не сверены.
    young: Option<BTreeSet<String>>,
    /// Чьи события пришли, пока выходы не сверены.
    heard: BTreeSet<String>,
}

impl Due {
    /// Старт: нужно всё.
    pub fn new() -> Due {
        let exits = Exits { due: true, young: None, heard: BTreeSet::new() };
        Due { sweep: AtomicBool::new(true), exits: Mutex::new(exits), event: Notify::new() }
    }

    fn exits(&self) -> MutexGuard<'_, Exits> {
        // Под замком только правка полей: отравить его нечем.
        self.exits.lock().expect("набор цел")
    }

    /// Новое подключение к ядру: пропущенное за время обрыва не повторяется.
    pub fn connected(&self) {
        self.sweep.store(true, Ordering::Relaxed);
        self.exits().due = true;
        self.event.notify_one();
    }

    /// Любое событие интерфейса — повод попробовать отложенное: роутер ожил.
    pub fn iface(&self, id: &str, hook: HookName) {
        let mut exits = self.exits();
        let Exits { due, young, heard } = &mut *exits;
        match (young, hook) {
            // О пропавшем выходе команд не бывает.
            (young, HookName::IfDestroyed) => {
                young.as_mut().map(|young| young.remove(id));
                heard.remove(id);
            }
            (None, _) => drop(heard.insert(id.to_owned())),
            (Some(young), HookName::IfCreated) => {
                young.insert(id.to_owned());
                *due = true;
            }
            (Some(young), HookName::IfLayerChanged | HookName::IfIpChanged) => *due |= young.contains(id),
        }
        drop(exits);
        self.event.notify_one();
    }

    pub async fn event(&self) {
        self.event.notified().await;
    }

    /// Пора ли сверять выходы; `cared` — есть ли у кого. С этого места и до [`Due::seen`] они не сверены: событие,
    /// пришедшее во время чтения списка, — тоже повод.
    fn take_exits(&self, cared: bool) -> bool {
        let mut exits = self.exits();
        let heard = std::mem::take(&mut exits.heard);
        let due = (std::mem::take(&mut exits.due) || !heard.is_empty()) && cared;
        if due {
            exits.young = None;
        }
        due
    }

    /// Сверены по `list`; поднятый без `ip global` — не выход: его события чтения не стоят.
    fn seen(&self, list: &[IfaceOut]) {
        let young: BTreeSet<_> = list.iter().filter(|i| !i.global && !i.link_up).map(|i| i.id.clone()).collect();
        let mut exits = self.exits();
        let missed = |id: &String| young.contains(id) || list.iter().all(|i| i.id != *id);
        exits.due |= std::mem::take(&mut exits.heard).iter().any(missed);
        exits.young = Some(young);
    }
}

/// Выходы сервера бывает нужно править: режим хочет каждого или за модулем числятся поставленные раньше. Принятому
/// (B33) — только после них: `ip static` человека сам модуль не дополняет.
fn cares(data: &Data, server: &Server) -> bool {
    server.nat == Nat::InternetOnly && !data.is_adopted(&server.id) || data.owned.get(&server.id).is_some_and(|o| !o.static_nat.is_empty())
}

/// Сделать отложенное. `None` — делать было нечего, `false` — роутер молчал, остаток ждёт события. Зовётся в свою
/// очередь ([`St::alone`]): сервер, который сейчас создаётся, ещё без записи и выглядит сиротой.
pub async fn tend(st: &St, due: &Due) -> Option<bool> {
    let data = st.store.get();
    let sweep = due.sweep.swap(false, Ordering::Relaxed);
    let servers: Vec<_> = data.servers.iter().filter(|s| cares(&data, s)).collect();
    let exits = due.take_exits(!servers.is_empty());
    if !sweep && !exits {
        return None;
    }
    // Заново — и по событию: `global` в хуках прошивки нет. Повод редкий: новый интерфейс, старт, обрыв.
    let list = match st.core.ndms_interfaces(true).await {
        Ok(list) => list,
        Err(e) => {
            log::warn(format_args!("список интерфейсов роутера не прочитан, уборка и выходы ждут: {e}"));
            due.sweep.fetch_or(sweep, Ordering::Relaxed);
            return Some(false);
        }
    };
    let swept = !sweep || st.sweep(&list).await;
    let mut revised = true;
    if exits {
        due.seen(&list);
        for server in servers {
            revised &= revise(st, &data, &list, server).await;
        }
    }
    due.sweep.fetch_or(!swept, Ordering::Relaxed);
    if !revised {
        due.exits().young = None;
    }
    Some(swept && revised)
}

/// Выходы одного сервера ([`nat::revise`]). `false` — роутер молчал; следующая попытка снова начинает с чтения.
async fn revise(st: &St, data: &Data, list: &[IfaceOut], server: &Server) -> bool {
    let id = &server.id;
    let (Some(own), Some(owned)) = (prove(list, data, id), data.owned.get(id)) else { return true };
    let bound = match st.core.ndms_egress(own.id()).await {
        Ok(bound) => bound,
        Err(e) => {
            log::warn(format_args!("сервер «{}»: выходы не сверены: {e}", server.name));
            return !unanswered(&e);
        }
    };
    let shift = nat::revise(&own, server.nat, list, &bound, &owned.static_nat);
    let mut trail = Trail::default();
    let done = async {
        let exits = trail.nat(st, id, &shift).await?;
        let id = id.clone();
        st.record(move |data| {
            if let Some(owned) = data.owned.get_mut(&id) {
                owned.static_nat = exits;
            }
        })
        .await
    };
    if let Err(fail) = done.await {
        let silent = trail.silent;
        let fail = st.halted(id, trail, fail).await;
        st.note(id, &fail);
        return !silent;
    }
    for (what, exits) in [("выход в интернет и через", shift.new), ("снят прежний выход через", shift.gone)] {
        if !exits.is_empty() {
            log::info(format_args!("сервер «{}»: {what} {}", server.name, exits.join(", ")));
        }
    }
    true
}

#[cfg(test)]
mod tests;
