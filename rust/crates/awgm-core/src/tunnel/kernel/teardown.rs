//! Остановка, снос и перенацеливание.

use super::*;
use super::bring_up::place_route;
use super::create::held;
use super::bring_up::drop_dns;
use super::bring_up::swap;

/// Шаги `stop` после проверки записи: снимается только поставленное.
async fn teardown(op: &mut Op<'_>, k: &str, own: Option<&OwnedIface>) -> Result<(), Reason> {
    // Не только свой подъём: так «Стоп» гасит и поднятую не нами (ревью N6).
    if let Some(o) = own
        && o.iface().conf == "running"
    {
        op.updown(&o.down(), false).await?;
    }
    // Записи нет — tun ей не нужен: живой занял бы номер (B3).
    swap(op, k, own.is_some()).await?;
    release(op, own).await
}

/// Своё вне записи NDMS: маршрут до endpoint и серверы имён (`owned`). Остаток держал бы
/// адрес endpoint чужим туннелям (`Conflict`) и после потери `link`.
async fn release(op: &Op<'_>, own: Option<&OwnedIface>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    if let Some(r) = tunnel(&snap, op.id)?.endpoint_route() {
        let others: Vec<&EndpointRoute> =
            snap.tunnels.iter().filter(|(i, _)| *i != op.id).filter_map(|(_, t)| t.endpoint_route()).collect();
        route::unset(op, r, &others).await.map_err(|e| Reason::Kernel(e.to_string()))?;
        op.save(|d, id| record::set_endpoint_route(d, id, None)).await?;
    }
    drop_dns(op, own).await
}

/// Запись NDMS снесена не нами (B21): своё в ядре и `owned` убирается, затем `link`
/// снимается. В NDMS — ни одной команды. `ndms` — id снесённой записи: `link` к этому
/// моменту мог смениться (пересоздание) — тогда не трогается ничего.
pub async fn forget_link(w: &World, id: &TunnelId, ndms: &str) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = forget_steps(&mut op, ndms).await;
    op.report(r)
}

async fn forget_steps(op: &mut Op<'_>, ndms: &str) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let Some(l) = tunnel(&snap, op.id)?.link().filter(|l| l.ndms() == ndms) else { return Ok(()) };
    teardown(op, l.kernel(), None).await?;
    op.save(|d, id| record::set_link(d, id, None)).await
}

pub(super) async fn stop_steps(op: &mut Op<'_>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let t = tunnel(&snap, op.id)?;
    let Some(l) = t.link() else { return release(op, None).await };
    let own = match confirm(op.w, l.ndms()).await? {
        Some(i) => Some(prove_link(op, i, l)?),
        None => None,
    };
    teardown(op, l.kernel(), own.as_ref()).await
}

pub(super) async fn remove_steps(op: &mut Op<'_>) -> Result<(), Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    let Some(l) = t.link() else {
        release(op, None).await?;
        return match t.creating() {
            Some(n) => remove_creating(op, n).await,
            None => Ok(()),
        };
    };
    let Some(iface) = confirm(w, l.ndms()).await? else {
        teardown(op, l.kernel(), None).await?;
        return op.save(|d, id| record::set_link(d, id, None)).await;
    };
    let own = prove_link(op, iface, l)?;
    // После последней проверки, способной отказать без команд (B10).
    let hold = w.ndms.saver().hold_for_removal().await;
    teardown(op, l.kernel(), Some(&own)).await?;
    if t.default_route() {
        op.write(&own.default_route(true), tolerate_file_exists).await?;
        if has_v6(t) {
            op.write(&own.default_route6(true), tolerate_file_exists).await?;
        }
    }
    // Снятие отсутствующего `ip global` тихое (стенд 5.02.C.2, задача 2) — без признака.
    op.write(&own.no_ip_global(), tolerate_none).await?;
    op.mark();
    w.ndms.remove(own.id(), &hold).await?;
    drop(hold);
    // `no interface` сносит устройство сам (стенд 20.12).
    del_leftover(op, l.kernel()).await?;
    op.save(|d, id| record::set_link(d, id, None)).await
}

/// Снос записи прерванного создания (Р22): своя (пустое описание или своя метка) —
/// сносится с удержанием; нет или чужая — `creating` просто забывается.
async fn remove_creating(op: &Op<'_>, n: &str) -> Result<(), Reason> {
    let w = op.w;
    if let Some(iface) = confirm(w, n).await?
        && let Ok(own) = own::prove(iface.clone(), op.id, Claim::Creating { name: n, held: held(op, &iface) })
    {
        let hold = w.ndms.saver().hold_for_removal().await;
        op.mark();
        w.ndms.remove(own.id(), &hold).await?;
    }
    op.save(|d, id| record::set_creating(d, id, None)).await
}

pub(super) async fn del_leftover(op: &Op<'_>, k: &str) -> Result<(), Reason> {
    let cmd = Cmd { program: IP, args: vec!["link".into(), "del".into(), "dev".into(), k.to_owned()], stdin: None };
    match op.run(&cmd).await {
        Err(ExecError::Failed { stderr, .. }) if stderr.contains("Cannot find device") => Ok(()),
        r => r.map(drop).map_err(kernel),
    }
}

/// Имя своего устройства amneziawg; другому (`tun` прошивки) и пропавшему команд `awg` не шлём.
fn running_dev<'t>(op: &Op<'_>, t: &'t Tunnel) -> Result<&'t str, Reason> {
    let k = t.link().ok_or_else(|| Reason::Kernel("туннель не запущен".into()))?.kernel();
    if op.kind(k) != DevKind::Amneziawg {
        return Err(Reason::Kernel(format!("{k}: устройство не amneziawg")));
    }
    Ok(k)
}

pub(super) async fn renew_port_steps(op: &Op<'_>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let k = running_dev(op, tunnel(&snap, op.id)?)?;
    let cmd = Cmd { program: AWG, args: ["set", k, "listen-port", "0"].map(str::to_owned).to_vec(), stdin: None };
    op.run(&cmd).await.map(drop).map_err(kernel)
}

pub(super) async fn retarget_steps(
    op: &mut Op<'_>,
    endpoint: SocketAddr,
    wan: Option<WanDev<'_>>,
    parent: Option<&str>,
) -> Result<(), Reason> {
    if wan.is_none() && parent.is_none() {
        return Err(Reason::WanDown);
    }
    let snap = op.w.store.get();
    let t = tunnel(&snap, op.id)?;
    let k = running_dev(op, t)?;
    // Правка сервера не применена — работает прежний пир: `set` с ключом записи добавил бы второго.
    let key = &t.working_peer().unwrap_or(t.peer()).public_key;
    let cmd = Cmd {
        program: AWG,
        args: ["set", k, "peer", key, "endpoint", &endpoint.to_string()].map(str::to_owned).to_vec(),
        stdin: None,
    };
    op.run(&cmd).await.map_err(kernel)?;
    place_route(op, endpoint.ip(), wan, parent, k).await
}

/// `a.b.c.d/p` → адрес и маска.
pub(in crate::tunnel) fn v4(prefix: &str) -> Option<(Ipv4Addr, Ipv4Addr)> {
    let (a, p) = prefix.split_once('/')?;
    let a: Ipv4Addr = a.parse().ok()?;
    let p: u32 = p.parse().ok()?;
    let mask = u32::MAX.checked_shl(32 - p).unwrap_or(0);
    Some((a, Ipv4Addr::from(mask)))
}

pub(in crate::tunnel) fn has_v6(t: &Tunnel) -> bool {
    t.interface().addresses.iter().any(|a| a.split_once('/').is_some_and(|(a, _)| a.parse::<std::net::Ipv6Addr>().is_ok()))
}
