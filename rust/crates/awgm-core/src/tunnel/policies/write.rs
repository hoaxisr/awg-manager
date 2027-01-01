//! Правка политик доступа. Отказы — до первой команды; команды — только разница; сначала ставим, потом снимаем: пустого
//! списка по дороге нет.

use std::collections::BTreeMap;

use awgm_proto::ndms::DESCRIPTION_MAX;
use awgm_proto::policies::{DeviceFailed, PolicyEdit};
use awgm_proto::whole::Lost;
use serde_json::{Map, json};

use super::steps::steps;
use super::*;
use crate::ndms::facade::{GuestError, guest_rci, guest_write};
use crate::ndms::policy::forms;
use crate::ndms::write::{WriteError, tolerate_none};
use crate::tunnel::record::{self, PolicyHold};
use crate::tunnel::supervisor::TunnelError;

/// Столько политик заводила 2.22.x; предел прошивки не замерен.
const MAX: usize = 64;

#[derive(Debug)]
pub enum PolicyError {
    NotFound(String),
    /// Завёл не веб-интерфейс роутера: только чтение.
    NotStandard(String),
    /// Поле тела и почему.
    Invalid(&'static str, String),
    LastExit,
    /// Политику изменили — вот она теперь.
    Stale(Box<Out>),
    Full,
    /// Роутер отверг команду; поставленное до неё осталось. Политика, какой стала, — если прочиталась.
    Partial(Vec<String>, Option<Box<Out>>),
    Ndms(GuestError),
    Store(TunnelError),
}

impl From<RciError> for PolicyError {
    fn from(e: RciError) -> PolicyError {
        PolicyError::Ndms(guest_rci(e))
    }
}

impl From<Lost> for PolicyError {
    fn from(lost: Lost) -> PolicyError {
        PolicyError::Ndms(lost.into())
    }
}

impl Tunnels {
    /// Имя новой политики.
    pub async fn create_policy(&self, description: &str) -> Result<String, PolicyError> {
        let description = checked(description)?;
        let w = self.world();
        let _turn = w.policy_lock.lock().await;
        let list = w.ndms.policies().await?;
        let free = (0..MAX).map(|n| format!("Policy{n}")).find(|n| list.iter().all(|p| p.name != *n));
        let name = free.ok_or(PolicyError::Full)?;
        // Удержание в прежней политике с этим номером вернуло бы туннель в чужую ему новую.
        rehold(w, &name, |_| None).await?;
        let fields = Map::from_iter([("description".to_owned(), json!(description))]);
        write(w, &name, &forms::edit(&name, fields)).await?;
        Ok(name)
    }

    pub async fn edit_policy(&self, name: &str, e: PolicyEdit) -> Result<Out, PolicyError> {
        let description = e.description.as_deref().map(checked).transpose()?;
        let w = self.world();
        let _turn = w.policy_lock.lock().await;
        let (p, was) = found(w, name, &e.rev).await?;
        if let Some(want) = &e.exits {
            let map = w.ndms.ifaces().confirm_all().await?;
            for (n, i) in want.iter().enumerate() {
                if !map.get(i).is_some_and(|i| i.global) {
                    return Err(PolicyError::Invalid("exits", format!("{i:?}: нет такого подключения к интернету")));
                }
                if want[..n].contains(i) {
                    return Err(PolicyError::Invalid("exits", format!("{i:?}: назван дважды")));
                }
            }
            if want.is_empty() && !e.empty && !(was.devices.is_empty() && was.segments.is_empty()) {
                return Err(PolicyError::LastExit);
            }
        }
        let mut fields = Map::new();
        if let Some(d) = description.filter(|d| *d != p.description) {
            fields.insert("description".into(), json!(d));
        }
        if let Some(on) = e.standalone.filter(|on| *on != p.standalone) {
            fields.insert("standalone".into(), forms::standalone(on));
        }
        let mut cmds = Vec::new();
        if !fields.is_empty() {
            cmds.push(forms::edit(name, fields));
        }
        if let Some(mut want) = e.exits {
            let held: Vec<String> = was.exits.into_iter().filter(|x| x.held).map(|x| x.interface).collect();
            let places = want.clone();
            rehold(w, name, move |i| places.iter().position(|x| x == i).map(|n| n as u32)).await?;
            want.retain(|i| !held.contains(i));
            let (put, cut) = steps(&p.permits, &want);
            cmds.extend(put.iter().map(|(i, at)| forms::permit(i, name, *at)));
            cmds.extend(cut.iter().map(|i| forms::deny(i, name)));
        }
        for c in &cmds {
            write(w, name, c).await?;
        }
        fresh(w, name).await.map(|(_, now)| now)
    }

    /// Привязки устройств роутер снимает сам, туннели о возврате в неё забывают.
    pub async fn remove_policy(&self, name: &str, rev: &str) -> Result<(), PolicyError> {
        let w = self.world();
        let _turn = w.policy_lock.lock().await;
        found(w, name, rev).await?;
        write(w, name, &forms::remove(name)).await?;
        rehold(w, name, |_| None).await
    }

    /// Устройства по политикам; `None` — «по умолчанию». Ответ — кому роутер отказал.
    pub async fn set_policy_devices(&self, set: BTreeMap<String, Option<String>>) -> Result<Vec<DeviceFailed>, PolicyError> {
        let set: BTreeMap<String, Option<String>> = set.into_iter().map(|(mac, p)| (mac.to_ascii_lowercase(), p)).collect();
        if let Some(mac) = set.keys().find(|m| !is_mac(m)) {
            return Err(PolicyError::Invalid("set", format!("{mac:?}: не MAC-адрес")));
        }
        let w = self.world();
        let _turn = w.policy_lock.lock().await;
        let (list, bound) = read(w).await?;
        for name in set.values().flatten() {
            editable(&list, name)?;
        }
        let todo: Vec<_> = set.into_iter().filter(|(mac, p)| bound.hosts.get(mac) != p.as_ref()).collect();
        if todo.is_empty() {
            return Ok(Vec::new());
        }
        let cmds: Vec<_> = todo.iter().map(|(mac, p)| forms::device(mac, p.as_deref())).collect();
        match w.ndms.write_batch(&cmds, tolerate_none).await {
            Ok(_) => Ok(Vec::new()),
            Err(WriteError::Batch { failures, .. }) => Ok(failures.into_iter().filter_map(|(i, m)| Some(DeviceFailed { mac: todo.get(i)?.0.clone(), message: refusal(m) })).collect()),
            Err(e) => Err(PolicyError::Ndms(guest_write(e))),
        }
    }
}

fn refusal(m: String) -> String {
    if m.contains("is unregistered") { "сначала зарегистрируйте устройство в Keenetic".into() } else { m }
}

fn is_mac(s: &str) -> bool {
    s.split(':').count() == 6 && s.split(':').all(|b| b.len() == 2 && b.bytes().all(|c| c.is_ascii_hexdigit()))
}

/// Описание: пробелы по краям срезаны.
fn checked(s: &str) -> Result<&str, PolicyError> {
    let s = s.trim();
    let why = if s.is_empty() {
        "название пусто".to_owned()
    } else if s.chars().any(char::is_control) {
        "в названии управляющие символы".to_owned()
    } else if s.len() > DESCRIPTION_MAX {
        format!("название длиннее {DESCRIPTION_MAX} байт")
    } else {
        return Ok(s);
    };
    Err(PolicyError::Invalid("description", why))
}

/// Политика, которую можно править: есть в свежем чтении и заведена веб-интерфейсом роутера.
fn editable<'a>(list: &'a [Policy], name: &str) -> Result<&'a Policy, PolicyError> {
    let p = list.iter().find(|p| p.name == name).ok_or_else(|| PolicyError::NotFound(name.to_owned()))?;
    if p.standard() { Ok(p) } else { Err(PolicyError::NotStandard(name.to_owned())) }
}

async fn fresh(w: &World, name: &str) -> Result<(Policy, Out), PolicyError> {
    let (list, bound) = read(w).await?;
    let p = editable(&list, name)?;
    Ok((p.clone(), view(p, &bound, &w.store.get().tunnels)))
}

/// `fresh`, если это та политика, которую видел человек.
async fn found(w: &World, name: &str, rev: &str) -> Result<(Policy, Out), PolicyError> {
    let (p, now) = fresh(w, name).await?;
    if now.rev == rev { Ok((p, now)) } else { Err(PolicyError::Stale(Box::new(now))) }
}

async fn write(w: &World, name: &str, cmd: &serde_json::Value) -> Result<(), PolicyError> {
    let Err(e) = w.ndms.write(cmd, tolerate_none).await else { return Ok(()) };
    Err(match guest_write(e) {
        GuestError::Rejected(errs) => {
            let now = fresh(w, name).await.ok().map(|(_, now)| Box::new(now));
            PolicyError::Partial(errs.into_iter().map(|(_, m)| m).collect(), now)
        }
        e => PolicyError::Ndms(e),
    })
}

/// Новые места удержанных в политике `name`, по интерфейсу; `None` — возвращать больше некуда.
async fn rehold(w: &World, name: &str, place: impl Fn(&str) -> Option<u32> + Send + 'static) -> Result<(), PolicyError> {
    let name = name.to_owned();
    let edit = move |d: &mut crate::data::CoreData| {
        let moved = |t: &record::Tunnel, h: &PolicyHold| {
            let order = if h.policy == name { place(t.link()?.ndms())? } else { h.order };
            Some(PolicyHold { order, ..h.clone() })
        };
        let all: Vec<_> = d.tunnels.iter().map(|(id, t)| (id.clone(), t.holds().iter().filter_map(|h| moved(t, h)).collect())).collect();
        all.into_iter().try_for_each(|(id, holds)| record::set_holds(d, &id, holds))
    };
    w.store.update(edit).await.map(drop).map_err(|e| PolicyError::Store(e.into()))
}
