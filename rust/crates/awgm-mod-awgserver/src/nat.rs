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
    /// Выходы, на которые `set` ставит static NAT.
    pub new: Vec<String>,
    /// Выходы, с которых его снимает `unset` — первыми командами, в этом порядке.
    pub gone: Vec<String>,
    /// Выходы модуля после перехода (`owned.staticNat`).
    pub exits: Vec<String>,
}

/// Выходы в интернет: интерфейсы с `ip global`, кроме своих серверов.
pub fn exits(list: &[IfaceOut]) -> Vec<&str> {
    list.iter().filter(|i| i.global && server_of(i).is_none()).map(|i| i.id.as_str()).collect()
}

/// Выходы, которых хочет режим.
pub fn wanted(mode: Nat, list: &[IfaceOut]) -> Vec<&str> {
    if mode == Nat::InternetOnly { exits(list) } else { Vec::new() }
}

/// Выходы сервера: недостающие — поставить, стоящие и не `kept` — снять. `placed` — поставленные модулем: прочие
/// `ip static` поставил человек, их не снимают. О выходе, которого на роутере нет, команды не бывает; он остаётся за
/// модулем, даже если строки сейчас не видно: она вернётся вместе с ним.
fn outs(own: &OwnedIface, mode: Nat, list: &[IfaceOut], stands: &Egress, placed: &[String], kept: impl Fn(&str) -> bool) -> Shift {
    let here = |to: &String| list.iter().any(|i| i.id == *to);
    let stands_on = |to: &String| stands.r#static.contains(to);
    let new: Vec<_> = wanted(mode, list).into_iter().map(str::to_owned).filter(|to| !stands_on(to)).collect();
    let gone: Vec<_> = placed.iter().filter(|to| here(to) && stands_on(to) && !kept(to)).cloned().collect();
    // Порядок записи прежний: без перемен она не переписывается.
    let mut exits: Vec<_> = placed.iter().filter(|to| new.contains(to) || !gone.contains(to) && (!here(to) || stands_on(to))).cloned().collect();
    exits.extend(new.iter().filter(|to| !placed.contains(to)).cloned());
    Shift {
        set: new.iter().map(|to| forms::static_nat(own, to)).collect(),
        unset: gone.iter().map(|to| forms::no_static_nat(own, to)).collect(),
        full: false,
        new,
        gone,
        exits,
    }
}

/// Правка: роутер — к режиму.
pub fn shift(own: &OwnedIface, mode: Nat, list: &[IfaceOut], stands: &Egress, placed: &[String]) -> Shift {
    let wanted = wanted(mode, list);
    let mut shift = outs(own, mode, list, stands, placed, |to| wanted.contains(&to));
    shift.full = mode == Nat::Full && !stands.nat;
    shift.set.extend(shift.full.then(|| forms::nat(own)));
    shift.unset.extend((mode != Nat::Full && stands.nat).then(|| forms::no_nat(own)));
    shift
}

/// Пересчёт по событию: только выходы, `ip nat` — дело правки. «Только интернет» их лишь добавляет: у
/// вернувшегося туннеля `ip global` появляется позже него самого.
pub fn revise(own: &OwnedIface, mode: Nat, list: &[IfaceOut], stands: &Egress, placed: &[String]) -> Shift {
    outs(own, mode, list, stands, placed, |_| mode == Nat::InternetOnly)
}

/// Режиму «только интернет» нужен выход: без него `no ip nat` отрезал бы клиентов.
pub fn reachable(mode: Nat, list: &[IfaceOut]) -> Result<(), Fail> {
    if mode == Nat::InternetOnly && exits(list).is_empty() {
        return Err(Fail::module(409, "awgserver.no_exits", "на роутере нет ни одного выхода в интернет: «только интернет» отключил бы клиентов").at_field("nat"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
