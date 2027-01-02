//! Операции над записями в core.json: создание, правка, включение, удаление.

use super::*;
use super::validate::check_parent_owner;
use super::validate::check_parent;
use super::validate::check;
use super::validate::networks;

/// Доказательство «туннель включён» на момент проверки (Р5).
#[derive(Debug)]
pub struct EnabledProof(());

pub fn enabled_proof(d: &CoreData, id: &TunnelId) -> Option<EnabledProof> {
    d.tunnels.get(id).filter(|t| t.enabled).map(|_| EnabledProof(()))
}

/// `by` — модуль-создатель (`None` — пользователь).
pub fn create(d: &mut CoreData, id: TunnelId, c: TunnelCreate, by: Option<ModuleName>, now: u64) -> Result<(), RecordError> {
    if d.tunnels.0.contains_key(&id) {
        return Err(RecordError::Exists(id));
    }
    let TunnelCreate { name, enabled, backend, default_route, wan, interface, mut peer, relay_port, check: e_check } = c;
    peer.allowed_ips = networks(&peer.allowed_ips);
    let t = Tunnel {
        name: name.trim().to_owned(),
        enabled,
        backend,
        default_route,
        wan,
        interface,
        peer,
        relay_port,
        check: e_check.iter().fold(CheckSettings::default(), checked),
        created_at: now,
        created_by: by,
        adopted_by: None,
        intent_rev: 0,
        owned: Owned::default(),
    };
    check(&t)?;
    check_parent(&d.tunnels, &id, &t)?;
    relay::check_port(&d.tunnels, &id, &t)?;
    check_parent_owner(&d.tunnels, &t.wan, t.created_by.as_ref())?;
    d.tunnels.0.insert(id, t);
    Ok(())
}

/// Запись с применённой правкой, без сохранения. Разбор без `..`: новое поле не
/// компилируется, пока его не отнесли к правимым или защищённым (storage B12).
/// Защищены: `enabled`, `backend`, `created_at`, `created_by`, `adopted_by`, `intent_rev`, `owned` (кроме
/// `working`: правка запоминает, с чем настроен туннель, — и у выключенного: выключенный из веб-морды
/// оставляет устройство живым, Р25, — и `stale` у nativewg).
pub fn edited(t: &Tunnel, e: &TunnelEdit) -> Result<Tunnel, RecordError> {
    let Tunnel { name, enabled, backend, default_route, wan, interface, peer, relay_port, check: settings, created_at, created_by, adopted_by, intent_rev, owned } =
        t.clone();
    let TunnelEdit {
        name: e_name,
        default_route: e_default_route,
        wan: e_wan,
        interface: e_interface,
        peer: e_peer,
        relay_port: e_relay_port,
        check: e_check,
    } = e;
    let interface = match e_interface {
        None => interface,
        Some(InterfaceEdit { private_key, addresses, mtu, dns, awg }) => AwgInterface {
            private_key: private_key.clone().unwrap_or(interface.private_key),
            addresses: addresses.clone(),
            mtu: *mtu,
            dns: dns.clone(),
            awg: awg.clone(),
        },
    };
    let peer = match e_peer {
        None => peer,
        Some(PeerEdit { public_key, preshared_key, endpoint, allowed_ips, persistent_keepalive }) => AwgPeer {
            public_key: public_key.clone(),
            preshared_key: match preshared_key.as_deref() {
                None => peer.preshared_key,
                Some("") => None,
                Some(k) => Some(k.to_owned()),
            },
            endpoint: endpoint.clone(),
            allowed_ips: networks(allowed_ips),
            persistent_keepalive: persistent_keepalive.clone(),
        },
    };
    let working = t.owned.working.as_deref().cloned();
    let waited = backend == Backend::NativeWg && working.is_some();
    let working = working.or_else(|| t.link().is_some().then(|| t.config()));
    let mut t = Tunnel {
        name: e_name.as_deref().map_or(name, |n| n.trim().to_owned()),
        enabled,
        backend,
        default_route: e_default_route.unwrap_or(default_route),
        wan: e_wan.clone().unwrap_or(wan),
        interface,
        peer,
        relay_port: e_relay_port.or(relay_port),
        check: e_check.iter().fold(settings, checked),
        created_at,
        created_by,
        adopted_by,
        intent_rev,
        owned,
    };
    check(&t)?;
    let now = t.config();
    t.owned.working = working.filter(|w| *w != now).map(Box::new);
    // Запись вернули к прежней, а что из ждавшей правки роутер принял, неизвестно: её могли как раз ставить.
    t.owned.stale |= waited && t.owned.working.is_none();
    Ok(t)
}

/// Настройки проверки с правкой: нет поля — прежнее значение.
pub(in crate::tunnel) fn checked(s: CheckSettings, e: &CheckEdit) -> CheckSettings {
    let CheckSettings { enabled, method, target, interval_sec, fail_threshold, exclude_colos, hold, max_latency_ms } = s;
    let CheckEdit {
        enabled: e_enabled,
        method: e_method,
        target: e_target,
        interval_sec: e_interval_sec,
        fail_threshold: e_fail_threshold,
        exclude_colos: e_exclude_colos,
        hold: e_hold,
        max_latency_ms: e_max_latency_ms,
    } = e;
    CheckSettings {
        enabled: e_enabled.unwrap_or(enabled),
        method: e_method.unwrap_or(method),
        target: e_target.as_deref().map_or(target, |t| t.trim().to_owned()),
        interval_sec: e_interval_sec.unwrap_or(interval_sec),
        fail_threshold: e_fail_threshold.unwrap_or(fail_threshold),
        exclude_colos: e_exclude_colos.clone().unwrap_or(exclude_colos),
        hold: e_hold.unwrap_or(hold),
        max_latency_ms: e_max_latency_ms.unwrap_or(max_latency_ms),
    }
}

/// `by` — правящий модуль: правит только созданное или принятое им (`NotOwned`, запись не меняется);
/// `None` — пользователь, правит любой. Владение сверяется с записью, которую меняет правка:
/// функция зовётся в мутаторе хранилища — снимок до него не участвует.
pub fn edit(d: &mut CoreData, id: &TunnelId, e: TunnelEdit, by: Option<&ModuleName>) -> Result<(), RecordError> {
    let cur = record(&d.tunnels, id)?;
    if by.is_some_and(|m| !cur.run_by(m)) {
        return Err(RecordError::NotOwned(id.clone()));
    }
    // Порт не снимается (B40): после возврата туннель остался бы пользователю с реле, которого нет.
    if e.relay_port.is_some() && by.is_some_and(|m| cur.adopted_by() == Some(m)) {
        return Err(RecordError::Invalid("relayPort: только у туннеля, созданного модулем".to_owned()));
    }
    let next = edited(cur, &e)?;
    check_parent(&d.tunnels, id, &next)?;
    relay::check_port(&d.tunnels, id, &next)?;
    // Только выставляемый правкой родитель: прежний, поставленный пользователем, правке
    // модуля не мешает.
    if let Some(w) = &e.wan {
        check_parent_owner(&d.tunnels, w, by)?;
    }
    *record_mut(d, id)? = next;
    Ok(())
}

pub fn set_enabled(d: &mut CoreData, id: &TunnelId, on: bool) -> Result<(), RecordError> {
    let t = record_mut(d, id)?;
    t.enabled = on;
    t.intent_rev = t.intent_rev.wrapping_add(1);
    Ok(())
}

/// Выключение не нами (Р25): намерение снимается, только если оно включено и не менялось
/// с `rev` — иначе правки нет (`Changed::Unchanged`): «Включить» между фактом и записью
/// не затирается (ревью I3).
pub fn disable_external(d: &mut CoreData, id: &TunnelId, rev: u64) -> Result<(), RecordError> {
    let t = record(&d.tunnels, id)?;
    if !t.enabled || t.intent_rev != rev {
        return Ok(());
    }
    set_enabled(d, id, false)
}

/// Включение не нами (решение владельца 21.12, симметрично `disable_external`): намерение
/// ставится, только если оно выключено и не менялось с `rev`.
pub fn enable_external(d: &mut CoreData, id: &TunnelId, rev: u64) -> Result<(), RecordError> {
    let t = record(&d.tunnels, id)?;
    if t.enabled || t.intent_rev != rev {
        return Ok(());
    }
    set_enabled(d, id, true)
}

/// Идёт ли `t` через `p` — по записи или, пока правка ждёт нового пути, на деле: у nativewg прежний путь
/// держит `working`, у kernel — маршрут до сервера. Выключенный через прежний не идёт.
pub(in crate::tunnel) fn goes_via(t: &Tunnel, id: &TunnelId) -> bool {
    let via = WanRef::Tunnel(id.clone());
    let bound = t.owned.working.as_ref().is_some_and(|w| w.wan.as_ref() == Some(&via));
    let routed = t.endpoint_route().is_some_and(|r| r.parent.as_ref() == Some(id));
    t.wan == via || (t.enabled && (bound || routed))
}

/// Единственный отказ удаления — дети (ADR-0010).
pub fn remove(d: &mut CoreData, id: &TunnelId) -> Result<(), RecordError> {
    let parent = record(&d.tunnels, id)?;
    let children: Vec<String> = d.tunnels.iter().filter(|(_, t)| goes_via(t, id)).map(|(_, t)| t.name.clone()).collect();
    if !children.is_empty() {
        return Err(RecordError::HasChildren { name: parent.name.clone(), children });
    }
    d.tunnels.0.remove(id);
    Ok(())
}

/// Ссылка на систему появилась — создание закончено, `creating` больше не нужен. Записи nativewg нет — и
/// прежнего сервера нет: новую соберёт импорт, целиком. Интерфейс пропал или сменил имя — удержания стираются:
/// разрешение в политиках умерло вместе с ним.
pub(in crate::tunnel) fn set_link(d: &mut CoreData, id: &TunnelId, l: Option<Link>) -> Result<(), RecordError> {
    let t = record_mut(d, id)?;
    let gone = l.is_none() && t.backend == Backend::NativeWg;
    let o = &mut t.owned;
    if o.link.as_ref().is_some_and(|old| l.as_ref().is_none_or(|new| new.ndms() != old.ndms())) {
        o.holds.clear();
    }
    if gone {
        o.working = None;
    }
    o.link = l;
    o.creating = None;
    Ok(())
}

/// Туннель снят с роутера (`uninstall`): намерение и настройки остаются — следующее ядро поднимет его заново.
pub(in crate::tunnel) fn release(d: &mut CoreData, id: &TunnelId) -> Result<(), RecordError> {
    record_mut(d, id)?.owned = Owned::default();
    Ok(())
}

pub(in crate::tunnel) fn set_creating(d: &mut CoreData, id: &TunnelId, name: Option<String>) -> Result<(), RecordError> {
    record_mut(d, id)?.owned.creating = name;
    Ok(())
}

/// Строка на адрес одна: переставленная на новое имя того же WAN или родителя — и у остальных её держателей, иначе
/// последний из них снимал бы её по прежнему имени (R131).
pub(in crate::tunnel) fn set_endpoint_route(
    d: &mut CoreData,
    id: &TunnelId,
    r: Option<EndpointRoute>,
) -> Result<(), RecordError> {
    record(&d.tunnels, id)?;
    if let Some(new) = &r {
        for o in d.tunnels.0.values_mut().filter_map(|t| t.owned.endpoint_route.as_mut()).filter(|o| new.same_way(o)) {
            o.dev.clone_from(&new.dev);
        }
    }
    record_mut(d, id)?.owned.endpoint_route = r;
    Ok(())
}

/// Строку адреса переставил `id`: остальные, кто вёл её другим путём, её лишились.
pub(in crate::tunnel) fn take_route(d: &mut CoreData, id: &TunnelId, new: &EndpointRoute) -> Result<(), RecordError> {
    for (_, t) in d.tunnels.0.iter_mut().filter(|(i, _)| *i != id) {
        t.owned.endpoint_route.take_if(|o| o.ip == new.ip && !new.same_way(o));
    }
    Ok(())
}

pub(in crate::tunnel) fn set_holds(d: &mut CoreData, id: &TunnelId, holds: Vec<PolicyHold>) -> Result<(), RecordError> {
    record_mut(d, id)?.owned.holds = holds;
    Ok(())
}

pub(in crate::tunnel) fn set_stale(d: &mut CoreData, id: &TunnelId, stale: bool) -> Result<(), RecordError> {
    record_mut(d, id)?.owned.stale = stale;
    Ok(())
}

/// Туннель работает с `w` (`None` — у kernel нет устройства). Запись могли сменить за время
/// старта — тогда правка ждёт.
pub(in crate::tunnel) fn set_working(d: &mut CoreData, id: &TunnelId, w: Option<Working>) -> Result<(), RecordError> {
    let t = record_mut(d, id)?;
    let now = t.config();
    t.owned.working = w.filter(|w| *w != now).map(Box::new);
    Ok(())
}

pub(in crate::tunnel) fn set_dns(d: &mut CoreData, id: &TunnelId, set: Vec<IpAddr>) -> Result<(), RecordError> {
    record_mut(d, id)?.owned.dns = set;
    Ok(())
}

pub(super) fn record<'a>(r: &'a Records, id: &TunnelId) -> Result<&'a Tunnel, RecordError> {
    r.0.get(id).ok_or_else(|| RecordError::NotFound(id.clone()))
}

pub(super) fn record_mut<'a>(d: &'a mut CoreData, id: &TunnelId) -> Result<&'a mut Tunnel, RecordError> {
    d.tunnels.0.get_mut(id).ok_or_else(|| RecordError::NotFound(id.clone()))
}
