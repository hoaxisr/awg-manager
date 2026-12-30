//! NAT сервера (B23): `ip nat` и `ip static` на выходы роутера. Команды — только разница со стоящим.

use awgm_proto::fail::Fail;
use awgm_proto::ndms::{Egress, IfaceOut};
use serde_json::Value;

use crate::data::Nat;
use crate::forms;
use crate::owned::{OwnedIface, server_of};

/// Переход: сначала `set`, отдельной записью — `unset`. NDMS исполняет запись поэлементно и после отказа элемента
/// идёт дальше: одной записью `no ip nat` прошёл бы и без новых `ip static`.
#[derive(Default)]
pub struct Shift {
    pub set: Vec<Value>,
    pub unset: Vec<Value>,
    /// В `set` есть `ip nat`.
    pub full: bool,
    /// Выходы, на которые static NAT поставил модуль, после перехода (`owned.staticNat`).
    pub exits: Vec<String>,
}

/// Выходы в интернет: интерфейсы с `ip global`, кроме своих серверов.
pub fn exits(list: &[IfaceOut]) -> Vec<&str> {
    list.iter().filter(|i| i.global && server_of(i).is_none()).map(|i| i.id.as_str()).collect()
}

/// Выходы, на которые `ip static` ещё не стоит.
pub fn lacking<'a>(list: &'a [IfaceOut], stands: &Egress) -> Vec<&'a str> {
    exits(list).into_iter().filter(|to| stands.r#static.iter().all(|s| s != to)).collect()
}

/// `placed` — выходы, поставленные модулем: прочие `ip static` поставил человек, их не снимают. О выходе, которого
/// на роутере нет, команды не бывает; строка на него остаётся за модулем.
pub fn shift(own: &OwnedIface, mode: Nat, list: &[IfaceOut], stands: &Egress, placed: &[String]) -> Shift {
    let wanted = if mode == Nat::InternetOnly { exits(list) } else { Vec::new() };
    let mine = stands.r#static.iter().filter(|to| placed.contains(to));
    let (gone, mut kept): (Vec<_>, Vec<_>) =
        mine.cloned().partition(|to| !wanted.contains(&to.as_str()) && list.iter().any(|i| i.id == *to));
    let new = if mode == Nat::InternetOnly { lacking(list, stands) } else { Vec::new() };
    kept.extend(new.iter().map(|to| (*to).to_owned()));

    let mut set: Vec<_> = new.iter().map(|to| forms::static_nat(own, to)).collect();
    let full = mode == Nat::Full && !stands.nat;
    set.extend(full.then(|| forms::nat(own)));
    let mut unset: Vec<_> = gone.iter().map(|to| forms::no_static_nat(own, to)).collect();
    unset.extend((mode != Nat::Full && stands.nat).then(|| forms::no_nat(own)));
    Shift { set, unset, full, exits: kept }
}

/// Режиму «только интернет» нужен выход: без него `no ip nat` отрезал бы клиентов.
pub fn reachable(mode: Nat, list: &[IfaceOut]) -> Result<(), Fail> {
    if mode == Nat::InternetOnly && exits(list).is_empty() {
        return Err(Fail::module(409, "awgserver.no_exits", "на роутере нет ни одного выхода в интернет: «только интернет» отключил бы клиентов"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
