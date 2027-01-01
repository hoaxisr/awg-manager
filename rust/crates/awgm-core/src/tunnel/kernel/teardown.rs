//! Остановка, снос и перенацеливание.

use super::*;
use super::path::{into_parent, release_route, through_wan};
use super::create::held;
use super::bring_up::drop_dns;
use super::bring_up::swap;

/// Шаги `stop` после проверки записи: снимается только поставленное.
async fn teardown(op: &mut Op<'_>, k: &str, own: Option<&OwnedIface>) -> Result<(), Reason> {
    take_down(op, k, own).await?;
    release(op, own).await
}

async fn take_down(op: &mut Op<'_>, k: &str, own: Option<&OwnedIface>) -> Result<(), Reason> {
    // Не только свой подъём: так «Стоп» гасит и поднятую не нами (ревью N6).
    if let Some(o) = own
        && o.iface().conf == "running"
    {
        op.updown(&o.down(), false).await?;
    }
    // Записи нет — tun ей не нужен: живой занял бы номер (B3).
    swap(op, k, own.is_some()).await
}

/// Своё вне записи NDMS: маршрут до endpoint и серверы имён (`owned`). Остаток держал бы
/// адрес endpoint чужим туннелям (`Conflict`) и после потери `link`.
async fn release(op: &Op<'_>, own: Option<&OwnedIface>) -> Result<(), Reason> {
    release_route(op).await?;
    drop_dns(op, own).await
}

/// Р24: запись NDMS `ndms` — уже не наша и остаётся пользователю; своё вне её — маршрут до endpoint —
/// снимается. Серверы имён и политики доступа чужой записи не трогаем (F517) — пользователю их список.
pub(in crate::tunnel) async fn leave(w: &World, id: &TunnelId, ndms: &str) -> Result<(), Reason> {
    let op = Op::new(w, id);
    let snap = w.store.get();
    let t = tunnel(&snap, id)?;
    let dns: Vec<String> = t.dns_set().iter().map(ToString::to_string).collect();
    release_route(&op).await?;
    let dns = if dns.is_empty() { String::new() } else { format!("; серверы имён остались: {}", dns.join(", ")) };
    let holds = if t.holds().is_empty() { String::new() } else { format!("; {}", record::not_returned(t.holds())) };
    crate::log::warn(format_args!("туннель {id}: запись {ndms} оставлена пользователю{dns}{holds}"));
    Ok(())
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
        if let Some(n) = t.creating() {
            remove_creating(op, n).await?;
        }
        return remove_labelled(op).await;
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
    drop_iface(op, &own, hold).await?;
    // `no interface` сносит устройство сам (стенд 20.12).
    del_leftover(op, l.kernel()).await?;
    op.save(|d, id| record::set_link(d, id, None)).await
}

/// Порядок B9: `ip global` (ставим при создании) — до `no interface`. Без него снос поднятой
/// давал E «L3Base: unable to find WireguardN» (стенд 21.12); снятие отсутствующего тихое (стенд
/// 5.02.C.2, задача 2) — без признака.
pub(in crate::tunnel) async fn drop_iface(op: &Op<'_>, own: &OwnedIface, hold: RemovalHold) -> Result<(), Reason> {
    op.write(&own.no_ip_global(), tolerate_none).await?;
    op.mark();
    op.w.ndms.remove(own.id(), &hold).await?;
    Ok(())
}

/// Туннель без `link`: ядро упало между меткой и `link` (Р22) — интерфейс узнаётся только по метке.
pub(in crate::tunnel) async fn remove_labelled(op: &mut Op<'_>) -> Result<(), Reason> {
    let map = op.w.ndms.ifaces().confirm_all().await.map_err(|e| Reason::Ndms(e.to_string()))?;
    remove_strays(op, &map).await
}

/// Интерфейсы списка с меткой туннеля, кроме того, что держит его запись.
pub(in crate::tunnel) async fn remove_strays(op: &mut Op<'_>, map: &BTreeMap<String, Iface>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let own = snap.tunnels.get(op.id).and_then(Tunnel::link).map(Link::ndms);
    for i in map.values().filter(|i| link::tunnel_of(i).as_ref() == Some(op.id) && Some(i.id.as_str()) != own) {
        remove_stray(op, i.clone()).await?;
    }
    Ok(())
}

/// Интерфейс с меткой туннеля `op.id`, которого его запись не держит (или записи нет).
pub(in crate::tunnel) async fn remove_stray(op: &mut Op<'_>, iface: Iface) -> Result<(), Reason> {
    let w = op.w;
    let dev = w.ndms.ifaces().kernel_name(&iface);
    let (name, opkgtun) = (iface.id.clone(), iface.kind == IfaceClass::OpkgTun.as_str());
    let own = own::prove(iface, op.id, Claim::Creating { name: &name, held: false })?;
    let hold = w.ndms.saver().hold_for_removal().await;
    match &dev {
        Some(k) if own.iface().conf == "running" => {
            take_down(op, k, Some(&own)).await?;
            drop_iface(op, &own, hold).await?;
        }
        // Лежит либо без устройства: сразу `no interface` — всё привязанное роутер снимает сам, а остальные команды о
        // записи без устройства отвергает, и разрешение в политике зависает (стенд 5.02.C.2).
        _ => {
            if let Some(k) = &dev {
                swap(op, k, true).await?;
            }
            op.mark();
            w.ndms.remove(own.id(), &hold).await?;
        }
    }
    match dev {
        // `nwg` прошивка ведёт сама.
        Some(k) if opkgtun => del_leftover(op, &k).await,
        _ => Ok(()),
    }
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
    parent: Option<ParentDev<'_>>,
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
    let send = async { op.run(&cmd).await.map(drop).map_err(kernel) };
    match parent {
        Some(p) => into_parent(op, endpoint.ip(), p, send).await,
        None => {
            send.await?;
            through_wan(op, endpoint.ip(), wan, k).await
        }
    }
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
