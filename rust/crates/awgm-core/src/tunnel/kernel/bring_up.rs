//! Подъём: устройство, конфиг, адреса, маршрут, DNS и откат.

use super::*;
use super::create::discard;
use super::teardown::v4;

/// Шаги 3–9. `Ok(false)` — намерение сменилось до `up` (ревью C2). `global` — батч шага 4
/// ушёл (`ip global` мог встать).
pub(super) async fn bring_up(
    op: &mut Op<'_>,
    t: &Tunnel,
    Claimed { own, dev: k, .. }: &Claimed,
    ep: SocketAddr,
    parent: Option<ParentDev<'_>>,
    mode: StartMode,
    global: &mut bool,
) -> Result<bool, Reason> {
    let w = op.w;
    // 3. Подмена устройства — под барьером списков (B9): список посреди неё увидел бы
    // запись без устройства.
    {
        let _hold = w.ndms.hold_lists().await;
        let kind = op.kind(k);
        if own.iface().conf == "running" && kind != DevKind::Absent {
            op.updown(&own.down(), false).await?;
        }
        let holder = (kind == DevKind::Tun).then(|| netdev::tun_holder(&w.proc, k)).flatten();
        match kind {
            DevKind::Absent => {}
            // Сверка той же записи: сессия не рвётся (B6, F129).
            DevKind::Amneziawg if mode == StartMode::Adopt => {}
            _ if holder.is_some() => {
                return Err(Reason::Kernel(format!("{k}: устройство держит процесс {}", holder.unwrap_or_default())));
            }
            // Холодный старт пересоздаёт и живое amneziawg: setconf не сбрасывает убранные
            // параметры (B6, #1210).
            _ => {
                op.ip(&["link", "del", "dev", k]).await?;
            }
        }
        if op.kind(k) == DevKind::Absent {
            op.ip(&["link", "add", "dev", k, "type", "amneziawg"]).await?;
        }
        if op.kind(k) != DevKind::Amneziawg {
            return Err(Reason::Kernel(format!("{k}: устройство не amneziawg")));
        }
    }
    // Старт поверх неснятой конфигурации (без «Стоп»): её серверов имён в записи может уже не быть.
    if mode == StartMode::Cold {
        drop_dns(op, Some(own)).await?;
    }
    // 4. Настройки NDMS одним батчем; IPv6 в NDMS не идёт (B5).
    let i = t.interface();
    let mut cmds = Vec::new();
    if let Some((a, m)) = i.addresses.iter().find_map(|a| v4(a)) {
        cmds.push(own.address(a, m));
    }
    cmds.push(own.mtu_mss(i.mtu));
    // Отказ команд до этого индекса — откат; дальше — W (её пишет фасад).
    let critical = cmds.len();
    cmds.push(own.ip_global());
    let ns = cmds.len();
    cmds.extend(i.dns.iter().map(|a| own.name_server(*a, false)));
    op.mark();
    *global = true;
    let r = w.ndms.write_batch(&cmds, tolerate_none).await;
    let failed = failed(&r);
    // Сервер имён, который мог встать, — в `owned` (ревью N10): снимет его откат или «Стоп».
    let mut set = tunnel(&w.store.get(), op.id)?.dns_set().to_vec();
    for (n, a) in i.dns.iter().enumerate() {
        let maybe = failed.as_ref().is_none_or(|f| !f.contains(&(ns + n)));
        if maybe && !set.contains(a) {
            set.push(*a);
        }
    }
    op.save(move |d, id| record::set_dns(d, id, set)).await?;
    match (r, failed) {
        (Ok(_), _) => {}
        (Err(e), Some(f)) if f.iter().all(|n| *n >= critical) => drop(e),
        (Err(e), _) => return Err(Reason::from(e)),
    }
    // 5–8.
    op.ip(&["link", "set", "dev", k, "mtu", &i.mtu.to_string()]).await?;
    let verb = match mode {
        StartMode::Cold => "setconf",
        // Сессия не рвётся (F129).
        StartMode::Adopt => "syncconf",
    };
    syncconf(op, t, k, verb, ep).await?;
    replace_addresses(op, t, k).await?;
    // Через родителя (B18) путь — раньше подъёма: без него сервер ушёл бы по маршруту по умолчанию, мимо
    // родителя, а рукопожатие поднятое устройство шлёт и само. Не встал — туннель не поднимается.
    if parent.is_some() {
        place_route(op, ep.ip(), None, parent, k).await?;
    }
    op.ip(&["link", "set", "up", "dev", k]).await?;
    // 9. Намерение — заново прямо перед `up` (ревью C2): «Стоп» во время старта.
    let Some(proof) = record::enabled_proof(&w.store.get(), op.id) else { return Ok(false) };
    op.updown(&own.up(&proof), true).await?;
    Ok(true)
}

/// Ключи — только через stdin (B8, Р3).
async fn syncconf(op: &Op<'_>, t: &Tunnel, k: &str, verb: &str, ep: SocketAddr) -> Result<(), Reason> {
    let cmd = Cmd {
        program: AWG,
        args: vec![verb.to_owned(), k.to_owned(), crate::sys::exec::STDIN_PATH.to_owned()],
        stdin: Some(conf::setconf(t, Some(ep)).into_bytes()),
    };
    op.run(&cmd).await.map(drop).map_err(kernel)
}

/// `replace`, не `add`: хук NDMS кладёт адрес сам (B5).
async fn replace_addresses(op: &Op<'_>, t: &Tunnel, k: &str) -> Result<(), Reason> {
    for a in &t.interface().addresses {
        op.ip(&["address", "replace", a, "dev", k]).await?;
    }
    Ok(())
}

/// Приём работающего: только `syncconf`, адреса и маршрут (ревью N3).
pub(super) async fn adopt_running(
    op: &Op<'_>,
    t: &Tunnel,
    k: &str,
    ep: SocketAddr,
    wan: Option<WanDev<'_>>,
    parent: Option<ParentDev<'_>>,
) -> Result<(), Reason> {
    syncconf(op, t, k, "syncconf", ep).await?;
    replace_addresses(op, t, k).await?;
    place_route(op, ep.ip(), wan, parent, k).await
}

/// Маршрут до endpoint (B16, B18) в `owned`. Прежний свой в другое место снимается до
/// нового; от родителя к родителю на том же адресе — нет: строку заменит `replace`, страховка та же, а
/// снятые они открыли бы путь мимо родителя. Тот же по записи всё равно ставится (`replace`): устройство WAN или родителя
/// могло пересоздаться и унести строку с собой (PPPoE, финальное ревью C1), а запись
/// `owned` об этом не знает.
pub(super) async fn place_route(op: &Op<'_>, ip: IpAddr, wan: Option<WanDev<'_>>, parent: Option<ParentDev<'_>>, k: &str) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let others: Vec<&EndpointRoute> =
        snap.tunnels.iter().filter(|(i, _)| *i != op.id).filter_map(|(_, t)| t.endpoint_route()).collect();
    let (dev, wan_id) = match (parent, wan) {
        (Some(p), _) => (p.dev, None),
        (None, Some(w)) => (w.dev, Some(w.id)),
        (None, None) => return Err(Reason::WanDown),
    };
    if let Some(old) = tunnel(&snap, op.id)?.endpoint_route()
        && !(old.ip == ip && (old.dev == dev && old.wan.as_deref() == wan_id || old.guard && parent.is_some()))
    {
        route::unset(op, old, &others).await.map_err(|e| Reason::Kernel(e.to_string()))?;
        op.save(|d, id| record::set_endpoint_route(d, id, None)).await?;
    }
    let r = match (parent, wan) {
        (Some(p), _) => route::set_via_parent(op, ip, p.id, p.dev, &others).await,
        (None, Some(w)) => route::set(op, ip, w.id, w.dev, w.src, k, &others).await,
        (None, None) => unreachable!("разобрано выше"),
    }
    .map_err(no_route)?;
    op.save(move |d, id| record::set_endpoint_route(d, id, Some(r))).await?;
    // После записи: не встанет — строку в родителя снимет её хозяин.
    if parent.is_some() {
        route::guard(op, ip).await.map_err(no_route)?;
    }
    Ok(())
}

/// Откат шагов 3–9. `down` не шлём: запись поднимает только шаг 9, а его оборванный `up`
/// решает задача туннеля по наблюдению (отчёт `updown == Some(true)`). Сбои — W: причина
/// отказа — исходная.
pub(super) async fn rollback(op: &Op<'_>, own: &OwnedIface, k: &str, created_now: bool, global: bool) {
    if let Err(e) = drop_dns(op, Some(own)).await {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
    if let Err(e) = swap(op, k, true).await {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
    if created_now {
        discard(op, own.id(), k, global.then_some(own)).await;
    }
}

/// amneziawg → tun под барьером списков (B9). `tun` — запись NDMS есть и ждёт своё устройство.
pub(super) async fn swap(op: &Op<'_>, k: &str, tun: bool) -> Result<(), Reason> {
    let _hold = op.w.ndms.hold_lists().await;
    if op.kind(k) == DevKind::Amneziawg {
        op.ip(&["link", "del", "dev", k]).await?;
        if tun {
            op.ip(&["tuntap", "add", "dev", k, "mode", "tun"]).await?;
        }
    }
    Ok(())
}

/// Серверы имён, поставленные нами (`dns_set`), — по признаку, а не по тому, слали ли
/// `down` (ревью N10). Записи нет — её серверы ушли вместе с ней. Неснятые остаются в наборе.
pub(in crate::tunnel) async fn drop_dns(op: &Op<'_>, own: Option<&OwnedIface>) -> Result<(), Reason> {
    let set = tunnel(&op.w.store.get(), op.id)?.dns_set().to_vec();
    if set.is_empty() {
        return Ok(());
    }
    let mut left = Vec::new();
    let mut first = None;
    if let Some(o) = own {
        for a in set {
            if let Err(e) = op.write(&o.name_server(a, true), tolerate_none).await {
                left.push(a);
                first.get_or_insert(e);
            }
        }
    }
    op.save(move |d, id| record::set_dns(d, id, left)).await?;
    first.map_or(Ok(()), Err)
}
