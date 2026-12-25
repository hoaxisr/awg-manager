//! nativewg-бэкенд (tunnels B11–B13): запись `WireguardN` прошивки, созданная импортом
//! `.conf`; устройство `nwgN` ведёт NDMS сам, ядру — только `wg set` для IPv6-endpoint.
//! Команды — через `Op` kernel-бэкенда: отчёт знает, что ушло (`Sent`).

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde_json::Value;
use tokio::time::{sleep, timeout};

use super::conf;
use super::kernel::{self, Op, Started, confirm, drop_dns, may_apply, tunnel};
use super::link::{self, Link};
use super::own::{self, Claim, OwnedIface, Psk};
use super::reason::Reason;
use super::record::{self, Backend, Tunnel, TunnelId, WanRef};
use super::route;
use super::world::{Report, World};
use crate::ndms::facade::{CreateError, Created};
use crate::ndms::forms;
use crate::ndms::ifaces::Iface;
use crate::ndms::transport::RciError;
use crate::ndms::write::{WriteError, tolerate_none};
use crate::sys::exec::{Cmd, Runner, WG};
use crate::sys::wgnl::Family;

/// Запись в NDMS, если её нет (B11): импорт `.conf`, затем настройки по подтверждённому
/// имени. Не отменять (не класть в `select!`): брошенный после POST импорта шаг оставит
/// запись без настроек и без сноса (контракт `Ndms::import_wireguard`).
pub async fn ensure_record(w: &World, id: &TunnelId) -> Report<()> {
    let mut op = Op::new(w, id);
    // Туннель только что создан — своей записи с меткой быть не может: без списка (П3).
    let r = ensure_steps(&mut op, None, false).await;
    op.report(r)
}

/// Старт. `via` — id WAN при явной привязке; `None` — через любой (`connect: true`).
pub async fn start(w: &World, id: &TunnelId, via: Option<&str>) -> Report<Started> {
    let mut op = Op::new(w, id);
    let r = start_steps(&mut op, via).await;
    op.report(r)
}

pub async fn stop(w: &World, id: &TunnelId) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = stop_steps(&mut op).await;
    op.report(r)
}

/// Запись NDMS снесена не нами (B21): серверы имён ушли с ней — набор забывается, затем
/// снимается `link`. Команд нет. `link` уже не на `ndms` (сменился) — не трогается ничего.
pub async fn forget_link(w: &World, id: &TunnelId, ndms: &str) -> Report<()> {
    let op = Op::new(w, id);
    let r = async {
        if tunnel(&w.store.get(), id)?.link().is_none_or(|l| l.ndms() != ndms) {
            return Ok(());
        }
        drop_dns(&op, None).await?;
        op.save(|d, id| record::set_link(d, id, None)).await
    }
    .await;
    op.report(r)
}

/// Снос записи. Отчёт — и при отказе: упавший снос уже мог послать `down`.
pub async fn remove(w: &World, id: &TunnelId) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = remove_steps(&mut op).await;
    op.report(r)
}

/// Правка работающей записи (Р14): новая запись — из хранилища, `old` — какой была.
/// `Some` — новый адрес endpoint ушёл в NDMS: память задачи берёт его (финальное ревью).
/// `known` — адрес, на котором пир стоит сейчас: на него смена WAN ставит нового пира, без DNS, а
/// IPv6 возвращается после правки полей пира (`wg_endpoint`).
pub async fn apply_edit(w: &World, id: &TunnelId, old: &Tunnel, known: Option<SocketAddr>) -> Report<Option<SocketAddr>> {
    let mut op = Op::new(w, id);
    let r = edit_steps(&mut op, old, known).await;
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
    async fn batch(&mut self, cmds: &[Value], updown: Option<(usize, bool)>) -> Result<Vec<Value>, WriteError> {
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

/// Индексы отвергнутых элементов; `None` — ответа нет, любой мог примениться.
fn failed<T>(r: &Result<T, WriteError>) -> Option<Vec<usize>> {
    match r {
        Ok(_) => Some(Vec::new()),
        Err(WriteError::Batch { failures, .. }) => Some(failures.iter().map(|(n, _)| *n).collect()),
        Err(_) => None,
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

/// Адрес для NDMS (B12): IPv4 — как есть; IPv6 NDMS не принимает (ни импорт, ни команды
/// пира) — заглушка, настоящий ставит `wg set` в ядро.
fn ndms_endpoint(ep: SocketAddr) -> String {
    if ep.is_ipv4() { ep.to_string() } else { conf::NDMS_ENDPOINT_PLACEHOLDER.to_owned() }
}

fn placeholder() -> SocketAddr {
    // Инвариант: константа — литерал `ip:port`.
    conf::NDMS_ENDPOINT_PLACEHOLDER.parse().expect("заглушка — ip:port")
}

/// `ep` — уже разрешённый адрес (старт); `None` — разрешить здесь. `resume` — искать свою
/// запись без `link` (Р22): у старта — да, у только что созданного туннеля — нет (П3).
async fn ensure_steps(op: &mut Op<'_>, ep: Option<SocketAddr>, resume: bool) -> Result<(), Reason> {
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
        return op.save(move |d, id| record::set_link(d, id, Some(l))).await;
    }
    if !w.release.as_ref().is_some_and(|r| r.supports_nativewg()) {
        // Версия не прочитана — тоже отказ: импорт на прошивке без ASC 3.x поднял бы
        // туннель без обфускации (Q6).
        return Err(Reason::Unsupported("nativewg — с прошивки 5.02.A.11".into()));
    }
    let ep = match ep {
        Some(ep) => Some(ep),
        None => route::resolve_endpoint(&*w.dns, &t.peer().endpoint).await.ok(),
    };
    // Имя хоста в NDMS не идёт (B12): не разрешилось или IPv6 — заглушка, адрес ставит старт.
    let ep = ep.filter(SocketAddr::is_ipv4).unwrap_or_else(placeholder);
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
    if let Err(e) = settle(op, t, &created).await {
        discard(op, &name).await;
        return Err(e);
    }
    let l = Link::from_system(Backend::NativeWg, name.clone(), created.kernel().to_owned());
    if let Err(e) = op.save(move |d, id| record::set_link(d, id, Some(l))).await {
        discard(op, &name).await;
        return Err(e);
    }
    Ok(())
}

/// Настройки, которых нет в `.conf`, по подтверждённому имени. `down` — страховка: импорт
/// оставляет запись выключенной (стенд 5.02.C.2), `up:false` выключенной не вредит.
/// keepalive — из записи: импорт ставит 15 и без `PersistentKeepalive` (стенд 5.02.C.2,
/// приёмка задачи 17), а старт его не шлёт.
async fn settle(op: &mut Op<'_>, t: &Tunnel, created: &Created) -> Result<(), Reason> {
    let own = own::created(created, "Wireguard");
    let p = t.peer();
    let cmds = [
        own.describe(&link::description(t.name(), op.id)),
        own.ip_global(),
        own.mtu_mss(t.interface().mtu),
        own.peer(own::peer_keepalive(&p.public_key, p.persistent_keepalive.as_deref())),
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
async fn discard(op: &Op<'_>, name: &str) {
    let hold = op.w.ndms.saver().hold_for_removal().await;
    op.mark();
    if let Err(e) = op.w.ndms.remove(name, &hold).await {
        crate::log::error(format_args!("туннель {}: запись {name} не снесена: {e}", op.id));
    }
}

async fn start_steps(op: &mut Op<'_>, via: Option<&str>) -> Result<Started, Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    // Адрес — до любой команды: отказ `Dns` не создаёт запись.
    let ep = route::resolve_endpoint(&*w.dns, &t.peer().endpoint).await.map_err(Reason::Dns)?;
    // Намерение снято, пока ждали резолв, — не создавать запись под отменённый старт.
    if record::enabled_proof(&w.store.get(), op.id).is_none() {
        return Ok(Started::Withdrawn);
    }
    // `link` нет — запись создаётся здесь, при любом поводе старта (`Enable`, повтор
    // причины по таблице задачи 12 и т. д.).
    ensure_steps(op, Some(ep), true).await?;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    let l = t.link().ok_or_else(|| Reason::Kernel("link пропал после создания".into()))?;
    let Some(own) = claim(op, l).await? else {
        op.save(|d, id| record::set_link(d, id, None)).await?;
        return Err(Reason::RemovedExternally);
    };
    // Намерение — заново прямо перед батчем (ревью C2): «Стоп» во время старта.
    let Some(proof) = record::enabled_proof(&w.store.get(), op.id) else { return Ok(Started::Withdrawn) };
    let i = t.interface();
    let key = &t.peer().public_key;
    let mut cmds = vec![match conf::asc(&i.awg) {
        Some(p) => own.asc(p),
        // Снятие отсутствующего тихо (стенд 5.02.C.2): прежний ASC не переживёт старт.
        None => own.no_asc(),
    }];
    cmds.extend(addresses(&own, t));
    cmds.push(own.mtu_mss(i.mtu));
    let ns = cmds.len();
    cmds.extend(i.dns.iter().map(|a| own.name_server(*a, false)));
    // Ключ и пира старт не досылает (B13, F650): они в записи с импорта или правки.
    cmds.push(own.peer(own::peer_endpoint(key, &ndms_endpoint(ep))));
    cmds.push(own.peer(own::peer_connect(key, via)));
    cmds.push(own.up(&proof));
    let r = op.batch(&cmds, Some((cmds.len() - 1, true))).await;
    // Сервер имён, который мог встать, — в `owned` (ревью N10): снимет его «Стоп».
    let f = failed(&r);
    let mut set = t.dns_set().to_vec();
    for (n, a) in i.dns.iter().enumerate() {
        if f.as_ref().is_none_or(|f| !f.contains(&(ns + n))) && !set.contains(a) {
            set.push(*a);
        }
    }
    op.save(move |d, id| record::set_dns(d, id, set)).await?;
    r?;
    if ep.is_ipv6() {
        await_peer_address(op, &own, key, ep).await;
        wg_endpoint(op, l.kernel(), key, ep).await?;
    }
    Ok(Started::Up(Some(ep)))
}

/// Первый IPv4 и первый IPv6 записи.
fn addresses(own: &OwnedIface, t: &Tunnel) -> Vec<Value> {
    let a = &t.interface().addresses;
    let v4 = a.iter().find_map(|a| kernel::v4(a)).map(|(a, m)| own.address(a, m));
    let v6 = a.iter().find_map(|a| a.split_once('/')?.0.parse().ok()).map(|a| own.ipv6_address(a));
    v4.into_iter().chain(v6).collect()
}

/// IPv6-endpoint — в ядро по имени `nwgN` (B12): NDMS его не принимает. Звать последним: новые
/// `allow-ips`, новое значение keepalive и `connect` с другой привязкой заново пишут пиру адрес из
/// NDMS, то есть заглушку; то же значение и та же привязка — нет. Запись — до ответа на команду,
/// позже её нет: `wg set` сразу после ответа держится, 9 из 9, после смены привязки — 5 из 5 (стенд
/// KN-1810, NDMS 5.2.2).
pub(super) async fn wg_endpoint(op: &Op<'_>, k: &str, key: &str, ep: SocketAddr) -> Result<(), Reason> {
    let cmd = Cmd { program: WG, args: ["set", k, "peer", key, "endpoint", &ep.to_string()].map(str::to_owned).to_vec(), stdin: None };
    op.run(&cmd).await.map(drop).map_err(kernel::kernel)
}

/// Предел ожидания адреса пира и пауза между чтениями. На стенде адрес вставал через 0,2–0,6 с, а
/// под нагрузкой на RCI после `up` — через 2,8–3 с: с пределом 2 с `wg set` затирался, 2 из 3.
/// Пауза — не больше 20 чтений за предел: каждое стоит NDMS как весь список.
const PEER_ADDRESS_WAIT: Duration = Duration::from_secs(5);
const PEER_ADDRESS_PAUSE: Duration = Duration::from_millis(250);

/// Ждёт, пока NDMS отдаст ядру роутера адрес пира, посланный батчем: на батч он отвечает раньше,
/// ставит пиру `0.0.0.0`, а адрес пишет потом, из другого потока. До этого рукопожатие уходит в
/// никуда, следующее — через 5 с, а IPv6-адрес от `wg set` эта запись затирает. Стенд (KN-1810, NDMS
/// 5.2.2), сети и keepalive вторым запросом: с ожиданием рукопожатие за 0,2 с, 16 из 16; без него —
/// 5 с в 3–7 случаях из 12, с `wg set` и без.
/// Это ожидание ответа роутера внутри шага, с пределом, — не опрос. Не дождались — шаг идёт
/// дальше: адрес IPv4 NDMS всё равно поставит, рукопожатие лишь запоздает; затёртый IPv6 вернёт
/// страж (`v6_guard`) по хуку. Адреса нет (например, лежит WAN) — чтения идут до предела.
async fn await_peer_address(op: &Op<'_>, own: &OwnedIface, key: &str, ep: SocketAddr) {
    let want = if ep.is_ipv4() { ep.ip() } else { placeholder().ip() };
    let ready = async {
        while op.w.ndms.peer_remote(&own.iface().id, key).await? != Some(want) {
            sleep(PEER_ADDRESS_PAUSE).await;
        }
        Ok::<_, RciError>(())
    };
    match timeout(PEER_ADDRESS_WAIT, ready).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => crate::log::warn(format_args!("туннель {}: адрес пира не прочитан: {e}", op.id)),
        Err(_) => crate::log::warn(format_args!("туннель {}: NDMS не отдал ядру адрес пира за {PEER_ADDRESS_WAIT:?}", op.id)),
    }
}

async fn stop_steps(op: &mut Op<'_>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    // Записи нет — серверы имён ушли вместе с ней; набор — забыть.
    let Some(l) = tunnel(&snap, op.id)?.link() else { return drop_dns(op, None).await };
    match claim(op, l).await? {
        Some(own) => teardown(op, &own, true).await,
        // Записи нет — её серверы имён ушли вместе с ней.
        None => drop_dns(op, None).await,
    }
}

/// `down` — только у поднятой (в том числе не нами, ревью N6); отказ возвращается (F1020).
/// Серверы имён — по признаку «поставлено нами», а не по тому, слали ли `down` (ревью N10).
/// `last` — после `teardown` шаг ничего не шлёт (остановка, не снос).
async fn teardown(op: &mut Op<'_>, own: &OwnedIface, last: bool) -> Result<(), Reason> {
    if own.iface().conf == "running" {
        // `down` — последняя команда, если снимать нечего (`Sent::lost`, ревью I1).
        let last = last && tunnel(&op.w.store.get(), op.id)?.dns_set().is_empty();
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
    let Some(l) = tunnel(&snap, op.id)?.link() else { return drop_dns(op, None).await };
    // Записи нет — `no interface` не шлём: по отсутствующей он даёт E в журнале роутера.
    let Some(own) = claim(op, l).await? else {
        drop_dns(op, None).await?;
        return op.save(|d, id| record::set_link(d, id, None)).await;
    };
    // После последней проверки, способной отказать без команд (B10).
    let hold = w.ndms.saver().hold_for_removal().await;
    teardown(op, &own, false).await?;
    // Порядок B9: `ip global` (ставим при создании) — до `no interface`. Без него снос
    // поднятой давал E «L3Base: unable to find WireguardN» (стенд 21.12); снятие
    // отсутствующего тихое (стенд 5.02.C.2, задача 2).
    op.write(&own.no_ip_global(), tolerate_none).await?;
    op.mark();
    w.ndms.remove(own.id(), &hold).await?;
    drop(hold);
    op.save(|d, id| record::set_link(d, id, None)).await
}

async fn edit_steps(op: &mut Op<'_>, old: &Tunnel, known: Option<SocketAddr>) -> Result<Option<SocketAddr>, Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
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
        Some(ep) if !moved => Some(ep),
        _ => Some(route::resolve_endpoint(&*w.dns, &t.peer().endpoint).await.map_err(Reason::Dns)?),
    };
    let mut cmds = Vec::new();
    if t.name() != old.name() {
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
    if peer_changed || renewed {
        cmds.extend(peer_cmds(&own, t, old, ep));
    }
    // У лежащей записи рукопожатия не будет, ждать адреса нечего — сети сразу, тем же батчем: между
    // двумя запросами ядро может упасть.
    let p = t.peer();
    let mut nets = renewed.then(|| own.peer(own::peer_nets(&p.public_key, &allowed_ips(&p.allowed_ips), p.persistent_keepalive.as_deref())));
    if !running {
        cmds.extend(nets.take());
    }
    // Изменилось только то, что живёт от старта (DNS и WAN выключенной записи), — слать нечего.
    if cmds.is_empty() {
        return Ok(None);
    }
    let r = op.batch(&cmds, None).await;
    // И при отказе: батч мог примениться частью.
    let back = match known.filter(SocketAddr::is_ipv6) {
        Some(v6) if peer_changed && !renewed && running => wg_endpoint(op, l.kernel(), &p.public_key, v6).await,
        _ => Ok(()),
    };
    dns.save(op, t, &r).await?;
    r?;
    back?;
    if let (Some(nets), Some(ep)) = (nets, ep) {
        await_peer_address(op, &own, &p.public_key, ep).await;
        // Отказ — как отказ батча: повтор ставит пира целиком.
        op.batch(&[nets], None).await?;
        if ep.is_ipv6() {
            wg_endpoint(op, l.kernel(), &p.public_key, ep).await?;
        }
    }
    Ok(ep)
}

/// Полное применение записи (задача туннеля: правка не применилась, `stale`): все
/// настройки из хранилища, без прежней записи — NDMS мог принять батч частично. Ключи пиров
/// устройства, кроме ключа записи, снимаются: остаток неприменённой смены ключа; ключей
/// нет в дампе — `peer no` не шлётся (отсутствующий не снимаем). Endpoint и `connect` —
/// за стартом/перенацеливанием. Запись — правда: PSK в ней нет — снятие `{"no":true}`.
/// Дамп `WgRead` PSK не отдаёт, поэтому снятие шлётся и пиру без PSK; ответ NDMS на снятие
/// отсутствующего на стенде не снят (CARRY стенда) — отказ держал бы `stale`.
/// `known` — как у `apply_edit`; нужен только IPv6.
pub async fn reapply(w: &World, id: &TunnelId, known: Option<SocketAddr>) -> Report<()> {
    let mut op = Op::new(w, id);
    let r = reapply_steps(&mut op, known.filter(SocketAddr::is_ipv6)).await;
    op.report(r)
}

async fn reapply_steps(op: &mut Op<'_>, v6: Option<SocketAddr>) -> Result<(), Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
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

/// Пир целиком. Пир ставится заново — `peer no` старого в том же батче (B13) и `connect`
/// нового: у свежего пира его нет, а старт идёт только при следующем запуске.
/// Сетей и keepalive нового пира здесь нет: у поднятой записи их ставит `edit_steps`, когда адрес
/// сервера уже в ядре, — раньше рукопожатие начал бы keepalive или чужой трафик (DNS роутера).
/// `ep` — только у нового пира: без него пир прежний, и endpoint не шлётся.
fn peer_cmds(own: &OwnedIface, t: &Tunnel, old: &Tunnel, ep: Option<SocketAddr>) -> Vec<Value> {
    let (p, op) = (t.peer(), old.peer());
    let renewed = ep.is_some();
    let psk = match (&op.preshared_key, &p.preshared_key) {
        (_, Some(k)) if renewed => Psk::Set(k),
        (_, None) if renewed => Psk::Keep,
        (a, b) if a == b => Psk::Keep,
        (_, Some(k)) => Psk::Set(k),
        // Поле пира инкрементальное: без `{"no":true}` прежний PSK остался бы (стенд 5.02.C.2).
        (Some(_), None) => Psk::Remove,
        (None, None) => Psk::Keep,
    };
    if let Some(ep) = ep {
        return vec![
            own.peer(own::peer_no(&op.public_key)),
            own.peer(own::peer_new(&p.public_key, psk, Some(&ndms_endpoint(ep)))),
            own.peer(own::peer_connect(&p.public_key, via_of(t))),
        ];
    }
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

/// `connect` пира по привязке записи: `Iface` — через него, `Auto` — через любой WAN.
fn via_of(t: &Tunnel) -> Option<&str> {
    match t.wan() {
        WanRef::Iface(v) => Some(v.as_str()),
        // `Tunnel` у nativewg запись не принимает (Р26).
        WanRef::Auto | WanRef::Tunnel(_) => None,
    }
}

fn is_v6(prefix: &str) -> bool {
    prefix.split_once('/').is_some_and(|(a, _)| a.parse::<std::net::Ipv6Addr>().is_ok())
}

/// `allow-ips` NDMS: IPv4 — маска точками (стенд 5.02.C.2); IPv6 — длиной префикса, как в
/// 2.x (на стенде не снималось). Пусто — весь трафик, как `AllowedIPs` в `.conf`.
fn allowed_ips(list: &[String]) -> Vec<(String, String)> {
    if list.is_empty() {
        return vec![("0.0.0.0".into(), "0.0.0.0".into()), ("::".into(), "0".into())];
    }
    list.iter().filter_map(|a| ndms_net(a)).collect()
}

/// Префикс `адрес/длина` в форме `allow-ips` NDMS.
fn ndms_net(prefix: &str) -> Option<(String, String)> {
    match kernel::v4(prefix) {
        Some((ip, mask)) => Some((ip.to_string(), mask.to_string())),
        None => prefix.split_once('/').map(|(ip, p)| (ip.to_owned(), p.to_owned())),
    }
}

async fn retarget_steps(op: &mut Op<'_>, ep: SocketAddr, via: Option<&str>) -> Result<(), Reason> {
    let snap = op.w.store.get();
    let t = tunnel(&snap, op.id)?;
    // Записи нет — адрес возьмёт следующий старт.
    let Some(l) = t.link() else { return Ok(()) };
    let own = claim(op, l).await?.ok_or(Reason::RemovedExternally)?;
    let key = &t.peer().public_key;
    let cmds = [own.peer(own::peer_endpoint(key, &ndms_endpoint(ep))), own.peer(own::peer_connect(key, via))];
    op.batch(&cmds, None).await?;
    // Устройство `nwgN` есть только у поднятой записи (как в `apply_edit`).
    if ep.is_ipv6() && own.iface().conf == "running" {
        await_peer_address(op, &own, key, ep).await;
        wg_endpoint(op, l.kernel(), key, ep).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CoreData;
    use crate::ndms::Firmware;
    use crate::ndms::firmware::Release;
    use crate::ndms::hooks::SPOOL_FILE;
    use crate::ndms::save::{SAVE_AFTER_REMOVAL, SAVE_MAX_WAIT, SAVE_WINDOW};
    use crate::sys::exec::{Recorder, Reply as Run, WG};
    use crate::sys::wgnl::{FakeWg, PeerStat};
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::link::Link;
    use crate::tunnel::record::{self, Backend, PeerEdit, RecordError, TunnelCreate, TunnelEdit, WanRef, sample};
    use crate::tunnel::route::{FakeResolve, Resolve};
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

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");
    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const NEW_KEY: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";
    const PSK: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDA=";
    const LABEL: &str = "tun [awgm:t-aaaaaa]";
    const N: &str = "Wireguard2";
    const K: &str = "nwg2";

    struct Fx {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        rec: Arc<Recorder>,
        id: TunnelId,
    }

    async fn fx() -> Fx {
        let f = FakeNdms::start(KN1810).await;
        let d = TmpDir::new("native");
        let (mut w, rec, _dns, _wg) = test_world(&f, &d).await;
        w.release = Some(Release { fw: Firmware { major: 5, minor: 2 }, stage: 'C', build: 2, model: "KN-1810".into() });
        Fx { f, d, w, rec, id: "t-aaaaaa".parse().unwrap() }
    }

    /// Туннель без `link`.
    async fn fresh(c: TunnelCreate) -> Fx {
        let x = fx().await;
        x.f.rule("\"import\"", Reply::Imported { created: N, intersects: "" });
        x.seed(c, false).await;
        x
    }

    /// Запись `Wireguard2` в NDMS (описание, `conf`) и туннель с `link` на неё.
    async fn linked(c: TunnelCreate, desc: &str, conf: &str) -> Fx {
        let x = fx().await;
        let state = if conf == "running" { "up" } else { "down" };
        x.f.set_iface(N, json!({"description": desc, "state": state, "summary": {"layer": {"conf": conf}}}));
        x.seed(c, true).await;
        x
    }

    impl Fx {
        async fn seed(&self, c: TunnelCreate, link: bool) {
            let l = link.then(|| Link::from_system(Backend::NativeWg, N.into(), K.into()));
            self.owned(move |d, id| {
                record::create(d, id.clone(), c, None, 1)?;
                record::set_enabled(d, id, true)?;
                record::set_link(d, id, l)
            })
            .await;
        }

        async fn owned(&self, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
            let id = self.id.clone();
            self.w.store.update(move |d| f(d, &id)).await.unwrap();
        }

        fn t(&self) -> Tunnel {
            self.w.store.get().tunnels.get(&self.id).unwrap().clone()
        }

        /// POST записи — без сохранения и резолвера имён.
        fn posts(&self) -> Vec<Value> {
            self.f.posts().into_iter().filter(keep).collect()
        }

        fn dns(&mut self, answers: &[(&str, Result<Vec<IpAddr>, String>)]) {
            let answers = answers.iter().map(|(h, r)| ((*h).to_owned(), r.clone())).collect();
            self.w.dns = Arc::new(FakeResolve { answers, calls: AtomicUsize::new(0) });
        }

        async fn start(&self, via: Option<&str>) -> Report<Started> {
            self.with_hook(super::start(&self.w, &self.id, via)).await
        }

        async fn ensure(&self) -> Report<()> {
            self.with_hook(super::ensure_record(&self.w, &self.id)).await
        }

        /// Создание записи из старта (`resume`, Р22) — без самого старта.
        async fn ensure_resume(&self) -> Report<()> {
            self.with_hook(async {
                let mut op = Op::new(&self.w, &self.id);
                let r = super::ensure_steps(&mut op, None, true).await;
                op.report(r)
            })
            .await
        }

        /// Шаг рядом с «NDMS»: на POST импорта — хук `ifcreated`; шаг кончился без
        /// импорта — ждать нечего.
        async fn with_hook<T>(&self, step: impl Future<Output = T>) -> T {
            let done = AtomicBool::new(false);
            let (r, ()) = tokio::join!(
                async {
                    let r = step.await;
                    done.store(true, Ordering::SeqCst);
                    r
                },
                async {
                    while !done.load(Ordering::SeqCst) {
                        if self.f.posts().iter().any(is_import) {
                            self.hook();
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            );
            r
        }

        fn hook(&self) {
            let line = format!("type=ifcreated&id={N}&system_name={K}&layer=&level=&address=&t=0.00\n");
            let spool = self.d.join("spool").join(SPOOL_FILE);
            std::fs::OpenOptions::new().append(true).open(spool).unwrap().write_all(line.as_bytes()).unwrap();
        }

        /// Правка пира записи; возвращает прежнюю запись.
        async fn edit(&self, f: impl FnOnce(&mut PeerEdit) + Send + 'static) -> Tunnel {
            self.edit_with(|_, p| f(p)).await
        }

        async fn edit_with(&self, f: impl FnOnce(&mut TunnelEdit, &mut PeerEdit)) -> Tunnel {
            let old = self.t();
            let p = old.peer();
            let mut pe = PeerEdit {
                public_key: p.public_key.clone(),
                preshared_key: None,
                endpoint: p.endpoint.clone(),
                allowed_ips: p.allowed_ips.clone(),
                persistent_keepalive: p.persistent_keepalive.clone(),
            };
            let mut e = TunnelEdit::default();
            f(&mut e, &mut pe);
            e.peer = Some(pe);
            self.owned(move |d, id| record::edit(d, id, e, None)).await;
            old
        }
    }

    /// Правка без известного IPv6-адреса пира.
    async fn apply_edit(w: &World, id: &TunnelId, old: &Tunnel) -> Report<Option<SocketAddr>> {
        super::apply_edit(w, id, old, None).await
    }

    fn keep(v: &Value) -> bool {
        *v != json!({"system":{"configuration":{"save":{}}}}) && !v.to_string().contains("system-name")
    }

    fn is_import(v: &Value) -> bool {
        v["interface"]["wireguard"]["import"].is_string()
    }

    /// base64 → текст (тест читает импортированный `.conf`).
    fn unbase64(s: &str) -> String {
        const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        for c in s.as_bytes().chunks(4) {
            let mut n = 0u32;
            let mut pad = 0;
            for &b in c {
                n <<= 6;
                match ABC.iter().position(|&a| a == b) {
                    Some(i) => n |= i as u32,
                    None => pad += 1,
                }
            }
            let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
            out.extend_from_slice(&bytes[..3 - pad]);
        }
        String::from_utf8(out).unwrap()
    }

    fn imported_conf(x: &Fx) -> String {
        let p = x.f.posts().into_iter().find(is_import).expect("импорта нет");
        unbase64(p["interface"]["wireguard"]["import"].as_str().unwrap())
    }

    fn s(v: Value) -> String {
        v.to_string()
    }

    fn iface_b(v: Value) -> Value {
        json!({"interface": {N: v}})
    }
    fn up_b(on: bool) -> Value {
        iface_b(json!({"up": on}))
    }
    fn peer_b(p: Value) -> Value {
        iface_b(json!({"wireguard": {"peer": [p]}}))
    }
    fn ns_b(a: &str, no: bool) -> Value {
        let mut v = json!({"address": a, "interface": N});
        if no {
            v["no"] = json!(true);
        }
        json!({"ip": {"name-server": v}})
    }
    fn no_global_b() -> Value {
        json!({"parse": format!("interface {N} no ip global")})
    }

    fn remove_b() -> Value {
        iface_b(json!({"no": true}))
    }
    fn settings_b() -> Value {
        json!([
            iface_b(json!({"description": LABEL, "security-level": {"public": true}})),
            iface_b(json!({"ip": {"global": {"auto": true}}})),
            iface_b(json!({"ip": {"mtu": 1420, "tcp": {"adjust-mss": {"pmtu": true}}}})),
            peer_b(json!({"key": KEY, "keepalive-interval": {"no": true}})),
            up_b(false),
        ])
    }

    fn tun_with(f: impl FnOnce(&mut TunnelCreate)) -> TunnelCreate {
        let mut c = sample("tun");
        c.backend = Backend::NativeWg;
        c.interface.private_key = PRIV.into();
        f(&mut c);
        c
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// Батч старта — последний POST-массив.
    fn start_batch(x: &Fx) -> Vec<Value> {
        x.posts().into_iter().rev().find_map(|p| p.as_array().cloned()).expect("батча нет")
    }

    // Мутация: настройки по имени не из ответа / без `down` в батче → красный.
    #[tokio::test]
    async fn tunnels_b11_create_by_import_then_settings_by_confirmed_name() {
        let x = fresh(tun_with(|_| {})).await;
        let r = x.ensure().await;
        assert_eq!(r.result, Ok(()));
        let posts = x.posts();
        assert_eq!(posts.len(), 2, "{posts:?}");
        assert!(is_import(&posts[0]));
        assert_eq!(posts[0]["interface"]["wireguard"]["filename"], "t-aaaaaa.conf");
        assert_eq!(posts[1], settings_b());
        let l = x.t().link().cloned().unwrap();
        assert_eq!((l.backend(), l.ndms(), l.kernel()), (Backend::NativeWg, N, K));
    }

    // Приёмка задачи 17: импорт ставит keepalive 15 (стенд 5.02.C.2), запись — свой;
    // старт keepalive не шлёт. Мутация: без keepalive в батче настроек → красный.
    #[tokio::test]
    async fn tunnels_import_settings_set_keepalive_from_record() {
        let x = fresh(tun_with(|c| c.peer.persistent_keepalive = Some("25".into()))).await;
        assert_eq!(x.ensure().await.result, Ok(()));
        let batch = x.posts()[1].clone();
        assert!(batch.as_array().unwrap().contains(&peer_b(json!({"key": KEY, "keepalive-interval": {"interval": 25}}))), "{batch}");
    }

    #[tokio::test]
    async fn tunnels_b11_settings_failure_removes_imported() {
        let x = fresh(tun_with(|_| {})).await;
        x.f.rule("security-level", Reply::Status("boom"));
        let r = x.ensure().await;
        assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
        assert_eq!(x.posts().last(), Some(&remove_b()), "{:?}", x.posts());
        assert!(x.t().link().is_none());
    }

    // Мутация: имя хоста в пира батча старта → красный.
    #[tokio::test]
    async fn tunnels_b12_hostname_never_sent() {
        let mut x = fresh(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into())).await;
        x.dns(&[("vpn.example.com", Ok(vec![ip("192.0.2.7")]))]);
        let r = x.start(None).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        for p in x.f.posts() {
            assert!(!p.to_string().contains("example.com"), "{p}");
        }
        let conf = imported_conf(&x);
        assert!(conf.contains("Endpoint = 192.0.2.7:51820") && !conf.contains("example.com"), "{conf}");
        assert!(start_batch(&x).contains(&peer_b(json!({"key": KEY, "endpoint": {"address": "192.0.2.7:51820"}}))));
    }

    // Мутация: резолв после импорта / после батча → POST есть, красный.
    #[tokio::test]
    async fn tunnels_b12_dns_failure_sends_no_start_batch() {
        let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, "disabled").await;
        let r = x.start(None).await;
        assert!(matches!(r.result, Err(Reason::Dns(_))), "{:?}", r.result);
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        // Без записи — и импорта нет.
        let x = fresh(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into())).await;
        let r = x.start(None).await;
        assert!(matches!(r.result, Err(Reason::Dns(_))), "{:?}", r.result);
        assert!(x.posts().is_empty(), "{:?}", x.posts());
    }

    #[tokio::test]
    async fn tunnels_b12_v6_endpoint_placeholder_then_wg_set() {
        let x = linked(tun_with(|c| c.peer.endpoint = "[2001:db8::1]:51820".into()), LABEL, "disabled").await;
        let r = x.start(None).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        assert!(start_batch(&x).contains(&peer_b(json!({"key": KEY, "endpoint": {"address": "127.0.0.1:1"}}))));
        assert_eq!(x.rec.lines(), vec![format!("{WG} set {K} peer {KEY} endpoint [2001:db8::1]:51820")]);
        // Отказ `wg set` — `Kernel`.
        let x = linked(tun_with(|c| c.peer.endpoint = "[2001:db8::1]:51820".into()), LABEL, "disabled").await;
        x.rec.rule("endpoint", Run::Fail);
        assert!(matches!(x.start(None).await.result, Err(Reason::Kernel(_))));
        // Импорт v6 — заглушка в `.conf`.
        let x = fresh(tun_with(|c| c.peer.endpoint = "[2001:db8::1]:51820".into())).await;
        assert_eq!(x.ensure().await.result, Ok(()));
        assert!(imported_conf(&x).contains("Endpoint = 127.0.0.1:1"), "{}", imported_conf(&x));
    }

    // Мутация: ключ или полный пир в батче старта → красный.
    #[tokio::test]
    async fn tunnels_b13_start_sends_no_key_and_no_peer_create() {
        let x = linked(tun_with(|c| c.peer.preshared_key = Some(PSK.into())), LABEL, "disabled").await;
        assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
        let b = Value::Array(start_batch(&x)).to_string();
        for bad in ["private-key", "allow-ips", "preshared-key"] {
            assert!(!b.contains(bad), "{bad}: {b}");
        }
    }

    // Мутация: `peer no` отдельным POST / после нового пира → красный.
    #[tokio::test]
    async fn tunnels_b13_peer_key_change_removes_old_in_same_batch() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        let old = x.edit(|p| p.public_key = NEW_KEY.into()).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        let posts = x.posts();
        let b = posts[0].as_array().unwrap();
        let no = b.iter().position(|c| *c == peer_b(json!({"key": KEY, "no": true}))).expect("peer no");
        let full = peer_b(json!({"key": NEW_KEY, "endpoint": {"address": "192.0.2.1:51820"}}));
        let new = b.iter().position(|c| *c == full).unwrap_or_else(|| panic!("новый пир: {b:?}"));
        assert!(no < new, "{b:?}");
    }

    fn allow_no_b(a: &str, m: &str) -> Value {
        peer_b(json!({"key": KEY, "allow-ips": [{"address": a, "mask": m, "no": true}]}))
    }

    fn is_allow_no(c: &Value) -> bool {
        c["interface"][N]["wireguard"]["peer"][0]["allow-ips"].as_array().is_some_and(|a| a.iter().any(|e| e["no"] == true))
    }

    /// Снятия `allow-ips` в батче правки и что они — после полного пира.
    fn allow_removals(x: &Fx) -> Vec<Value> {
        let posts = x.posts();
        let b = posts.last().and_then(Value::as_array).cloned().unwrap_or_else(|| panic!("{posts:?}"));
        let full = b.iter().position(|c| c.to_string().contains("keepalive-interval")).expect("полного пира нет");
        let gone: Vec<(usize, Value)> =
            b.iter().cloned().enumerate().filter(|(_, c)| is_allow_no(c)).collect();
        assert!(gone.iter().all(|(i, _)| *i > full), "{b:?}");
        gone.into_iter().map(|(_, c)| c).collect()
    }

    // Приёмка задачи 17 (стенд: правки /24 → /25 → [/24, v6] → /24 оставили в NDMS все
    // три): поле `allow-ips` инкрементальное — снятое правкой уходит своей командой.
    // Мутация: без снятий → красный.
    #[tokio::test]
    async fn tunnels_edit_removes_allow_ips_not_in_new_set() {
        let x = linked(tun_with(|c| c.peer.allowed_ips = vec!["10.250.250.0/24".into()]), LABEL, "running").await;
        let steps: [(&[&str], Vec<Value>); 3] = [
            (&["10.250.250.0/25"], vec![allow_no_b("10.250.250.0", "255.255.255.0")]),
            (&["10.250.250.0/24", "fd00:250::/64"], vec![allow_no_b("10.250.250.0", "255.255.255.128")]),
            (&["10.250.250.0/24"], vec![allow_no_b("fd00:250::", "64")]),
        ];
        for (set, want) in steps {
            let set: Vec<String> = set.iter().map(|s| (*s).to_owned()).collect();
            let old = x.edit(move |p| p.allowed_ips = set).await;
            assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
            assert_eq!(allow_removals(&x), want);
        }
        // Смена ключа: старый пир снимается целиком — снимать его сети нечего.
        let old = x.edit(|p| {
            p.public_key = NEW_KEY.into();
            p.allowed_ips = vec!["10.1.0.0/16".into()];
        })
        .await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        let b = x.posts().last().and_then(Value::as_array).cloned().unwrap();
        assert!(!b.iter().any(is_allow_no), "{b:?}");
    }

    // Ревью приёмки: полный пир отвергнут — сети пира не сняты (работающий пир не теряет
    // прежние). Фейк отвечает на батч поэлементно: снятие после отказа не применяется.
    // Мутация: снятия до полного пира → красный.
    #[tokio::test]
    async fn tunnels_edit_full_peer_rejected_keeps_old_allow_ips() {
        let x = linked(tun_with(|c| c.peer.allowed_ips = vec!["10.250.250.0/24".into()]), LABEL, "running").await;
        x.f.rule("keepalive-interval", Reply::Status("bad allow-ips"));
        let old = x.edit(|p| p.allowed_ips = vec!["10.250.250.0/25".into()]).await;
        assert!(apply_edit(&x.w, &x.id, &old).await.result.is_err());
        let posts = x.posts();
        let b = posts.last().and_then(Value::as_array).cloned().unwrap();
        let full = b.iter().position(|c| c.to_string().contains("keepalive-interval")).unwrap();
        assert!(b[..full].iter().all(|c| !is_allow_no(c)), "{b:?}");
    }

    #[tokio::test]
    async fn tunnels_b13_key_change_with_dns_failure_refused() {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        let old = x
            .edit(|p| {
                p.public_key = NEW_KEY.into();
                p.endpoint = "vpn.example.com:51820".into();
            })
            .await;
        let r = apply_edit(&x.w, &x.id, &old).await;
        assert!(matches!(r.result, Err(Reason::Dns(_))), "{:?}", r.result);
        assert!(x.posts().is_empty(), "{:?}", x.posts());
    }

    #[tokio::test]
    async fn tunnels_b27_start_connect_via_bound_wan_or_true() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        assert!(matches!(x.start(Some("PPPoE0")).await.result, Ok(Started::Up(Some(_)))));
        assert!(start_batch(&x).contains(&peer_b(json!({"key": KEY, "connect": {"via": "PPPoE0"}}))));
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
        assert!(start_batch(&x).contains(&peer_b(json!({"key": KEY, "connect": true}))));
    }

    #[tokio::test]
    async fn tunnels_native_start_order_asc_first_up_last() {
        let c = tun_with(|c| {
            c.interface.awg.jc = 4;
            c.interface.awg.jmin = 40;
            c.interface.awg.jmax = 70;
            c.interface.dns = vec![ip("1.1.1.1")];
        });
        let x = linked(c, LABEL, "disabled").await;
        let r = x.start(None).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        let asc = json!({"jc":4,"jmin":40,"jmax":70,"s1":0,"s2":0,"h1":"1","h2":"2","h3":"3","h4":"4"});
        let want = vec![
            iface_b(json!({"wireguard": {"asc": asc}})),
            iface_b(json!({"ip": {"address": {"address": "10.0.0.2", "mask": "255.255.255.255"}}})),
            iface_b(json!({"ip": {"mtu": 1420, "tcp": {"adjust-mss": {"pmtu": true}}}})),
            ns_b("1.1.1.1", false),
            peer_b(json!({"key": KEY, "endpoint": {"address": "192.0.2.1:51820"}})),
            peer_b(json!({"key": KEY, "connect": true})),
            up_b(true),
        ];
        assert_eq!(x.posts(), vec![Value::Array(want)]);
        assert_eq!(x.t().dns_set(), [ip("1.1.1.1")]);
        // Без обфускации — `no asc` первым (снятие отсутствующего тихо, стенд 5.02.C.2).
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
        let b = start_batch(&x);
        assert_eq!(b[0], json!({"parse": format!("interface {N} no wireguard asc")}));
        assert_eq!(b.last(), Some(&up_b(true)));
    }

    /// Резолвер, который в момент запроса снимает `enabled` (пользователь нажал «Стоп»).
    struct Withdraw {
        w: World,
        id: TunnelId,
    }

    impl Resolve for Withdraw {
        fn resolve<'a>(&'a self, _host: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
            Box::pin(async move {
                let id = self.id.clone();
                self.w.store.update(move |d| record::set_enabled(d, &id, false)).await.unwrap();
                Ok(vec![ip("192.0.2.7")])
            })
        }
    }

    // Мутация: `enabled_proof` до резолва → `up:true` уходит, красный.
    #[tokio::test]
    async fn tunnels_c2_native_intent_withdrawn_before_batch() {
        let mut x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, "disabled").await;
        x.w.dns = Arc::new(Withdraw { w: x.w.clone(), id: x.id.clone() });
        let r = x.start(None).await;
        assert_eq!(r.result, Ok(Started::Withdrawn));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert_eq!(r.sent, Sent::default());
    }

    #[tokio::test]
    async fn tunnels_i11_start_without_link_recreates_by_import() {
        let x = fresh(tun_with(|_| {})).await;
        let r = x.start(None).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
        let posts = x.posts();
        assert_eq!(posts.len(), 3, "{posts:?}");
        assert!(is_import(&posts[0]));
        assert_eq!(posts[1], settings_b());
        assert_eq!(posts[2].as_array().unwrap().last(), Some(&up_b(true)));
        assert_eq!(r.sent.updown, Some(true));
    }

    // Мутация: отказ `down` проглочен → `Ok`, красный.
    #[tokio::test]
    async fn tunnels_native_stop_failure_is_reported() {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        x.f.rule(&s(up_b(false)), Reply::Status("refused"));
        assert!(matches!(stop(&x.w, &x.id).await.result, Err(Reason::Rejected(_))));
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        x.f.rule(&s(up_b(false)), Reply::Transport);
        assert!(matches!(stop(&x.w, &x.id).await.result, Err(Reason::Ndms(_))));
    }

    #[tokio::test]
    async fn tunnels_i6_native_stop_of_stopped_sends_nothing() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        let r = stop(&x.w, &x.id).await;
        assert_eq!(r.result, Ok(()));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert_eq!(r.sent, Sent::default());
    }

    // Мутация: DNS снимается только после своего `down` → красный.
    #[tokio::test]
    async fn tunnels_n10_native_stop_after_external_down_removes_dns() {
        let x = linked(tun_with(|c| c.interface.dns = vec![ip("1.1.1.1")]), LABEL, "disabled").await;
        x.owned(|d, id| record::set_dns(d, id, vec![ip("1.1.1.1")])).await;
        assert_eq!(stop(&x.w, &x.id).await.result, Ok(()));
        assert_eq!(x.posts(), vec![ns_b("1.1.1.1", true)]);
        assert!(x.t().dns_set().is_empty());
    }

    // Мутация: `updown` и при отказе / без признака батча → красный.
    #[tokio::test]
    async fn tunnels_n2_native_report_updown() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        assert_eq!(x.start(None).await.sent, Sent { any: true, updown: Some(true), lost: false });
        let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, "disabled").await;
        assert_eq!(x.start(None).await.sent, Sent::default());
        // `up:true` отклонён в батче — прежнее значение.
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        x.f.rule(&s(up_b(true)), Reply::Status("refused"));
        let r = x.start(None).await;
        assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
        assert_eq!(r.sent.updown, None);
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        x.f.rule(&s(up_b(false)), Reply::Transport);
        let r = stop(&x.w, &x.id).await;
        assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
        assert_eq!(r.sent.updown, Some(false));
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        x.f.rule(&s(up_b(false)), Reply::Status("refused"));
        let r = stop(&x.w, &x.id).await;
        assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
        assert_eq!(r.sent.updown, None);
        let x = fresh(tun_with(|_| {})).await;
        assert_eq!(x.ensure().await.sent, Sent { any: true, updown: Some(false), lost: false });
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        x.f.rule(&s(remove_b()), Reply::Transport);
        let r = remove(&x.w, &x.id).await;
        assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
        assert_eq!(r.sent, Sent { any: true, updown: Some(false), lost: false });
    }

    #[tokio::test]
    async fn tunnels_i6_native_remove_stopped_no_name_server() {
        let x = linked(tun_with(|c| c.interface.dns = vec![ip("1.1.1.1")]), LABEL, "disabled").await;
        assert_eq!(remove(&x.w, &x.id).await.result, Ok(()));
        assert_eq!(x.posts(), vec![no_global_b(), remove_b()]);
        assert!(x.rec.lines().is_empty());
    }

    fn saves(x: &Fx) -> Vec<Instant> {
        x.f.requests().into_iter().filter(|r| r.body == json!({"system":{"configuration":{"save":{}}}})).map(|r| r.at).collect()
    }

    // Мутация: удержание после шагов `stop` / без удержания → сохранение во время сноса, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_native_remove_under_hold_and_clears_link() {
        let x = linked(tun_with(|c| c.interface.dns = vec![ip("1.1.1.1")]), LABEL, "running").await;
        x.owned(|d, id| record::set_dns(d, id, vec![ip("1.1.1.1")])).await;
        let delay = SAVE_MAX_WAIT + Duration::from_secs(5);
        x.f.rule(&s(remove_b()), Reply::Delay(delay, Box::new(Reply::Ok)));
        // Шаги `stop` длиннее окна сохранения: заказ от `up:false` созрел бы посреди них.
        let slow = SAVE_WINDOW + Duration::from_secs(1);
        x.f.rule(&s(ns_b("1.1.1.1", true)), Reply::Delay(slow, Box::new(Reply::Ok)));
        assert_eq!(remove(&x.w, &x.id).await.result, Ok(()));
        // Порядок B9 (стенд 21.12): `down` → `no ip global` → `no interface`. Мутация: без
        // `no ip global` / после `no interface` → красный.
        assert_eq!(x.posts(), vec![up_b(false), ns_b("1.1.1.1", true), no_global_b(), remove_b()]);
        assert!(x.t().link().is_none() && x.t().dns_set().is_empty());
        let sent = x.f.requests().into_iter().find(|r| r.body == remove_b()).unwrap().at;
        tokio::time::sleep(Duration::from_secs(60)).await;
        let s = saves(&x);
        assert!(!s.is_empty());
        assert!(s.iter().all(|at| *at >= sent + delay + SAVE_AFTER_REMOVAL), "{s:?} {sent:?}");
    }

    // Мутация: `no interface` по отсутствующей → E в журнале роутера, красный.
    #[tokio::test]
    async fn tunnels_native_remove_absent_record_only_clears_link() {
        let x = fx().await;
        x.seed(tun_with(|_| {}), true).await;
        x.owned(|d, id| record::set_dns(d, id, vec![ip("1.1.1.1")])).await;
        assert_eq!(remove(&x.w, &x.id).await.result, Ok(()));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert!(x.t().link().is_none() && x.t().dns_set().is_empty());
    }

    // Мутация: без `prove` → команды в чужую запись, красный.
    #[tokio::test]
    async fn tunnels_b1_native_foreign_record_gets_no_command() {
        for desc in ["Home VPN", "tun [awgm:t-bbbbbb]"] {
            let x = linked(tun_with(|_| {}), desc, "running").await;
            let foreign = Err(Reason::Foreign(N.into()));
            assert_eq!(x.start(None).await.result.map(drop), foreign.clone());
            assert_eq!(stop(&x.w, &x.id).await.result, foreign);
            assert_eq!(remove(&x.w, &x.id).await.result, foreign);
            let old = x.edit(|p| p.public_key = NEW_KEY.into()).await;
            assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), foreign);
            let ep: SocketAddr = "192.0.2.9:51820".parse().unwrap();
            assert_eq!(retarget(&x.w, &x.id, ep, None).await.result, foreign);
            assert!(x.posts().is_empty() && x.rec.lines().is_empty(), "{:?} {:?}", x.posts(), x.rec.lines());
            assert!(x.t().link().is_some());
        }
    }

    // Мутация: правка без `confirm` → POST создал бы запись (rci B8), красный.
    #[tokio::test]
    async fn tunnels_i4_edit_of_absent_record_sends_nothing() {
        let x = fx().await;
        x.seed(tun_with(|_| {}), true).await;
        let old = x.edit(|p| p.public_key = NEW_KEY.into()).await;
        let r = apply_edit(&x.w, &x.id, &old).await;
        assert_eq!(r.result, Err(Reason::RemovedExternally));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        // Старт — запись пропала: `link` снят.
        let r = x.start(None).await;
        assert_eq!(r.result, Err(Reason::RemovedExternally));
        assert!(x.posts().is_empty() && x.t().link().is_none());
    }

    #[tokio::test]
    async fn tunnels_native_edit_without_diff_sends_nothing() {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        let old = x.edit(|_| {}).await;
        let r = apply_edit(&x.w, &x.id, &old).await;
        assert_eq!(r.result.map(drop), Ok(()));
        assert_eq!(r.sent, Sent::default());
        assert!(x.f.requests().is_empty(), "{:?}", x.f.requests());
        // DNS выключенной записи встанет стартом — пустого батча нет.
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        let old = x.t();
        let e = TunnelEdit {
            interface: Some(record::InterfaceEdit {
                private_key: None,
                addresses: old.interface().addresses.clone(),
                mtu: 1420,
                dns: vec![ip("9.9.9.9")],
                awg: Default::default(),
            }),
            ..TunnelEdit::default()
        };
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
    }

    #[tokio::test]
    async fn tunnels_native_edit_keepalive_off_uses_no_form() {
        let x = linked(tun_with(|c| c.peer.persistent_keepalive = Some("20-30".into())), LABEL, "disabled").await;
        // Диапазон → нижняя граница (паритет 2.x).
        let old0 = x.edit(|p| p.persistent_keepalive = Some("25-30".into())).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old0).await.result.map(drop), Ok(()));
        let p = &x.posts()[0];
        assert!(p.to_string().contains(r#""keepalive-interval":{"interval":25}"#), "{p}");
        x.f.clear();
        let old1 = x.edit(|p| p.persistent_keepalive = None).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old1).await.result.map(drop), Ok(()));
        let p = &x.posts()[0];
        assert!(p.to_string().contains(r#""keepalive-interval":{"no":true}"#), "{p}");
    }

    #[tokio::test]
    async fn tunnels_native_edit_psk_remove_and_dns_diff() {
        let c = tun_with(|c| {
            c.peer.preshared_key = Some(PSK.into());
            c.interface.dns = vec![ip("1.1.1.1"), ip("8.8.8.8")];
        });
        let x = linked(c, LABEL, "running").await;
        x.owned(|d, id| record::set_dns(d, id, vec![ip("1.1.1.1"), ip("8.8.8.8")])).await;
        let old = x.t();
        let e = TunnelEdit {
            interface: Some(record::InterfaceEdit {
                private_key: None,
                addresses: old.interface().addresses.clone(),
                mtu: 1420,
                dns: vec![ip("8.8.8.8"), ip("9.9.9.9")],
                awg: Default::default(),
            }),
            ..TunnelEdit::default()
        };
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        let old2 = x.edit(|p| p.preshared_key = Some(String::new())).await;
        assert!(old2.peer().preshared_key.is_some());
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        let b = x.posts()[0].as_array().unwrap().clone();
        assert!(b.contains(&ns_b("1.1.1.1", true)) && b.contains(&ns_b("9.9.9.9", false)), "{b:?}");
        assert!(!b.contains(&ns_b("8.8.8.8", false)), "{b:?}");
        let p = Value::Array(b).to_string();
        assert!(p.contains(r#""preshared-key":{"no":true}"#), "{p}");
        assert_eq!(x.t().dns_set(), [ip("8.8.8.8"), ip("9.9.9.9")]);
    }

    #[tokio::test]
    async fn tunnels_native_retarget_sets_endpoint_and_connect() {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        let ep: SocketAddr = "192.0.2.9:51820".parse().unwrap();
        assert_eq!(retarget(&x.w, &x.id, ep, Some("PPPoE0")).await.result, Ok(()));
        let want = json!([
            peer_b(json!({"key": KEY, "endpoint": {"address": "192.0.2.9:51820"}})),
            peer_b(json!({"key": KEY, "connect": {"via": "PPPoE0"}})),
        ]);
        assert_eq!(x.posts(), vec![want]);
        assert!(x.rec.lines().is_empty());
        let ep: SocketAddr = "[2001:db8::9]:51820".parse().unwrap();
        assert_eq!(retarget(&x.w, &x.id, ep, None).await.result, Ok(()));
        assert_eq!(x.rec.lines(), vec![format!("{WG} set {K} peer {KEY} endpoint [2001:db8::9]:51820")]);
    }

    #[tokio::test]
    async fn tunnels_q6_ensure_record_refused_without_release() {
        let mut x = fresh(tun_with(|_| {})).await;
        x.w.release = Some(Release { fw: Firmware { major: 5, minor: 2 }, stage: 'A', build: 10, model: "KN-1810".into() });
        let r = super::ensure_record(&x.w, &x.id).await;
        assert!(matches!(r.result, Err(Reason::Unsupported(_))), "{:?}", r.result);
        assert!(x.posts().is_empty());
        x.w.release = None;
        let r = super::ensure_record(&x.w, &x.id).await;
        assert!(matches!(r.result, Err(Reason::Unsupported(_))), "{:?}", r.result);
        assert_eq!(r.sent, Sent::default());
        // Запись уже есть — проверки прошивки нет.
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        assert_eq!(super::ensure_record(&x.w, &x.id).await.result, Ok(()));
    }

    fn edit_iface(old: &Tunnel, f: impl FnOnce(&mut record::InterfaceEdit)) -> TunnelEdit {
        let i = old.interface();
        let mut e = record::InterfaceEdit {
            private_key: None,
            addresses: i.addresses.clone(),
            mtu: i.mtu,
            dns: i.dns.clone(),
            awg: i.awg.clone(),
        };
        f(&mut e);
        TunnelEdit { interface: Some(e), ..TunnelEdit::default() }
    }

    // Мутация: без поиска своей метки в списке → импорт второй записи, красный. Поиск —
    // только у старта: при создании туннеля списка нет (П3).
    #[tokio::test]
    async fn tunnels_r22_native_labelled_leftover_adopted_without_import() {
        let x = fresh(tun_with(|_| {})).await;
        x.f.set_iface("Wireguard5", json!({"description": LABEL}));
        x.f.rule("\"name\":\"Wireguard5\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg5"}}}"#));
        std::fs::create_dir_all(x.w.sysfs.join("nwg5")).unwrap();
        let r = x.ensure_resume().await;
        assert_eq!(r.result, Ok(()));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert_eq!(x.t().link().map(|l| (l.ndms(), l.kernel())), Some(("Wireguard5", "nwg5")));
        // Чужая метка — не своя: импорт.
        let x = fresh(tun_with(|_| {})).await;
        x.f.set_iface("Wireguard5", json!({"description": "tun [awgm:t-bbbbbb]"}));
        assert_eq!(x.ensure_resume().await.result, Ok(()));
        assert!(x.posts().iter().any(is_import));
        assert_eq!(x.t().link().map(|l| l.ndms().to_owned()), Some(N.into()));
    }

    // Мутация: резолв и endpoint при прежнем ключе → `Dns`, красный.
    #[tokio::test]
    async fn tunnels_r2_native_edit_same_key_no_endpoint_no_dns() {
        let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, "running").await;
        let old = x.edit(|p| p.allowed_ips = vec!["10.0.0.0/8".into()]).await;
        let r = apply_edit(&x.w, &x.id, &old).await;
        assert_eq!(r.result.map(drop), Ok(()));
        let b = x.posts()[0].clone();
        let want = peer_b(json!({"key": KEY, "allow-ips": [{"address": "10.0.0.0", "mask": "255.0.0.0"}], "keepalive-interval": {"no": true}}));
        assert_eq!(b, json!([want, allow_no_b("0.0.0.0", "0.0.0.0")]));
    }

    // Мутация: без `clear_ipv6` при снятии последнего IPv6 → красный.
    #[tokio::test]
    async fn tunnels_r5_native_edit_removing_ipv6_clears_it() {
        let x = linked(tun_with(|c| c.interface.addresses = vec!["10.0.0.2/32".into(), "fd00::2/128".into()]), LABEL, "running").await;
        let old = x.t();
        let e = edit_iface(&old, |e| e.addresses = vec!["10.0.0.2/32".into()]);
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        let b = x.posts()[0].as_array().unwrap().clone();
        assert!(b.contains(&iface_b(json!({"ipv6": {"address": [{"no": true}]}}))), "{b:?}");
        // IPv6 остался (сменился) — замена, без отдельного снятия.
        let x = linked(tun_with(|c| c.interface.addresses = vec!["10.0.0.2/32".into(), "fd00::2/128".into()]), LABEL, "running").await;
        let old = x.t();
        let e = edit_iface(&old, |e| e.addresses = vec!["10.0.0.2/32".into(), "fd00::3/128".into()]);
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        let b = x.posts()[0].as_array().unwrap().clone();
        assert!(!b.contains(&iface_b(json!({"ipv6": {"address": [{"no": true}]}}))), "{b:?}");
    }

    // Мутация: без проверки намерения до импорта → POST импорта, красный.
    #[tokio::test]
    async fn tunnels_m2_native_withdrawn_before_import() {
        let x = fresh(tun_with(|_| {})).await;
        x.owned(|d, id| record::set_enabled(d, id, false)).await;
        let r = x.start(None).await;
        assert_eq!(r.result, Ok(Started::Withdrawn));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert!(x.t().link().is_none());
    }

    // Мутация: `wg set` и у выключенной → красный.
    #[tokio::test]
    async fn tunnels_m3_native_retarget_v6_wg_set_only_when_running() {
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        let ep: SocketAddr = "[2001:db8::9]:51820".parse().unwrap();
        assert_eq!(retarget(&x.w, &x.id, ep, None).await.result, Ok(()));
        assert!(x.rec.lines().is_empty(), "{:?}", x.rec.lines());
        assert_eq!(x.posts().len(), 1);
    }

    // Приёмка (стенд KN-1810): прежний сеанс после смены WAN молчал 16 с — пир ставится заново, как при
    // смене сервера, на прежний адрес: имя не разрешается, а правка проходит. Выключенную запись
    // привяжет старт. Мутация: только `connect` / резолв вместо известного адреса / пир и у выключенной
    // → красный.
    #[tokio::test]
    async fn tunnels_m4_native_wan_change_updates_connect() {
        let ep: SocketAddr = "192.0.2.9:51820".parse().unwrap();
        for conf in ["running", "disabled"] {
            let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, conf).await;
            // И обратно на «любой WAN».
            for (wan, connect) in [(WanRef::Iface("PPPoE0".into()), json!({"via": "PPPoE0"})), (WanRef::Auto, json!(true))] {
                x.f.clear();
                let old = x.edit_with(move |e, _| e.wan = Some(wan)).await;
                let r = super::apply_edit(&x.w, &x.id, &old, Some(ep)).await.result;
                if conf == "disabled" {
                    assert_eq!((r, x.posts()), (Ok(None), vec![]));
                    continue;
                }
                assert_eq!(r, Ok(Some(ep)));
                let new = json!({"key": KEY, "endpoint": {"address": "192.0.2.9:51820"}});
                let batch = [json!({"key": KEY, "no": true}), new, json!({"key": KEY, "connect": connect})].map(peer_b);
                let nets = json!({"key": KEY, "allow-ips": [{"address": "0.0.0.0", "mask": "0.0.0.0"}]});
                assert_eq!(x.posts(), [json!(batch), json!([peer_b(nets)])]);
            }
            assert!(x.rec.lines().is_empty(), "{:?}", x.rec.lines());
        }
    }

    // Мутация: адрес прежнего сервера вместо нового при смене и сервера, и WAN → красный.
    #[tokio::test]
    async fn tunnels_edit_endpoint_and_wan_resolves_new_server() {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        let old = x
            .edit_with(|e, p| {
                e.wan = Some(WanRef::Iface("PPPoE0".into()));
                p.endpoint = "192.0.2.7:2408".into();
            })
            .await;
        let r = super::apply_edit(&x.w, &x.id, &old, Some("192.0.2.9:51820".parse().unwrap())).await.result;
        assert_eq!(r, Ok(Some("192.0.2.7:2408".parse().unwrap())));
        assert!(x.posts()[0].to_string().contains("192.0.2.7:2408"), "{:?}", x.posts());
    }

    // Смена сервера у прежнего ключа: пир снят и поставлен заново — сеанс с прежним сервером не
    // переживает правку. PSK — из записи: он ушёл вместе с пиром. Сети и keepalive — вторым запросом,
    // он уходит и без keepalive; у лежащей записи — тем же батчем: ждать нечего, а ядро может упасть
    // между запросами. Мутация: без `peer no` / PSK `Keep` / без `connect` / сети или keepalive в
    // батче у поднятой / вторым запросом у лежащей / сети только при keepalive → красный.
    #[tokio::test]
    async fn tunnels_edit_endpoint_same_key_renews_peer() {
        for (conf, wan, connect, ka) in [
            ("running", WanRef::Auto, json!(true), Some("25")),
            ("running", WanRef::Auto, json!(true), None),
            ("disabled", WanRef::Iface("PPPoE0".into()), json!({"via": "PPPoE0"}), Some("25")),
        ] {
            let x = linked(
                tun_with(|c| {
                    c.peer.preshared_key = Some(PSK.into());
                    c.peer.allowed_ips = vec!["10.250.250.0/24".into()];
                    c.peer.persistent_keepalive = ka.map(Into::into);
                    c.wan = wan;
                }),
                LABEL,
                conf,
            )
            .await;
            let old = x
                .edit(|p| {
                    p.endpoint = "192.0.2.7:2408".into();
                    p.allowed_ips = vec!["10.1.0.0/16".into()];
                })
                .await;
            let r = apply_edit(&x.w, &x.id, &old).await;
            assert_eq!(r.result, Ok(Some("192.0.2.7:2408".parse().unwrap())), "{conf}");
            let new = json!({"key": KEY, "preshared-key": PSK, "endpoint": {"address": "192.0.2.7:2408"}});
            let batch = [json!({"key": KEY, "no": true}), new, json!({"key": KEY, "connect": connect})].map(peer_b);
            let mut nets = json!({"key": KEY, "allow-ips": [{"address": "10.1.0.0", "mask": "255.255.0.0"}]});
            if ka.is_some() {
                nets["keepalive-interval"] = json!({"interval": 25});
            }
            let nets = peer_b(nets);
            let want = if conf == "running" { vec![json!(batch), json!([nets])] } else { vec![json!([&batch[..], &[nets]].concat())] };
            assert_eq!(x.posts(), want, "{conf}");
            // Адрес IPv4 ставит NDMS.
            assert!(x.rec.lines().is_empty(), "{:?}", x.rec.lines());
        }
    }

    const PEERS: &str = "/rci/show/interface/wireguard2/wireguard/peer";

    /// Запросы шага к пиру по порядку: запись или чтение адреса.
    fn peer_reqs(f: &FakeNdms) -> Vec<&'static str> {
        let one = |r: &crate::testutil::Req| match r.method.as_str() {
            "GET" => (r.path == PEERS).then_some("read"),
            _ => (r.body.is_array() && keep(&r.body)).then_some("write"),
        };
        f.requests().iter().filter_map(one).collect()
    }

    // Приёмка (стенд KN-1810): NDMS отвечает на батч раньше, чем отдаёт адрес сервера ядру, — второй
    // запрос ждёт адреса своего пира. Чужой пир с тем же адресом — не готовность. Лежит запись —
    // ждать нечего. Мутация: без ожидания / пир ищется по прежнему ключу или любой / ожидание и у
    // выключенной → красный.
    #[tokio::test]
    async fn tunnels_edit_waits_for_new_peer_address_before_nets() {
        type Edit = fn(&mut TunnelEdit, &mut PeerEdit);
        let cases: [(Edit, &str, &[&str]); 3] = [
            (|_, p| p.endpoint = "192.0.2.7:2408".into(), "192.0.2.7", &["write"]),
            (|_, p| p.public_key = NEW_KEY.into(), "192.0.2.1", &["write"]),
            (|e, _| e.wan = Some(WanRef::Iface("PPPoE0".into())), "192.0.2.1", &[]),
        ];
        for (n, (f, ep, down)) in cases.into_iter().enumerate() {
            for conf in ["running", "disabled"] {
                let x = linked(tun_with(|_| {}), LABEL, conf).await;
                x.f.set_peer(N, "чужой", ep);
                x.f.peer_lag(2);
                let old = x.edit_with(f).await;
                assert!(apply_edit(&x.w, &x.id, &old).await.result.is_ok());
                let want: &[&str] = if conf == "running" { &["write", "read", "read", "read", "write"] } else { down };
                assert_eq!(peer_reqs(&x.f), want, "{n} {conf}");
            }
        }
    }

    // Адреса не дождались или чтение отказало — правка не срывается и не виснет. Предел — с запасом
    // над 3 с под нагрузкой (стенд). Мутация: без предела / предел 2 с / отказ чтения роняет шаг или
    // повторяется → красный.
    #[tokio::test]
    async fn tunnels_edit_peer_address_wait_is_bounded() {
        for fail in [false, true] {
            let x = linked(tun_with(|_| {}), LABEL, "running").await;
            if fail {
                x.f.get_rule(PEERS, Reply::Http { status: 500, detail: "" });
            } else {
                x.f.peer_lag(u32::MAX);
            }
            let old = x.edit(|p| p.endpoint = "192.0.2.7:2408".into()).await;
            let t0 = Instant::now();
            let r = tokio::time::timeout(PEER_ADDRESS_WAIT * 3, apply_edit(&x.w, &x.id, &old)).await.expect("ожидание без предела");
            assert!(r.result.is_ok(), "{:?}", r.result);
            let reqs = peer_reqs(&x.f);
            assert_eq!((reqs.first(), reqs.last()), (Some(&"write"), Some(&"write")), "{reqs:?}");
            let reads = reqs.len() - 2;
            assert!(if fail { reads == 1 } else { reads > 1 && t0.elapsed() >= Duration::from_secs(5) }, "{reqs:?} {:?}", t0.elapsed());
        }
    }

    // IPv6: в NDMS заглушка, настоящий адрес — `wg set`, и лишь когда заглушка уже в ядре: запись
    // NDMS затёрла бы его. Так — правка, старт и перенацеливание; у правки — ещё и после сетей: с
    // ними NDMS пишет заглушку заново (стенд KN-1810). Мутация: `wg set` до ожидания / до сетей / без
    // ожидания в одном из трёх / ждётся сам IPv6 → красный.
    #[tokio::test]
    async fn tunnels_v6_wg_set_waits_for_placeholder() {
        const V6: &str = "[2001:db8::7]:2408";
        for step in ["edit", "wan", "start", "retarget"] {
            let start = step == "start";
            let c = tun_with(|c| {
                if start {
                    c.peer.endpoint = V6.into();
                }
            });
            let x = linked(c, LABEL, if start { "disabled" } else { "running" }).await;
            x.f.peer_lag(2);
            // Запросы, ушедшие к моменту `wg set`.
            let before = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (seen, f) = (before.clone(), x.f.clone());
            x.rec.rule("endpoint", Run::Call(Box::new(move || *seen.lock().unwrap() = peer_reqs(&f))));
            match step {
                "edit" => {
                    let old = x.edit(|p| p.endpoint = V6.into()).await;
                    assert!(matches!(apply_edit(&x.w, &x.id, &old).await.result, Ok(Some(_))));
                }
                "wan" => {
                    let old = x.edit_with(|e, _| e.wan = Some(WanRef::Iface("PPPoE0".into()))).await;
                    assert!(matches!(super::apply_edit(&x.w, &x.id, &old, Some(V6.parse().unwrap())).await.result, Ok(Some(_))));
                }
                "start" => assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_))))),
                _ => assert_eq!(retarget(&x.w, &x.id, V6.parse().unwrap(), None).await.result, Ok(())),
            }
            assert_eq!(x.rec.lines(), vec![format!("{WG} set {K} peer {KEY} endpoint {V6}")], "{step}");
            let want: &[&str] = if matches!(step, "edit" | "wan") { &["write", "read", "read", "read", "write"] } else { &["write", "read", "read", "read"] };
            assert_eq!(*before.lock().unwrap(), want, "{step}");
        }
    }

    // Новый сервер по IPv6: в батче заглушка; отказ `wg set` — отказ правки. Мутация: в батче IPv6 /
    // отказ не в счёт → красный.
    #[tokio::test]
    async fn tunnels_edit_endpoint_to_v6_renews_peer_then_wg_set() {
        for wg_ok in [true, false] {
            let x = linked(tun_with(|_| {}), LABEL, "running").await;
            if !wg_ok {
                x.rec.rule("endpoint", Run::Fail);
            }
            let old = x.edit(|p| p.endpoint = "[2001:db8::7]:2408".into()).await;
            assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.is_ok(), wg_ok);
            let posts = x.posts();
            let b = posts[0].as_array().unwrap();
            assert_eq!(b[0], peer_b(json!({"key": KEY, "no": true})), "{b:?}");
            assert_eq!(b[1], peer_b(json!({"key": KEY, "endpoint": {"address": "127.0.0.1:1"}})), "{b:?}");
            assert_eq!(b[2], peer_b(json!({"key": KEY, "connect": true})), "{b:?}");
            assert_eq!(x.rec.lines(), vec![format!("{WG} set {K} peer {KEY} endpoint [2001:db8::7]:2408")]);
            assert_eq!(posts.len(), 2, "{posts:?}");
        }
    }

    // Приёмка (стенд KN-1810): `allow-ips` и новое значение keepalive пишут пиру заглушку заново —
    // правка полей пира с IPv6-сервером кончается `wg set` прежнего адреса, и при отказе батча: он мог
    // примениться частью. Имя и лежащая запись адреса не трогают, новому серверу прежний адрес не
    // нужен. Мутация: без `wg set` / до батча / только при успехе / при любой правке / у лежащей / у
    // нового пира / и для IPv4 → красный.
    #[tokio::test]
    async fn tunnels_edit_of_peer_fields_restores_v6_endpoint() {
        type Edit = fn(&mut TunnelEdit, &mut PeerEdit);
        let cases: [(Edit, &str, bool, bool); 7] = [
            (|_, p| p.persistent_keepalive = Some("25".into()), "running", true, true),
            (|_, p| p.allowed_ips = vec!["10.0.0.0/8".into()], "running", true, true),
            (|_, p| p.preshared_key = Some(PSK.into()), "running", true, true),
            (|_, p| p.persistent_keepalive = Some("25".into()), "running", false, true),
            (|_, p| p.persistent_keepalive = Some("25".into()), "disabled", true, false),
            (|_, p| p.endpoint = "192.0.2.7:2408".into(), "running", true, false),
            (|e, _| e.name = Some("other".into()), "running", true, false),
        ];
        for (n, (f, conf, ok, set)) in cases.into_iter().enumerate() {
            let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, conf).await;
            if !ok {
                x.f.rule("keepalive", Reply::Status("nope"));
            }
            let sent = Arc::new(AtomicUsize::new(0));
            let (seen, fake) = (sent.clone(), x.f.clone());
            x.rec.rule("endpoint", Run::Call(Box::new(move || seen.store(peer_reqs(&fake).len(), Ordering::SeqCst))));
            let old = x.edit_with(f).await;
            let v6 = "[2001:db8::7]:51820".parse().unwrap();
            assert_eq!(super::apply_edit(&x.w, &x.id, &old, Some(v6)).await.result.is_ok(), ok, "{n}");
            let want: Vec<String> = set.then(|| format!("{WG} set {K} peer {KEY} endpoint {v6}")).into_iter().collect();
            assert_eq!(x.rec.lines(), want, "{n}");
            assert_eq!(sent.load(Ordering::SeqCst), usize::from(set), "{n}: после батча");
        }
    }

    // Полное применение кончается `wg set` известного IPv6-адреса, и при отказе батча. Пира в
    // устройстве нет — `wg set` завёл бы его мимо NDMS; адрес IPv4 держит сам NDMS. Мутация: без
    // `wg set` / до батча / только при успехе / без проверки пира / и для IPv4 → красный.
    #[tokio::test]
    async fn tunnels_reapply_restores_v6_endpoint_of_live_peer() {
        let stat = |k| PeerStat { public_key: k, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] };
        const V6: &str = "[2001:db8::7]:51820";
        for (ok, live, at, set) in [
            (true, [0; 32], V6, true),
            (false, [0; 32], V6, true),
            (true, [7; 32], V6, false),
            (true, [0; 32], "192.0.2.7:51820", false),
        ] {
            let mut x = linked(tun_with(|_| {}), LABEL, "running").await;
            let wg = Arc::new(FakeWg::default());
            wg.set(K, vec![stat(live)]);
            x.w.wg = wg;
            if !ok {
                x.f.rule("description", Reply::Status("nope"));
            }
            let sent = Arc::new(AtomicUsize::new(0));
            let (seen, fake) = (sent.clone(), x.f.clone());
            x.rec.rule("endpoint", Run::Call(Box::new(move || seen.store(peer_reqs(&fake).len(), Ordering::SeqCst))));
            assert_eq!(super::reapply(&x.w, &x.id, Some(at.parse().unwrap())).await.result.is_ok(), ok);
            let want: Vec<String> = set.then(|| format!("{WG} set {K} peer {KEY} endpoint {at}")).into_iter().collect();
            assert_eq!(x.rec.lines(), want, "{ok} {live:?}");
            assert_eq!(sent.load(Ordering::SeqCst), usize::from(set), "после батча");
        }
    }

    // Сервер и WAN одной правкой: `connect` один, по новой привязке. Мутация: `connect` ещё и
    // за смену WAN → красный.
    #[tokio::test]
    async fn tunnels_edit_endpoint_and_wan_connects_once() {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        let old = x.t();
        let p = old.peer().clone();
        let peer = record::PeerEdit {
            public_key: p.public_key,
            preshared_key: None,
            endpoint: "192.0.2.7:2408".into(),
            allowed_ips: p.allowed_ips,
            persistent_keepalive: p.persistent_keepalive,
        };
        let e = TunnelEdit { peer: Some(peer), wan: Some(WanRef::Iface("PPPoE0".into())), ..TunnelEdit::default() };
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        assert!(apply_edit(&x.w, &x.id, &old).await.result.is_ok());
        let posts = x.posts();
        let b = posts[0].as_array().unwrap();
        assert_eq!(b.iter().filter(|c| c.to_string().contains("connect")).count(), 1, "{b:?}");
        assert!(b.contains(&peer_b(json!({"key": KEY, "connect": {"via": "PPPoE0"}}))), "{b:?}");
    }

    // Правка без смены сервера связи не рвёт. Мутация: пир заново при любой правке → красный.
    #[tokio::test]
    async fn tunnels_edit_without_endpoint_change_keeps_peer() {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        let old = x.edit(|p| p.persistent_keepalive = Some("25".into())).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result, Ok(None));
        let old = x.t();
        let e = TunnelEdit { name: Some("other".into()), interface: edit_iface(&old, |e| e.mtu = 1280).interface, ..TunnelEdit::default() };
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result, Ok(None));
        // Перенацеливание (WAN, DDNS): сервер прежний — только адрес и привязка.
        let ep: SocketAddr = "192.0.2.9:51820".parse().unwrap();
        assert_eq!(retarget(&x.w, &x.id, ep, None).await.result, Ok(()));
        let posts = x.posts();
        assert_eq!(posts.len(), 3);
        assert!(!json!(posts).to_string().contains(&json!({"key": KEY, "no": true}).to_string()), "{posts:?}");
    }

    // Мутация: endpoint только при смене ключа → новый адрес не уходит, красный.
    #[tokio::test]
    async fn tunnels_r2_native_edit_endpoint_change_same_key_resolved() {
        let mut x = linked(tun_with(|_| {}), LABEL, "running").await;
        x.dns(&[("vpn.example.com", Ok(vec![ip("192.0.2.7")]))]);
        let old = x.edit(|p| p.endpoint = "vpn.example.com:51820".into()).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        let want = peer_b(json!({"key": KEY, "endpoint": {"address": "192.0.2.7:51820"}}));
        assert!(x.posts()[0].as_array().unwrap().contains(&want), "{:?}", x.posts());
        // Имя не разрешилось — отказ, POST 0.
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        let old = x.edit(|p| p.endpoint = "vpn.example.com:51820".into()).await;
        assert!(matches!(apply_edit(&x.w, &x.id, &old).await.result, Err(Reason::Dns(_))));
        assert!(x.posts().is_empty(), "{:?}", x.posts());
    }
}
