//! nativewg-бэкенд (tunnels B11–B13): запись `WireguardN` прошивки, созданная импортом
//! `.conf`; устройство `nwgN` ведёт NDMS сам, ядру — только `wg set` для IPv6-endpoint.
//! Команды — через `Op` kernel-бэкенда: отчёт знает, что ушло (`Sent`).

use awgm_proto::asc;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use serde_json::Value;

use super::conf;
use super::kernel::{self, Op, Started, WanDev, confirm, drop_dns, drop_iface, failed, may_apply, remove_labelled, tunnel};
use super::link::{self, Link};
use super::own::{self, Claim, OwnedIface, Psk};
use super::peer::{self, allowed_ips, ndms_net, via_of, wg_endpoint};
use super::reason::Reason;
use super::record::{self, Backend, Tunnel, TunnelId};
use super::route;
use super::world::{Report, World};
use crate::ndms::facade::{CreateError, Created};
use crate::ndms::ifaces::Iface;
use crate::ndms::write::{WriteError, tolerate_none};
use awgm_net::wgnl::Family;

mod addresses;
mod aside;
mod edit;
mod relay;

pub use addresses::put_extra;
pub use aside::lead;
pub use edit::{bind, reapply};
pub use relay::{reroute, server_ip};
use addresses::{addresses, sync_extra};
use edit::Pass;
use edit::edit_steps;
use edit::retarget_steps;

/// Запись в NDMS, если её нет (B11): импорт `.conf`, затем настройки по подтверждённому
/// имени. Не отменять (не класть в `select!`): брошенный после POST импорта шаг оставит
/// запись без настроек и без сноса (контракт `Ndms::import_wireguard`).
/// `applied` — запись, ушедшая импортом: от неё задача считает следующую правку. Не импортировали —
/// прежнее.
pub async fn ensure_record(w: &World, id: &TunnelId, applied: &mut Option<Tunnel>) -> Report<()> {
    let mut op = Op::new(w, id);
    // Туннель только что создан — своей записи с меткой быть не может: без списка (П3).
    let r = ensure_steps(&mut op, None, false, applied).await;
    op.report(r)
}

/// Старт. `via` — id WAN или записи родителя (`via_of`); `None` — через любой (`connect: true`). `applied` — как у
/// `ensure_record`: у лежащей записи старт пира с прежним ключом не снимает, и помнить новую нельзя —
/// его снимет правка. `wan` — выход маршрута до сервера; ведёт его прошивка или выход неизвестен — `None`.
pub async fn start(w: &World, id: &TunnelId, via: Option<&str>, wan: Option<WanDev<'_>>, applied: &mut Option<Tunnel>) -> Report<Started> {
    let mut op = Op::new(w, id);
    let r = start_steps(&mut op, via, wan, applied).await;
    op.report(r)
}

pub async fn stop(w: &World, id: &TunnelId) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = stop_steps(&mut op, None).await;
    op.report(r)
}

/// То же по только что прочитанному свежему списку: `down` — первым же запросом. И не поднятой в нём: наш `up` мог
/// ещё не дойти.
pub async fn stop_now(w: &World, id: &TunnelId, listed: &BTreeMap<String, Iface>) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = stop_steps(&mut op, Some(listed)).await;
    op.report(r)
}

/// Запись NDMS снесена не нами (B21): серверы имён ушли с ней — набор забывается, затем
/// снимается `link`. Команд нет. `link` уже не на `ndms` (сменился) — не трогается ничего.
pub async fn forget_link(w: &World, id: &TunnelId, ndms: &str) -> Report<()> {
    let op = Op::new(w, id);
    let r = async {
        let snap = w.store.get();
        let t = tunnel(&snap, id)?;
        if t.link().is_none_or(|l| l.ndms() != ndms) {
            return Ok(());
        }
        drop_dns(&op, None).await?;
        aside::release(&op, t).await?;
        op.save(|d, id| record::set_link(d, id, None)).await
    }
    .await;
    op.report(r)
}

/// Снос записи. Отчёт — и при отказе: упавший снос уже мог послать `down`.
pub async fn remove(w: &World, id: &TunnelId) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = match remove_steps(&mut op).await {
        Ok(()) => kernel::release_route(&op).await,
        e => e,
    };
    op.report(r)
}

/// Правка работающей записи (Р14): `old` — что стоит в NDMS, `t` — новая. Обе даёт задача: она помнит,
/// какая запись применена (`Task::applied`).
/// `again` — эта правка роутеру уже уходила или могла уйти.
/// `Some` — новый адрес endpoint ушёл в NDMS: память задачи берёт его (финальное ревью).
/// `known` — адрес, на котором пир стоит сейчас: на него смена WAN ставит нового пира, без DNS, а
/// IPv6 возвращается после правки полей пира (`wg_endpoint`). `wan` — как у `start`, по новой записи.
pub async fn apply_edit(
    w: &World,
    id: &TunnelId,
    old: &Tunnel,
    t: &Tunnel,
    known: Option<SocketAddr>,
    wan: Option<WanDev<'_>>,
    again: bool,
) -> Report<Option<SocketAddr>> {
    let mut op = Op::new(w, id);
    let r = edit_steps(&mut op, old, t, known, wan, if again { Pass::Again } else { Pass::First }).await;
    op.report(r)
}

/// Возврат записи `t` после отвергнутой `new` (R092): что из `new` встало, неизвестно, её пира в записи
/// может и не быть. `known` — адрес прежнего сервера: на него пир встаёт без DNS. `wan` — его выход.
pub async fn restore(
    w: &World,
    id: &TunnelId,
    new: &Tunnel,
    t: &Tunnel,
    known: Option<SocketAddr>,
    wan: Option<WanDev<'_>>,
) -> Report<Option<SocketAddr>> {
    let mut op = Op::new(w, id);
    let r = edit_steps(&mut op, new, t, known, wan, Pass::Back).await;
    op.report(r)
}

/// Новый адрес endpoint без перезапуска (failover, DDNS).
pub async fn retarget(w: &World, id: &TunnelId, endpoint: SocketAddr, via: Option<&str>) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = retarget_steps(&mut op, endpoint, via).await;
    op.report(r)
}

impl Op<'_> {
    /// Батч в NDMS. `updown` — индекс и направление элемента `up`, правило `Sent::updown`:
    /// элемент принят или ответа нет — `Some(dir)`, отвергнут — прежнее.
    pub(super) async fn batch(&mut self, cmds: &[Value], updown: Option<(usize, bool)>) -> Result<Vec<Value>, WriteError> {
        self.mark();
        let r = self.w.ndms.write_batch(cmds, tolerate_none).await;
        if let Some((i, dir)) = updown
            && may_apply_at(&r, i)
        {
            self.updown = Some(dir);
        }
        r
    }
}

/// Элемент `i` батча мог примениться.
fn may_apply_at<T>(r: &Result<T, WriteError>, i: usize) -> bool {
    match r {
        Err(WriteError::Batch { failures, .. }) => !failures.iter().any(|(n, _)| *n == i),
        r => may_apply(r),
    }
}

/// Метка решает одна: без неё nativewg-запись не наша (у прошивочной записи нет признака
/// устройства, как amneziawg у kernel).
fn prove(op: &Op<'_>, iface: Iface, l: &Link) -> Result<OwnedIface, Reason> {
    own::prove(iface, op.id, Claim::Link { link: l, amneziawg: false })
}

/// Запись по `link`, доказанно наша; `None` — записи нет.
async fn claim(op: &Op<'_>, l: &Link) -> Result<Option<OwnedIface>, Reason> {
    match confirm(op.w, l.ndms()).await? {
        Some(i) => prove(op, i, l).map(Some),
        None => Ok(None),
    }
}

/// `ep` — уже разрешённый адрес (старт); `None` — разрешить здесь. `resume` — искать свою
/// запись без `link` (Р22): у старта — да, у только что созданного туннеля — нет (П3).
async fn ensure_steps(op: &mut Op<'_>, ep: Option<SocketAddr>, resume: bool, applied: &mut Option<Tunnel>) -> Result<(), Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    if t.link().is_some() {
        return Ok(());
    }
    // Своя запись с меткой без `link` (падение между батчем настроек и `set_link`, Р22) —
    // принимается, а не импортируется вторая рядом с ней.
    let map = if resume { w.ndms.ifaces().confirm_all().await.map_err(|e| Reason::Ndms(e.to_string()))? } else { Default::default() };
    if let Some(i) = map.values().find(|i| i.kind == "Wireguard" && link::owner(&i.description).as_ref() == Some(op.id)) {
        let k = w.ndms.ifaces().kernel_name(i).ok_or_else(|| Reason::Ndms(format!("{}: нет имени ядра", i.id)))?;
        let l = Link::from_system(Backend::NativeWg, i.id.clone(), k);
        // Запись могли сменить после падения: в NDMS — импортированное, с прежним пиром и ключом.
        let linked = move |d: &mut _, id: &_| {
            record::set_link(d, id, Some(l))?;
            record::set_stale(d, id, true)
        };
        op.save(linked).await?;
        let snap = w.store.get();
        let t = tunnel(&snap, op.id)?;
        edit::reapply_steps(op, t, None).await?;
        op.save(|d, id| record::set_stale(d, id, false)).await?;
        *applied = Some(t.clone());
        return Ok(());
    }
    if !w.release.as_ref().is_some_and(|r| r.supports_nativewg()) {
        // Версия не прочитана — тоже отказ: импорт на прошивке без ASC 3.x поднял бы
        // туннель без обфускации (Q6).
        return Err(Reason::Unsupported("nativewg — с прошивки 5.02.A.11".into()));
    }
    let (l, own) = import_record(op, t, ep).await?;
    // Запись сменили, пока шёл импорт: на роутере — импортированная.
    let config = t.config();
    let linked = move |d: &mut _, id: &_| {
        record::set_link(d, id, Some(l))?;
        record::set_working(d, id, Some(config))
    };
    if let Err(e) = op.save(linked).await {
        discard(op, own.id()).await;
        return Err(e);
    }
    *applied = Some(t.clone());
    Ok(())
}

/// Новая запись прошивки по `t`, выключенная, с меткой и настройками; `link` пишет вызывающий. `ep` — как у
/// `ensure_steps`. Отказ своей записи не оставляет.
pub(super) async fn import_record(op: &mut Op<'_>, t: &Tunnel, ep: Option<SocketAddr>) -> Result<(Link, OwnedIface), Reason> {
    let w = op.w;
    // Привязывать не к чему (у родителя ещё нет записи) — не заводим и своей: включённая в веб-морде, она пошла
    // бы мимо него. Заведёт старт.
    let via = via_of(&w.store.get(), t)?;
    let ep = match ep {
        Some(ep) => Some(ep),
        None => route::resolve_endpoint(&*w.dns, &t.peer_endpoint()).await.ok(),
    };
    // Имя хоста в NDMS не идёт (B12): не разрешилось или IPv6 — заглушка, адрес ставит старт.
    let ep = ep.filter(SocketAddr::is_ipv4).unwrap_or_else(peer::placeholder);
    op.mark();
    let file = format!("{}.conf", op.id);
    // Замок создания (В3) — на время импорта: модуль, создающий `WireguardN` в тот же миг,
    // не отдаст свою запись в кредит импорта (П5).
    let flight = w.ndms.creation_flight().await;
    let imported = w.ndms.import_wireguard(conf::import(t, ep).as_bytes(), &file, link::nativewg_name, &flight).await;
    drop(flight);
    let created = match imported {
        Ok(c) => c,
        Err(e) => return Err(import_failed(op, e)),
    };
    let name = created.id().to_owned();
    // Р22: метка — до `link`; `link` без метки после падения доказал бы свою запись чужой.
    // Падение между импортом и меткой — сирота без метки (названная потеря Р22).
    // П4 (решение владельца 21.12): списка после подтверждённого создания нет. Цена: запись,
    // снесённую не нами в эти миллисекунды, батч настроек не отличит (rci B8 — обращение к
    // отсутствующей могло создать её заново); отказ батча — снос созданного.
    if let Err(e) = settle(op, t, &created, via.as_deref()).await {
        discard(op, &name).await;
        return Err(e);
    }
    Ok((Link::from_system(Backend::NativeWg, name, created.kernel().to_owned()), own::created(&created, "Wireguard")))
}

/// Настройки, которых нет в `.conf`, по подтверждённому имени. `down` — страховка: импорт
/// оставляет запись выключенной (стенд 5.02.C.2), `up:false` выключенной не вредит.
/// keepalive — из записи: импорт ставит 15 и без `PersistentKeepalive` (стенд 5.02.C.2,
/// приёмка задачи 17), а старт его не шлёт. Привязка (`via`) — сразу: включить могут и в веб-морде, без
/// нашего старта (B18).
async fn settle(op: &mut Op<'_>, t: &Tunnel, created: &Created, via: Option<&str>) -> Result<(), Reason> {
    let own = own::created(created, "Wireguard");
    let p = t.peer();
    let cmds = [
        own.describe(&link::description(t.name(), op.id)),
        own.ip_global(),
        own.mtu_mss(t.interface().mtu),
        own.peer(own::peer_keepalive(&p.public_key, p.persistent_keepalive.as_deref())),
        own.peer(own::peer_connect(&p.public_key, via, None)),
        own.down(),
    ];
    op.batch(&cmds, Some((cmds.len() - 1, false))).await?;
    Ok(())
}

fn import_failed(op: &Op<'_>, e: CreateError) -> Reason {
    match e {
        CreateError::Write(e @ WriteError::Transport(_)) => {
            // Имя выбирает NDMS: без ответа его не узнать — запись могла остаться.
            crate::log::warn(format_args!("туннель {}: импорт без ответа, запись могла остаться: {e}", op.id));
            Reason::from(e)
        }
        CreateError::Write(e) => Reason::from(e),
        CreateError::NotCreated { messages } => Reason::Rejected(messages.join("; ")),
        e @ CreateError::NoFreeIndex => Reason::Rejected(e.to_string()),
        e @ CreateError::Unconfirmed { removed: true, .. } => Reason::Ndms(e.to_string()),
        e @ CreateError::Unconfirmed { removed: false, .. } => {
            crate::log::error(format_args!("туннель {}: запись осталась в NDMS: {e}", op.id));
            Reason::Ndms(e.to_string())
        }
    }
}

/// Снос записи, созданной этой попыткой (с удержанием сохранения, rci B9). `link` ещё не
/// записан — чистить в хранилище нечего.
pub(super) async fn discard(op: &Op<'_>, name: &str) {
    let hold = op.w.ndms.saver().hold_for_removal().await;
    op.mark();
    if let Err(e) = op.w.ndms.remove(name, &hold).await {
        crate::log::error(format_args!("туннель {}: запись {name} не снесена: {e}", op.id));
    }
}

async fn start_steps(op: &mut Op<'_>, via: Option<&str>, wan: Option<WanDev<'_>>, applied: &mut Option<Tunnel>) -> Result<Started, Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    // Адрес — до любой команды: отказ `Dns` не создаёт запись.
    let ep = peer::server(w, t).await?;
    let relayed = if t.relay_port().is_some() { Some(relay::server_ip(w, t, t.endpoint_route().map(|r| r.ip)).await?) } else { None };
    // Намерение снято, пока ждали резолв, — не создавать запись под отменённый старт.
    if record::enabled_proof(&w.store.get(), op.id).is_none() {
        return Ok(Started::Withdrawn);
    }
    // `link` нет — запись создаётся здесь, при любом поводе старта (`Enable`, повтор
    // причины по таблице задачи 12 и т. д.).
    ensure_steps(op, Some(ep), true, applied).await?;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    let l = t.link().ok_or_else(|| Reason::Kernel("link пропал после создания".into()))?;
    let Some(own) = claim(op, l).await? else {
        op.save(|d, id| record::set_link(d, id, None)).await?;
        return Err(Reason::RemovedExternally);
    };
    // До `up`: пакеты реле ушли бы в туннель, ставший основным подключением (B32), а обычного пира — в движок (B54).
    // Старт отменён — снимет «Стоп».
    match relayed {
        Some(ip) => kernel::through_wan(op, ip, wan, l.kernel()).await?,
        None => aside::put(op, t, ep.ip(), wan).await,
    }
    // Пир ставится заново, как при смене сервера: иначе первое рукопожатие ушло бы на `0.0.0.0`
    // (R062, `peer`). Прежним порядком — поднятая не нами (сеанс живой) и IPv6 (сети и keepalive пишут
    // ядру заглушку, и рукопожатие ушло бы на неё).
    let bare = ep.is_ipv4() && own.iface().conf != "running";
    let hold = if bare { Some(w.ndms.saver().hold_for_edit().await) } else { None };
    // Намерение — заново прямо перед батчем (ревью C2): «Стоп» во время старта.
    let Some(proof) = record::enabled_proof(&w.store.get(), op.id) else { return Ok(Started::Withdrawn) };
    let i = t.interface();
    let key = &t.peer().public_key;
    let mut cmds = vec![match asc::body(&i.awg) {
        Some(p) => own.asc(p),
        // Снятие отсутствующего тихо (стенд 5.02.C.2): прежний ASC не переживёт старт.
        None => own.no_asc(),
    }];
    cmds.extend(addresses(&own, t));
    cmds.push(own.mtu_mss(i.mtu));
    let ns = cmds.len();
    cmds.extend(i.dns.iter().map(|a| own.name_server(*a, false)));
    // Ключ интерфейса старт не досылает (B13, F650): он в записи с импорта или правки.
    let nets = bare.then(|| peer::nets(&own, t));
    cmds.extend(if bare { peer::renew(&own, t, key, ep, via) } else { peer::aim(&own, key, ep, via) });
    cmds.push(own.up(&proof));
    let r = op.batch(&cmds, Some((cmds.len() - 1, true))).await;
    let r = peer::tolerate_gone(op, r, &cmds);
    // Сервер имён, который мог встать, — в `owned` (ревью N10): снимет его «Стоп».
    let f = failed(&r);
    let mut set = t.dns_set().to_vec();
    for (n, a) in i.dns.iter().enumerate() {
        if f.as_ref().is_none_or(|f| !f.contains(&(ns + n))) && !set.contains(a) {
            set.push(*a);
        }
    }
    let saved = op.save(move |d, id| record::set_dns(d, id, set)).await;
    let put = peer::settle(op, &own, l.kernel(), t, ep, nets, r.is_ok()).await;
    // Новый пир мог встать без сетей, PSK или адреса — следующий шаг применит запись целиком.
    if bare
        && (r.is_err() || put.is_err())
        && let Err(e) = op.save(|d, id| record::set_stale(d, id, true)).await
    {
        crate::log::warn(format_args!("туннель {}: признак «не применено» не записан: {e}", op.id));
    }
    drop(hold);
    r?;
    put?;
    saved?;
    Ok(Started::Up(Some(ep)))
}

async fn stop_steps(op: &mut Op<'_>, listed: Option<&BTreeMap<String, Iface>>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    // Записи нет — серверы имён ушли вместе с ней; набор — забыть.
    let t = tunnel(&snap, op.id)?;
    let Some(l) = t.link() else {
        drop_dns(op, None).await?;
        return aside::release(op, t).await;
    };
    let own = match listed {
        Some(map) => map.get(l.ndms()).cloned().map(|i| prove(op, i, l)).transpose()?,
        None => claim(op, l).await?,
    };
    let down = match own {
        Some(own) => teardown(op, &own, listed.is_some(), true).await,
        // Записи нет — её серверы имён ушли вместе с ней.
        None => drop_dns(op, None).await,
    };
    // Обычному маршрут не нужен и при отказе: повтора остановки ради него не будет.
    if t.needs_route() {
        down?;
        return aside::release(op, t).await;
    }
    aside::release(op, t).await?;
    down
}

/// Поднятой (в том числе не нами, ревью N6) — `down`, параметр `down` — и не поднятой; отказ возвращается (F1020).
/// Серверы имён — по признаку «поставлено нами», а не по тому, слали ли `down` (ревью N10).
/// `last` — после `teardown` шаг ничего не шлёт (остановка, не снос).
async fn teardown(op: &mut Op<'_>, own: &OwnedIface, down: bool, last: bool) -> Result<(), Reason> {
    if down || own.iface().conf == "running" {
        // `down` — последняя команда, если снимать нечего (`Sent::lost`, ревью I1).
        let snap = op.w.store.get();
        let t = tunnel(&snap, op.id)?;
        let last = last && t.dns_set().is_empty() && (t.endpoint_route().is_none() || !t.needs_route());
        if let Err(e) = op.updown(&own.down(), false).await {
            op.lost = last && op.updown == Some(false);
            return Err(e);
        }
    }
    drop_dns(op, Some(own)).await
}

async fn remove_steps(op: &mut Op<'_>) -> Result<(), Reason> {
    let w = op.w;
    let snap = w.store.get();
    let Some(l) = tunnel(&snap, op.id)?.link() else {
        drop_dns(op, None).await?;
        return remove_labelled(op).await;
    };
    // Записи нет — `no interface` не шлём: по отсутствующей он даёт E в журнале роутера.
    let Some(own) = claim(op, l).await? else {
        drop_dns(op, None).await?;
        return op.save(|d, id| record::set_link(d, id, None)).await;
    };
    // После последней проверки, способной отказать без команд (B10).
    let hold = w.ndms.saver().hold_for_removal().await;
    teardown(op, &own, false, false).await?;
    drop_iface(op, &own, hold).await?;
    op.save(|d, id| record::set_link(d, id, None)).await
}

#[cfg(test)]
mod tests {
    mod peer;
    mod relay;
    mod aside;

    mod harness;
    mod start;
    mod stop;
    mod edit;
    mod addresses;
    mod adopt;
    mod endpoint;

    use harness::*;
    use harness::apply_edit;
    use super::*;
    use crate::ndms::Firmware;
    use crate::ndms::firmware::Release;
    use crate::ndms::hooks::SPOOL_FILE;
    use crate::ndms::save::{SAVE_FALLBACK, SAVE_MAX_WAIT, SAVE_WINDOW};
    use crate::sys::exec::{IP, Recorder, Reply as Run, WG};
    use awgm_net::wgnl::{FakeWg, PeerStat};
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::link::Link;
    use crate::tunnel::record::{self, Backend, PeerEdit, TunnelCreate, TunnelEdit, WanRef, sample};
    use crate::tunnel::route::Resolve;
    use crate::tunnel::world::{Sent, test_world};
    use serde_json::{Value, json};
    use std::future::Future;
    use std::io::Write;
    use std::net::IpAddr;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::time::Instant;
}
