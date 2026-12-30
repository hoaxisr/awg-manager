//! Маршрут до endpoint в `owned`: через WAN (B16) и в родителя (B18).

use super::*;

/// Маршруты остальных туннелей: строка на адрес в main одна.
fn others<'d>(d: &'d CoreData, id: &TunnelId) -> Vec<&'d EndpointRoute> {
    d.tunnels.iter().filter(|(i, _)| *i != id).filter_map(|(_, t)| t.endpoint_route()).collect()
}

/// Не держит ли маршрут до `ip` другой туннель: спросить до остановки работающего.
pub(in crate::tunnel) fn free(w: &World, id: &TunnelId, ip: IpAddr, wan: Option<WanDev<'_>>, parent: Option<ParentDev<'_>>) -> Result<(), Reason> {
    let snap = w.store.get();
    let dev = parent.map(|p| p.dev).or(wan.map(|w| w.dev)).ok_or(Reason::WanDown)?;
    route::check_shared(ip, dev, parent.map(|p| p.id), &others(&snap, id)).map_err(no_route)
}

/// Через WAN. Прежний свой в другое место снимается до нового. Тот же по записи всё равно ставится
/// (`replace`): устройство WAN могло пересоздаться и унести строку с собой (PPPoE, финальное ревью C1), а
/// запись `owned` об этом не знает.
pub(in crate::tunnel) async fn through_wan(op: &Op<'_>, ip: IpAddr, wan: Option<WanDev<'_>>, k: &str) -> Result<(), Reason> {
    let WanDev { id, dev, src } = wan.ok_or(Reason::WanDown)?;
    let snap = op.w.store.get();
    let others = others(&snap, op.id);
    if let Some(old) = tunnel(&snap, op.id)?.endpoint_route()
        && !(old.ip == ip && old.dev == dev && old.wan.as_deref() == Some(id))
    {
        route::unset(op, old, &others).await.map_err(kernel_route)?;
        save(op, None).await?;
    }
    let r = route::set(op, ip, id, dev, src, k, &others).await.map_err(no_route)?;
    save(op, Some(r)).await
}

/// В родителя. `send` отдаёт адрес пиру — после строки и страховки: раньше их пакеты ушли бы мимо родителя.
/// Прежний путь снимается последним, а при отказе остаётся — пир ещё на нём. На том же адресе снимать нечего:
/// строка одна, её заменил `replace`.
pub(super) async fn into_parent(op: &Op<'_>, ip: IpAddr, p: ParentDev<'_>, send: impl Future<Output = Result<(), Reason>>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let others = others(&snap, op.id);
    let old = tunnel(&snap, op.id)?.endpoint_route();
    let same = old.is_some_and(|o| o.ip == ip);
    let new = route::set_via_parent(op, ip, p.id, p.dev, &others).await.map_err(no_route)?;
    if same {
        save(op, Some(new.clone())).await?;
    }
    let sent = match route::guard(op, ip).await {
        Ok(()) => send.await,
        Err(e) => Err(no_route(e)),
    };
    if same {
        return sent;
    }
    if let Err(e) = sent {
        drop_line(op, &new, &others).await;
        return Err(e);
    }
    save(op, Some(new)).await?;
    // Пир уже на новом адресе: прежняя строка его не держит, и отказ её снять — не отказ шага.
    if let Some(old) = old {
        drop_line(op, old, &others).await;
    }
    Ok(())
}

pub(in crate::tunnel) async fn release_route(op: &Op<'_>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let Some(r) = tunnel(&snap, op.id)?.endpoint_route() else { return Ok(()) };
    route::unset(op, r, &others(&snap, op.id)).await.map_err(kernel_route)?;
    save(op, None).await
}

async fn drop_line(op: &Op<'_>, r: &EndpointRoute, others: &[&EndpointRoute]) {
    if let Err(e) = route::unset(op, r, others).await {
        crate::log::warn(format_args!("туннель {}: маршрут до {} не снят: {e}", op.id, r.ip));
    }
}

async fn save(op: &Op<'_>, r: Option<EndpointRoute>) -> Result<(), Reason> {
    op.save(move |d, id| record::set_endpoint_route(d, id, r)).await
}

fn kernel_route(e: RouteError) -> Reason {
    Reason::Kernel(e.to_string())
}

fn no_route(e: RouteError) -> Reason {
    Reason::Kernel(format!("нет маршрута до endpoint: {e}"))
}
