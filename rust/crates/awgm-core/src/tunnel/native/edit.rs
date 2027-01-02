//! Правка записи nativewg: различия, повторное применение, пир и перенацеливание.

use awgm_proto::asc;
use super::*;
use super::record::AwgPeer;

/// Которая это отправка правки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    /// Роутер держит прежнюю запись.
    First,
    /// Правка роутеру уже уходила или могла уйти: имя и серверы имён прежней записи неизвестны.
    Again,
    /// Возврат прежней записи (`restore`), следующей попытки за ним нет.
    Back,
}

pub(super) async fn edit_steps(
    op: &mut Op<'_>,
    old: &Tunnel,
    t: &Tunnel,
    known: Option<SocketAddr>,
    wan: Option<WanDev<'_>>,
    pass: Pass,
) -> Result<Option<SocketAddr>, Reason> {
    let w = op.w;
    let (i, oi) = (t.interface(), old.interface());
    let moved = server_changed(t, old);
    // Сервер за реле NDMS не видит (B47).
    let peer_changed = moved || AwgPeer { endpoint: old.peer().endpoint.clone(), ..t.peer().clone() } != *old.peer();
    if t.name() == old.name() && i == oi && !peer_changed && t.wan() == old.wan() {
        return Ok(None);
    }
    // Записи нет в `link` — правка уйдёт с импортом.
    let Some(l) = t.link() else { return Ok(None) };
    // Обращение к отсутствующей записи создало бы её (rci B8).
    let own = claim(op, l).await?.ok_or(Reason::RemovedExternally)?;
    // Новый пир или новый endpoint — адрес разрешается здесь, отказ — до любой команды
    // (B13). Ключ и endpoint прежние — endpoint не шлётся (у пира остаётся свой), а при смене
    // WAN он известен: DNS правку не держит (R2). Лежащей записи смена WAN — одна привязка: сеанса у неё нет,
    // а включить её могут и в веб-морде, без нашего старта (B18).
    let running = own.iface().conf == "running";
    let renewed = moved || (running && t.wan() != old.wan());
    let rebound = !renewed && t.wan() != old.wan();
    let via = if renewed || rebound { via_of(&w.store.get(), t)? } else { None };
    let ep = match known {
        _ if !renewed => None,
        Some(ep) if pass == Pass::Back || !(moved || peer::v6_via_tunnel(t, ep)) => Some(ep),
        _ => Some(peer::server(w, t).await?),
    };
    // Что на роутере, неизвестно — там мог остаться пир и третьего ключа.
    let strays = if t.stale() { peer::strays(op, &own, &[&t.peer().public_key, &old.peer().public_key]).await? } else { Vec::new() };
    let mut cmds = Vec::new();
    if t.name() != old.name() || pass == Pass::Again {
        cmds.push(own.set_description(&link::description(t.name(), op.id)));
    }
    if i.addresses != oi.addresses {
        cmds.extend(addresses(&own, t));
        // Последний IPv6 убран — замена его не снимет (R5).
        if !i.addresses.iter().any(|a| is_v6(a)) && oi.addresses.iter().any(|a| is_v6(a)) {
            cmds.push(own.clear_ipv6());
        }
    }
    if i.mtu != oi.mtu {
        cmds.push(own.mtu_mss(i.mtu));
    }
    if i.private_key != oi.private_key {
        cmds.push(own.private_key(&i.private_key));
    }
    if i.awg != oi.awg {
        cmds.push(match asc::body(&i.awg) {
            Some(p) => own.asc(p),
            None => own.no_asc(),
        });
    }
    let dns = Dns::plan(&own, t, &mut cmds, i.dns != oi.dns, (pass != Pass::First).then_some(&oi.dns));
    cmds.extend(strays);
    if peer_changed || renewed {
        cmds.extend(peer_cmds(&own, t, old, ep, via.as_deref()));
    }
    if rebound {
        cmds.push(own.peer(own::peer_connect(&t.peer().public_key, via.as_deref(), None)));
    }
    // У лежащей записи рукопожатия не будет, ждать адреса нечего — сети сразу, тем же батчем: между
    // двумя запросами ядро может упасть.
    let p = t.peer();
    let mut nets = renewed.then(|| peer::nets(&own, t));
    if !running {
        cmds.extend(nets.take());
    }
    // Изменилось только то, что живёт от старта (DNS выключенной записи), — слать нечего.
    if cmds.is_empty() {
        return Ok(None);
    }
    // До конца шага: пир без сетей не должен попасть во флеш.
    let _hold = if nets.is_some() { Some(w.ndms.saver().hold_for_edit().await) } else { None };
    // Маршрут — раньше адреса пира; лежащему его поставит старт (B54). За реле его ведёт задача (B47).
    if !t.needs_route() && (renewed || rebound) {
        match ep.filter(|_| running) {
            Some(ep) => aside::put(op, t, ep.ip(), wan).await,
            None => aside::release(op, t).await?,
        }
    }
    let r = op.batch(&cmds, None).await;
    let r = peer::tolerate_gone(op, r, &cmds);
    // И при отказе: батч мог примениться частью.
    let v6 = match known.filter(SocketAddr::is_ipv6) {
        Some(v6) if peer_changed && !renewed && running => wg_endpoint(op, l.kernel(), &p.public_key, v6).await,
        _ => Ok(()),
    };
    let saved = dns.save(op, t, &r).await;
    // Отвергнутую правку сменит возврат прежней — сети её пиру не нужны. За возвратом ничего нет: сети — и
    // при отказе части. Но не без ответа с другим ключом: пира с ним может и не быть, сети завели бы его
    // без адреса и PSK.
    let lost = failed(&r).is_none() && p.public_key != old.peer().public_key;
    let put = match ep {
        Some(ep) if nets.is_some() && (r.is_ok() || (pass == Pass::Back && !lost)) => peer::settle(op, &own, l.kernel(), t, ep, nets, r.is_ok()).await,
        _ => Ok(()),
    };
    saved?;
    r?;
    if running && i.addresses != oi.addresses {
        sync_extra(op, old, t, l.kernel()).await;
    }
    v6?;
    put?;
    Ok(ep)
}

/// Полное применение записи (задача туннеля: правка не применилась, `stale`): все
/// настройки записи `t`, без прежней — NDMS мог принять батч частично. Пиры записи NDMS с
/// другим ключом снимаются: остаток неприменённой смены ключа. Endpoint — за
/// стартом/перенацеливанием, `connect` поднятой — тоже; лежащей — здесь: включить её могут без нашего старта
/// (B18). Запись — правда: PSK в ней нет — снятие `{"no":true}`.
/// Дамп `WgRead` PSK не отдаёт, поэтому снятие шлётся и пиру без PSK; ответ NDMS на снятие
/// отсутствующего на стенде не снят (CARRY стенда) — отказ держал бы `stale`.
/// `known` — как у `apply_edit`; нужен только IPv6.
pub async fn reapply(w: &World, id: &TunnelId, t: &Tunnel, known: Option<SocketAddr>) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = reapply_steps(&mut op, t, known.filter(SocketAddr::is_ipv6)).await;
    op.report(r)
}

pub(super) async fn reapply_steps(op: &mut Op<'_>, t: &Tunnel, v6: Option<SocketAddr>) -> Result<(), Reason> {
    let w = op.w;
    // Записи нет в `link` — запись соберёт импорт старта из хранилища.
    let Some(l) = t.link() else { return Ok(()) };
    let own = claim(op, l).await?.ok_or(Reason::RemovedExternally)?;
    let (i, p) = (t.interface(), t.peer());
    let (wg, dev) = (w.wg.clone(), l.kernel().to_owned());
    let mut cmds = peer::strays(op, &own, &[&p.public_key]).await?;
    // Устройства нет (запись выключена) — дампа нет, снимать сети по нему нечего.
    let live = tokio::task::spawn_blocking(move || wg.peers(Family::Wireguard, &dev)).await.ok().and_then(Result::ok);
    let allowed = allowed_ips(&p.allowed_ips);
    let ours = live.iter().flatten().find(|s| awgm_proto::keys::base64(&s.public_key) == p.public_key);
    // `allow-ips` инкрементальное: сети пира в устройстве (их ставит NDMS), которых нет в записи, — снять
    // (приёмка задачи 17), после полного пира (как в правке).
    let nets = ours.iter().flat_map(|s| &s.allowed_ips).filter_map(|(a, n)| ndms_net(&format!("{a}/{n}")));
    let gone: Vec<Value> = nets.filter(|a| !allowed.contains(a)).map(|a| own.peer(own::peer_allow_no(&p.public_key, &a))).collect();
    cmds.push(own.set_description(&link::description(t.name(), op.id)));
    cmds.extend(addresses(&own, t));
    cmds.push(own.mtu_mss(i.mtu));
    cmds.push(own.private_key(&i.private_key));
    cmds.push(match asc::body(&i.awg) {
        Some(a) => own.asc(a),
        None => own.no_asc(),
    });
    let dns = Dns::plan(&own, t, &mut cmds, true, Some(&Vec::new()));
    let psk = p.preshared_key.as_deref().map_or(Psk::Remove, Psk::Set);
    cmds.push(own.peer(own::peer_full(&p.public_key, psk, None, &allowed, p.persistent_keepalive.as_deref(), None)));
    cmds.extend(gone);
    if own.iface().conf != "running" {
        cmds.push(own.peer(own::peer_connect(&p.public_key, via_of(&w.store.get(), t)?.as_deref(), None)));
    }
    let r = op.batch(&cmds, None).await;
    // И при отказе, как в правке. Пира в устройстве не было — `wg set` завёл бы его мимо NDMS.
    let back = match v6 {
        Some(v6) if ours.is_some() => wg_endpoint(op, l.kernel(), &p.public_key, v6).await,
        _ => Ok(()),
    };
    dns.save(op, t, &r).await?;
    r?;
    back
}

/// Привязка пира лежащей или только что поднятой не нами записи — к `via`, одной командой: сеанса у неё нет, адрес
/// поставит старт.
pub async fn bind(w: &World, id: &TunnelId, t: &Tunnel, via: Option<&str>) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = async {
        let Some(l) = t.link() else { return Ok(()) };
        let own = claim(&op, l).await?.ok_or(Reason::RemovedExternally)?;
        op.batch(&[own.peer(own::peer_connect(&t.peer().public_key, via, None))], None).await?;
        Ok(())
    }
    .await;
    op.report(r)
}

/// Серверы имён живут от старта до стопа (`dns_set`): у поднятой записи (или с
/// поставленными) — разница поставленного с записью.
struct Dns {
    /// Индекс первой команды в батче.
    ns: usize,
    gone: Vec<IpAddr>,
    new: Vec<IpAddr>,
    live: bool,
}

impl Dns {
    /// Команды — в конец `cmds`; `changed` — серверы записи могли смениться. `unsure` — `dns_set` роутеру
    /// может не соответствовать: шлются все серверы записи (повторный — не ошибка, стенд KN-1810), а эти,
    /// лишние для неё, снимаются (снятие отсутствующего тихое).
    fn plan(own: &OwnedIface, t: &Tunnel, cmds: &mut Vec<Value>, changed: bool, unsure: Option<&Vec<IpAddr>>) -> Dns {
        let (set, want) = (t.dns_set(), &t.interface().dns);
        let live = changed && (!set.is_empty() || own.iface().conf == "running");
        let (mut gone, mut new) = (Vec::new(), Vec::new());
        if live {
            gone.extend(set.iter().filter(|a| !want.contains(a)));
            gone.extend(unsure.into_iter().flatten().filter(|a| !want.contains(a) && !set.contains(a)));
            new.extend(want.iter().filter(|a| unsure.is_some() || !set.contains(a)));
        }
        let ns = cmds.len();
        cmds.extend(gone.iter().map(|a| own.name_server(*a, true)));
        cmds.extend(new.iter().map(|a| own.name_server(*a, false)));
        Dns { ns, gone, new, live }
    }

    /// Снятый — только принятый; поставленный — и без ответа (мог встать).
    async fn save<T>(self, op: &Op<'_>, t: &Tunnel, r: &Result<T, WriteError>) -> Result<(), Reason> {
        if !self.live {
            return Ok(());
        }
        let Dns { ns, gone, new, .. } = self;
        let f = failed(r);
        let ok = |n: usize| f.as_ref().is_some_and(|f| !f.contains(&n));
        let maybe = |n: usize| f.as_ref().is_none_or(|f| !f.contains(&n));
        let mut next: Vec<IpAddr> =
            t.dns_set().iter().filter(|a| gone.iter().position(|g| g == *a).is_none_or(|p| !ok(ns + p))).copied().collect();
        for (n, a) in new.iter().enumerate() {
            if maybe(ns + gone.len() + n) && !next.contains(a) {
                next.push(*a);
            }
        }
        op.save(move |d, id| record::set_dns(d, id, next)).await
    }
}

/// Другой ключ или другой сервер. Правка ставит тогда пира заново: замена одного endpoint оставила
/// бы сеанс прежнего сервера — WireGuard шлёт им данные новому и лишь через 15 с тишины начинает
/// рукопожатие (стенд, NDMS 5.2.2: без связи 16 с). Смена WAN у поднятой — так же и по той же
/// причине: данные приходят к серверу другим путём, на узел WARP без нашего сеанса (стенд: тоже
/// 16 с). Перенацеливание (`retarget`: WAN переключил сам NDMS, DDNS) сеанс сохраняет.
fn server_changed(t: &Tunnel, old: &Tunnel) -> bool {
    t.peer().public_key != old.peer().public_key || t.peer_endpoint() != old.peer_endpoint()
}

/// Пир целиком: новый (`peer::renew`) или правка прежнего.
/// `ep` и `via` — только у нового пира: без них пир прежний, endpoint и привязка не шлются.
fn peer_cmds(own: &OwnedIface, t: &Tunnel, old: &Tunnel, ep: Option<SocketAddr>, via: Option<&str>) -> Vec<Value> {
    let (p, op) = (t.peer(), old.peer());
    if let Some(ep) = ep {
        return peer::renew(own, t, &op.public_key, ep, via);
    }
    let psk = match (&op.preshared_key, &p.preshared_key) {
        (a, b) if a == b => Psk::Keep,
        (_, Some(k)) => Psk::Set(k),
        // Поле пира инкрементальное: без `{"no":true}` прежний PSK остался бы (стенд 5.02.C.2).
        (Some(_), None) => Psk::Remove,
        (None, None) => Psk::Keep,
    };
    let allowed = allowed_ips(&p.allowed_ips);
    let ka = p.persistent_keepalive.as_deref();
    let mut cmds = vec![own.peer(own::peer_full(&p.public_key, psk, None, &allowed, ka, None))];
    // `allow-ips` инкрементальное: снятые правкой сети — своими командами (приёмка
    // задачи 17), после полного пира: отвергнут он — работающий пир не теряет прежние
    // сети (снятых в новом наборе нет). У нового пира снимать нечего — старый пир
    // уходит целиком.
    let gone = allowed_ips(&op.allowed_ips).into_iter().filter(|a| !allowed.contains(a));
    cmds.extend(gone.map(|a| own.peer(own::peer_allow_no(&p.public_key, &a))));
    cmds
}

fn is_v6(prefix: &str) -> bool {
    prefix.split_once('/').is_some_and(|(a, _)| a.parse::<std::net::Ipv6Addr>().is_ok())
}

pub(super) async fn retarget_steps(op: &mut Op<'_>, ep: SocketAddr, via: Option<&str>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let t = tunnel(&snap, op.id)?;
    // Правка не применена — в NDMS пир прежнего сервера.
    let was = t.on_router();
    let t = was.as_ref().unwrap_or(t);
    // Записи нет — адрес возьмёт следующий старт.
    let Some(l) = t.link() else { return Ok(()) };
    let own = claim(op, l).await?.ok_or(Reason::RemovedExternally)?;
    let key = &t.peer().public_key;
    op.batch(&peer::aim(&own, key, ep, via), None).await?;
    // Устройство `nwgN` есть только у поднятой записи (как в `apply_edit`).
    if own.iface().conf == "running" {
        peer::settle(op, &own, l.kernel(), t, ep, None, true).await?;
    }
    Ok(())
}
