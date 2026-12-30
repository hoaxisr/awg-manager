//! Работа по событиям ядра: уборка сирот (B27) и выходы режима «только интернет» (B23). Нужное копится в [`Due`] и
//! делается по поводу; роутер молчал — ждёт следующего события, а не срока.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use awgm_proto::events::HookName;
use awgm_proto::log;
use awgm_proto::ndms::{IfaceOut, WriteReq};
use tokio::sync::Notify;

use crate::data::{Data, Nat, Server};
use crate::forms;
use crate::nat::lacking;
use crate::ops::discard::unanswered;
use crate::ops::{St, Trail};
use crate::owned::prove;

pub struct Due {
    sweep: AtomicBool,
    exits: AtomicBool,
    /// Ещё не поднятые и не выходы: `ip global` ядро ставит туннелю при первом старте, позже `ifcreated`.
    young: Mutex<BTreeSet<String>>,
    event: Notify,
}

impl Due {
    /// Старт: нужно всё.
    pub fn new() -> Due {
        Due { sweep: AtomicBool::new(true), exits: AtomicBool::new(true), young: Mutex::default(), event: Notify::new() }
    }

    /// Новое подключение к ядру: пропущенное за время обрыва не повторяется.
    pub fn connected(&self) {
        self.sweep.store(true, Ordering::Relaxed);
        self.exits.store(true, Ordering::Relaxed);
        self.event.notify_one();
    }

    /// Любое событие интерфейса — повод попробовать отложенное: роутер ожил.
    pub fn iface(&self, id: &str, hook: HookName) {
        // Под замком только правка набора: отравить его нечем.
        let mut young = self.young.lock().expect("набор цел");
        match hook {
            HookName::IfCreated => drop(young.insert(id.to_owned())),
            // О пропавшем выходе команд не бывает.
            HookName::IfDestroyed => drop(young.remove(id)),
            HookName::IfLayerChanged | HookName::IfIpChanged => {}
        }
        if young.contains(id) {
            self.exits.store(true, Ordering::Relaxed);
        }
        self.event.notify_one();
    }

    pub async fn event(&self) {
        self.event.notified().await;
    }

    /// Поднятый без `ip global` — не выход: его события чтения не стоят.
    fn seen(&self, list: &[IfaceOut]) {
        let young = list.iter().filter(|i| !i.global && !i.link_up).map(|i| i.id.clone()).collect();
        *self.young.lock().expect("набор цел") = young;
    }
}

/// Сделать отложенное. `None` — делать было нечего, `false` — роутер молчал, остаток ждёт события. Замок держится
/// всё время: сервер, который сейчас создаётся, ещё без записи и выглядит сиротой.
pub async fn tend(st: &St, due: &Due) -> Option<bool> {
    let _turn = st.turn.lock().await;
    let data = st.store.get();
    let sweep = due.sweep.swap(false, Ordering::Relaxed);
    let servers: Vec<_> = data.servers.iter().filter(|s| s.nat == Nat::InternetOnly).collect();
    let exits = due.exits.swap(false, Ordering::Relaxed) && !servers.is_empty();
    if !sweep && !exits {
        return None;
    }
    // Заново — и по событию: `global` в хуках прошивки нет. Повод редкий: новый интерфейс, старт, обрыв.
    let list = match st.core.ndms_interfaces(true).await {
        Ok(list) => list,
        Err(e) => {
            log::warn(format_args!("список интерфейсов роутера не прочитан, уборка и выходы ждут: {e}"));
            due.sweep.fetch_or(sweep, Ordering::Relaxed);
            due.exits.fetch_or(exits, Ordering::Relaxed);
            return Some(false);
        }
    };
    let swept = !sweep || st.sweep(&list).await;
    let mut widened = true;
    if exits {
        due.seen(&list);
        for server in servers {
            widened &= widen(st, &data, &list, server).await;
        }
    }
    due.sweep.fetch_or(!swept, Ordering::Relaxed);
    due.exits.fetch_or(!widened, Ordering::Relaxed);
    Some(swept && widened)
}

/// Недостающие `ip static` одного сервера: только добавить, снимает правка и «Применить заново». `false` — роутер
/// молчал; следующая попытка снова начинает с чтения.
async fn widen(st: &St, data: &Data, list: &[IfaceOut], server: &Server) -> bool {
    let id = &server.id;
    let Some(own) = prove(list, data, id) else { return true };
    let bound = match st.core.ndms_egress(own.id()).await {
        Ok(bound) => bound,
        Err(e) => {
            log::warn(format_args!("сервер «{}»: выходы не сверены: {e}", server.name));
            return !unanswered(&e);
        }
    };
    let new: Vec<_> = lacking(list, &bound).into_iter().map(str::to_owned).collect();
    if new.is_empty() {
        return true;
    }
    // В запись — и то, что встало раньше, а ответа о нём не было.
    let mut placed: BTreeSet<_> = st.placed(data, id).into_iter().filter(|to| bound.r#static.contains(to)).collect();
    placed.extend(data.owned.get(id).into_iter().flat_map(|o| &o.static_nat).chain(&new).cloned());
    let mut trail = Trail::default();
    trail.tried.exits.extend(new.iter().cloned());
    let cmds = new.iter().map(|to| forms::static_nat(&own, to)).collect();
    let sent = st.core.ndms_write(&WriteReq { cmds, tolerate: Vec::new() }).await;
    let silent = sent.as_ref().err().is_some_and(unanswered);
    let done = async {
        trail.note("nat", sent)?;
        let id = id.clone();
        st.record(move |data| {
            if let Some(owned) = data.owned.get_mut(&id) {
                owned.static_nat = placed.into_iter().collect();
            }
        })
        .await
    };
    if let Err(fail) = done.await {
        st.halted(id, trail, fail).await;
        return !silent;
    }
    log::info(format_args!("сервер «{}»: выход в интернет и через {}", server.name, new.join(", ")));
    true
}

#[cfg(test)]
mod tests;
