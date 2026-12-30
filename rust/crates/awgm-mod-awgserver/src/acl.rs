//! Доступ клиентов в домашние сети (B24): модуль считает полный набор пар, а строки списка доступа ставит и снимает ядро.

use std::collections::BTreeSet;

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::{ACL_MAX, AclPair, AclSet, IfaceOut};
use awgm_proto::net::Net;

use crate::data::Server;
use crate::owned::OwnedIface;
use crate::subnet::server_net;

/// Подсеть домашнего сегмента: он — мост с подсетью.
pub fn segment(i: &IfaceOut) -> Option<Net> {
    Net::with_mask(&i.address, &i.mask).filter(|_| i.r#type == "Bridge")
}

fn found<'a>(list: &'a [IfaceOut], id: &str) -> Option<&'a IfaceOut> {
    list.iter().find(|i| i.id == id && segment(i).is_some())
}

/// Выбранные сегменты, которых на роутере нет.
pub fn missing<'a>(s: &'a Server, list: &[IfaceOut]) -> Vec<&'a str> {
    s.lan_segments.iter().map(String::as_str).filter(|id| found(list, id).is_none()).collect()
}

/// Подсети выбранных сегментов; пропавших нет.
pub fn chosen(s: &Server, list: &[IfaceOut]) -> Vec<Net> {
    s.lan_segments.iter().filter_map(|id| segment(found(list, id)?)).collect()
}

/// {подсеть сервера и сети за клиентами} × {подсети выбранных сегментов}. Сегмента на роутере нет — пар о нём нет.
pub fn permits(s: &Server, list: &[IfaceOut]) -> Result<AclSet, Fail> {
    let nets = s.peers.iter().flat_map(|p| &p.remote_subnets).filter_map(|n| Net::parse(n));
    let from: BTreeSet<_> = nets.chain([server_net(s.address, s.prefix)]).collect();
    let to: BTreeSet<_> = chosen(s, list).into_iter().collect();
    if from.len() * to.len() > ACL_MAX {
        let message = format!("правил доступа {}: сетей {}, сегментов {}; больше {ACL_MAX} роутеру не поставить", from.len() * to.len(), from.len(), to.len());
        return Err(Fail::common(Code::InvalidBody, message));
    }
    let pair = |from: &Net, to: &Net| AclPair { from: from.to_string(), to: to.to_string() };
    Ok(AclSet { permit: from.iter().flat_map(|f| to.iter().map(move |t| pair(f, t))).collect() })
}

/// Списки доступа, которые привязал к интерфейсу человек. `settings` — `show/rc/interface/<свой>`; список, куда
/// пишет прошивка и ядро, чужим не считается.
pub fn foreign(own: &OwnedIface, settings: &serde_json::Value) -> Vec<String> {
    let standard = format!("_WEBADMIN_{}", own.id());
    let bound = settings.pointer("/ip/access-group").and_then(|g| g.as_array()).into_iter().flatten();
    let acl = bound.filter(|g| g["direction"] == "in").filter_map(|g| g["acl"].as_str());
    acl.filter(|a| *a != standard).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests;
