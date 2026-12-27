//! Правка записи nativewg: различия, повторное применение, пир и перенацеливание.

use super::*;

/// `back` — возврат прежней записи (`restore`), следующей попытки за ним нет.
pub(super) async fn edit_steps(
    op: &mut Op<'_>,
    old: &Tunnel,
    t: &Tunnel,
    known: Option<SocketAddr>,
    back: bool,
) -> Result<Option<SocketAddr>, Reason> {
    let w = op.w;
    let (i, oi) = (t.interface(), old.interface());
    let peer_changed = t.peer() != old.peer();
    if t.name() == old.name() && i == oi && !peer_changed && t.wan() == old.wan() {
        return Ok(None);
    }
    // Записи нет в `link` — правка уйдёт с импортом.
    let Some(l) = t.link() else { return Ok(None) };
    // Обращение к отсутствующей записи создало бы её (rci B8).
    let own = claim(op, l).await?.ok_or(Reason::RemovedExternally)?;
    // Новый пир или новый endpoint — адрес разрешается здесь, отказ — до любой команды
    // (B13). Ключ и endpoint прежние — endpoint не шлётся (у пира остаётся свой), а при смене
    // WAN он известен: DNS правку не держит (R2). WAN лежащей записи поставит старт.
    let running = own.iface().conf == "running";
    let moved = server_changed(t, old);
    let renewed = moved || (running && t.wan() != old.wan());
    let ep = match known {
        _ if !renewed => None,
        Some(ep) if !moved || back => Some(ep),
        _ => Some(route::resolve_endpoint(&*w.dns, &t.peer().endpoint).await.map_err(Reason::Dns)?),
    };
    let mut cmds = Vec::new();
    // У повтора отвергнутой правки имя прежней записи неизвестно: шлётся всегда.
    if t.name() != old.name() || t.on_router().is_some() {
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
        cmds.push(match conf::asc(&i.awg) {
            Some(p) => own.asc(p),
            None => own.no_asc(),
        });
    }
    let dns = Dns::plan(&own, t, &mut cmds, i.dns != oi.dns);
    let no = cmds.len();
    if peer_changed || renewed {
        cmds.extend(peer_cmds(&own, t, old, ep));
    }
    // У лежащей записи рукопожатия не будет, ждать адреса нечего — сети сразу, тем же батчем: между
    // двумя запросами ядро может упасть.
    let p = t.peer();
    let mut nets = renewed.then(|| peer::nets(&own, t));
    if !running {
        cmds.extend(nets.take());
    }
    // Изменилось только то, что живёт от старта (DNS и WAN выключенной записи), — слать нечего.
    if cmds.is_empty() {
        return Ok(None);
    }
    // До конца шага: пир без сетей не должен попасть во флеш.
    let _hold = if nets.is_some() { Some(w.ndms.saver().hold_for_edit().await) } else { None };
    let r = op.batch(&cmds, None).await;
    // Пира, которого снимаем, может не быть: возвращаем прежнего или прошлый возврат не удался.
    let r = if renewed && (back || t.stale()) { peer::tolerate_gone(op, r, no) } else { r };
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
        Some(ep) if nets.is_some() && (r.is_ok() || (back && !lost)) => peer::settle(op, &own, l.kernel(), t, ep, nets, r.is_ok()).await,
        _ => Ok(()),
    };
    saved?;
    r?;
    v6?;
    put?;
    Ok(ep)
}

/// Полное применение записи (задача туннеля: правка не применилась, `stale`): все
/// настройки записи `t`, без прежней — NDMS мог принять батч частично. Ключи пиров
/// устройства, кроме ключа записи, снимаются: остаток неприменённой смены ключа; ключей
/// нет в дампе — `peer no` не шлётся (отсутствующий не снимаем). Endpoint и `connect` —
/// за стартом/перенацеливанием. Запись — правда: PSK в ней нет — снятие `{"no":true}`.
/// Дамп `WgRead` PSK не отдаёт, поэтому снятие шлётся и пиру без PSK; ответ NDMS на снятие
/// отсутствующего на стенде не снят (CARRY стенда) — отказ держал бы `stale`.
/// `known` — как у `apply_edit`; нужен только IPv6.
pub async fn reapply(w: &World, id: &TunnelId, t: &Tunnel, known: Option<SocketAddr>) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = reapply_steps(&mut op, t, known.filter(SocketAddr::is_ipv6)).await;
    op.report(r)
}

async fn reapply_steps(op: &mut Op<'_>, t: &Tunnel, v6: Option<SocketAddr>) -> Result<(), Reason> {
    let w = op.w;
    // Записи нет в `link` — запись соберёт импорт старта из хранилища.
    let Some(l) = t.link() else { return Ok(()) };
    let own = claim(op, l).await?.ok_or(Reason::RemovedExternally)?;
    let (i, p) = (t.interface(), t.peer());
    let (wg, dev) = (w.wg.clone(), l.kernel().to_owned());
    // Устройства нет (запись выключена) — дампа нет, снимать по нему нечего.
    let live = tokio::task::spawn_blocking(move || wg.peers(Family::Wireguard, &dev)).await.ok().and_then(Result::ok);
    let allowed = allowed_ips(&p.allowed_ips);
    let (mut cmds, mut gone, mut ours) = (Vec::new(), Vec::new(), false);
    for s in live.iter().flatten() {
        let k = forms::base64(&s.public_key);
        if k != p.public_key {
            cmds.push(own.peer(own::peer_no(&k)));
            continue;
        }
        ours = true;
        // `allow-ips` инкрементальное: сети пира в устройстве (их ставит NDMS), которых нет
        // в записи, — снять (приёмка задачи 17), после полного пира (как в правке). Дампа
        // нет — снимать по нему нечего.
        let nets = s.allowed_ips.iter().filter_map(|(a, n)| ndms_net(&format!("{a}/{n}"))).filter(|a| !allowed.contains(a));
        gone.extend(nets.map(|a| own.peer(own::peer_allow_no(&k, &a))));
    }
    cmds.push(own.set_description(&link::description(t.name(), op.id)));
    cmds.extend(addresses(&own, t));
    cmds.push(own.mtu_mss(i.mtu));
    cmds.push(own.private_key(&i.private_key));
    cmds.push(match conf::asc(&i.awg) {
        Some(a) => own.asc(a),
        None => own.no_asc(),
    });
    let dns = Dns::plan(&own, t, &mut cmds, true);
    let psk = p.preshared_key.as_deref().map_or(Psk::Remove, Psk::Set);
    cmds.push(own.peer(own::peer_full(&p.public_key, psk, None, &allowed, p.persistent_keepalive.as_deref())));
    cmds.extend(gone);
    let r = op.batch(&cmds, None).await;
    // И при отказе, как в правке. Пира в устройстве не было — `wg set` завёл бы его мимо NDMS.
    let back = match v6 {
        Some(v6) if ours => wg_endpoint(op, l.kernel(), &p.public_key, v6).await,
        _ => Ok(()),
    };
    dns.save(op, t, &r).await?;
    r?;
    back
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
    /// Команды — в конец `cmds`; `changed` — серверы записи могли смениться.
    fn plan(own: &OwnedIface, t: &Tunnel, cmds: &mut Vec<Value>, changed: bool) -> Dns {
        let (set, want) = (t.dns_set(), &t.interface().dns);
        let live = changed && (!set.is_empty() || own.iface().conf == "running");
        let (gone, new): (Vec<IpAddr>, Vec<IpAddr>) = if live {
            (set.iter().filter(|a| !want.contains(a)).copied().collect(), want.iter().filter(|a| !set.contains(a)).copied().collect())
        } else {
            (Vec::new(), Vec::new())
        };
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
        next.extend(new.iter().enumerate().filter(|(n, _)| maybe(ns + gone.len() + n)).map(|(_, a)| *a));
        op.save(move |d, id| record::set_dns(d, id, next)).await
    }
}

/// Другой ключ или другой сервер. Правка ставит тогда пира заново: замена одного endpoint оставила
/// бы сеанс прежнего сервера — WireGuard шлёт им данные новому и лишь через 15 с тишины начинает
/// рукопожатие (стенд, NDMS 5.2.2: без связи 16 с). Смена WAN у поднятой — так же и по той же
/// причине: данные приходят к серверу другим путём, на узел WARP без нашего сеанса (стенд: тоже
/// 16 с). Перенацеливание (`retarget`: WAN переключил сам NDMS, DDNS) сеанс сохраняет.
fn server_changed(t: &Tunnel, old: &Tunnel) -> bool {
    let (p, op) = (t.peer(), old.peer());
    p.public_key != op.public_key || p.endpoint != op.endpoint
}

/// Правка ставит пира заново: отказ оставил бы туннель без сервера, поэтому за ним — `restore`.
pub fn renews(old: &Tunnel, t: &Tunnel) -> bool {
    server_changed(t, old) || t.wan() != old.wan()
}

/// Пир целиком: новый (`peer::renew`) или правка прежнего.
/// `ep` — только у нового пира: без него пир прежний, и endpoint не шлётся.
fn peer_cmds(own: &OwnedIface, t: &Tunnel, old: &Tunnel, ep: Option<SocketAddr>) -> Vec<Value> {
    let (p, op) = (t.peer(), old.peer());
    if let Some(ep) = ep {
        return peer::renew(own, t, &op.public_key, ep, via_of(t));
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
    let mut cmds = vec![own.peer(own::peer_full(&p.public_key, psk, None, &allowed, ka))];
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
    // Правка отвергнута — в NDMS пир прежнего сервера.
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
