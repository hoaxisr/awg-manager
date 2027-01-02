//! Привязанное к интерфейсу туннеля человеком — маршруты, маршруты по доменам, серверы DNS: что это и перенос на другой
//! интерфейс (B52). Один отбор — и у подтверждения, и у самого перевода.

use super::kernel::Op;
use super::own::OwnedIface;
use super::reason::Reason;
use super::record::Tunnel;
use crate::ndms::bound::{Bound, Entry, place_domain};
use crate::ndms::facade::Ndms;
use crate::ndms::write::WriteError;
use serde_json::Value;

/// Поставленное самим туннелем он поставит и на новый интерфейс, а маршрут по умолчанию ему там не нужен.
fn own(t: &Tunnel, e: &Entry) -> bool {
    match &e.what {
        Bound::Route(r) => r == Bound::DEFAULT && t.default_route(),
        Bound::NameServer(a) => !e.has_domain() && a.parse().is_ok_and(|a| t.dns_set().contains(&a)),
        Bound::DnsRoute(_) => false,
    }
}

/// Привязанное к интерфейсу `old` туннеля `t` не им и всё, что уже стоит на `new`.
async fn read(ndms: &Ndms, t: &Tunnel, old: &str, new: Option<&str>) -> Result<(Vec<Entry>, Vec<Entry>), Reason> {
    let on: Vec<&str> = [old].into_iter().chain(new).collect();
    let all = ndms.bound(&on).await.map_err(|e| Reason::Ndms(e.to_string()))?;
    let (mut theirs, there): (Vec<_>, Vec<_>) = all.into_iter().partition(|e| e.is_on(old));
    theirs.retain(|e| !own(t, e));
    Ok((theirs, there))
}

pub(super) async fn theirs(ndms: &Ndms, t: &Tunnel, old: &str) -> Result<Vec<Bound>, Reason> {
    Ok(read(ndms, t, old, None).await?.0.into_iter().map(|e| e.what).collect())
}

/// Такие же записи — на `new`, прежние не тронуты. Доменная встаёт сразу за прежней: со сносом `old` окажется на её
/// месте. Удача — роутер держит каждую со всеми полями; при отказе поставленное уйдёт со сносом `new`.
pub(super) async fn carry(op: &mut Op<'_>, t: &Tunnel, old: &str, new: &OwnedIface) -> Result<(), Reason> {
    let w = op.w;
    let (was, _) = read(&w.ndms, t, old, None).await?;
    if was.is_empty() {
        return Ok(());
    }
    send(op, was.iter().map(|e| (&e.what, new.bind(e))).collect()).await?;
    let (was, now) = read(&w.ndms, t, old, Some(new.id())).await?;
    let mut moves = Vec::new();
    let mut domains = 0;
    for e in &was {
        let fields = e.moved(new.id());
        let Some(n) = now.iter().find(|n| n.list == e.list && n.is(&fields)) else {
            return Err(Reason::Rejected(format!("{}: на новом интерфейсе запись не такая же", e.what)));
        };
        if !matches!(e.what, Bound::DnsRoute(_)) {
            continue;
        }
        let (Some(at), Some(stands), Some(index)) = (e.place, n.place, &n.index) else {
            return Err(Reason::Rejected(format!("{}: роутер не назвал его место среди остальных", e.what)));
        };
        // Каждая поставленная раньше сдвинула прежнюю на одно.
        let to = at + domains + 1;
        domains += 1;
        if stands != to {
            moves.push((&e.what, place_domain(index, to)));
        }
    }
    send(op, moves).await
}

/// Одним запросом по порядку; отказ называет запись.
async fn send(op: &mut Op<'_>, cmds: Vec<(&Bound, Value)>) -> Result<(), Reason> {
    if cmds.is_empty() {
        return Ok(());
    }
    let (what, cmds): (Vec<_>, Vec<_>) = cmds.into_iter().unzip();
    match op.batch(&cmds, None).await {
        Ok(_) => Ok(()),
        Err(WriteError::Batch { failures, .. }) => Err(Reason::Rejected(failures.iter().map(|(i, m)| format!("{}: {m}", what[*i])).collect::<Vec<_>>().join("; "))),
        Err(e) => Err(Reason::from(e)),
    }
}
