//! Постановка интерфейса: чья запись, создание и описание, отказ создания.

use super::*;
use super::teardown::del_leftover;
use super::teardown::has_v6;
use super::teardown::release_route;
use super::bring_up::place_route;
use super::bring_up::rollback;
use super::bring_up::bring_up;
use super::bring_up::adopt_running;

pub(super) async fn start_steps(
    op: &mut Op<'_>,
    wan: Option<WanDev<'_>>,
    parent: Option<ParentDev<'_>>,
    ep: Option<(&str, SocketAddr)>,
    mode: StartMode,
) -> Result<Started, Reason> {
    let w = op.w;
    let snap = w.store.get();
    let t = tunnel(&snap, op.id)?;
    // Приём неприменённой правки поставил бы её наполовину. Проверка — по той же записи, с
    // которой идёт старт: правка могла прийти после решения задачи.
    let mode = if t.restart_pending() { StartMode::Cold } else { mode };
    // Без пути до endpoint шаг 10 не встанет — отказ до любой команды (ревью M3).
    if wan.is_none() && parent.is_none() {
        return Err(Reason::WanDown);
    }
    // 1. Модуль и адрес endpoint — до любой команды в NDMS и ядро (ревью N8): повтор `Dns`
    // не крутит «создать запись → снести».
    w.kmod.ensure(&*op).await.map_err(|e| Reason::NoModule(e.to_string()))?;
    let resolved = match ep {
        Some((name, ep)) if name == t.peer().endpoint => Ok(ep),
        _ => route::resolve_endpoint(&*w.dns, &t.peer().endpoint).await,
    };
    let ep = match resolved {
        Ok(ep) => ep,
        Err(e) => {
            // Приём работающего (ревью T6): туннель живёт на прежнем адресе — отказ резолва
            // не причина, команд нет.
            if mode == StartMode::Adopt && admin_up(op, t).await {
                crate::log::warn(format_args!("туннель {}: DNS при приёме работающего: {e}", op.id));
                return Ok(Started::Up(None));
            }
            return Err(Reason::Dns(e));
        }
    };
    // 2. Запись.
    let claimed = claim(op, t).await?;
    let Claimed { own, dev, created_now } = &claimed;
    if mode == StartMode::Adopt && op.kind(dev) == DevKind::Amneziawg && own.iface().conf == "running" {
        // Приём работающего (ревью N3): ни `down`, ни `up`, ни одного POST.
        return adopt_running(op, t, dev, ep, wan, parent).await.map(|()| Started::Up(Some(ep)));
    }
    // 3–9; отказ — откат.
    let mut global = false;
    let up = bring_up(op, t, &claimed, ep, parent, mode, &mut global).await;
    if !matches!(up, Ok(true)) {
        rollback(op, own, dev, *created_now, global).await;
        // Строка в родителя ставилась до `up` (B18): туннеля нет — и её нет.
        if parent.is_some()
            && let Err(e) = release_route(op).await
        {
            crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
        }
        return up.map(|_| Started::Withdrawn);
    }
    let config = t.config();
    op.save(move |d, id| record::set_working(d, id, Some(config))).await?;
    // 10. Без маршрута до endpoint маршрута по умолчанию нет (Р16): интерфейс остаётся поднят. Через родителя
    // маршрут уже стоит (`bring_up`).
    if parent.is_none() {
        place_route(op, ep.ip(), wan, None, dev).await?;
    }
    // 11.
    if t.default_route() {
        op.write(&own.default_route(false), tolerate_none).await?;
        if has_v6(t) {
            op.write(&own.default_route6(false), tolerate_none).await?;
        }
    }
    Ok(Started::Up(Some(ep)))
}

/// Устройство amneziawg и `conf running` у доказанно нашей записи. Только чтение.
async fn admin_up(op: &Op<'_>, t: &Tunnel) -> bool {
    let Some(l) = t.link() else { return false };
    match confirm(op.w, l.ndms()).await {
        Ok(Some(i)) => {
            i.conf == "running" && op.kind(l.kernel()) == DevKind::Amneziawg && prove_link(op, i, l).is_ok()
        }
        _ => false,
    }
}

/// Шаг 2: проверка записи, при надобности — создание (rci B6, B8; Р22; F517).
async fn claim(op: &Op<'_>, t: &Tunnel) -> Result<Claimed, Reason> {
    let w = op.w;
    match (t.link(), t.creating()) {
        (Some(l), _) => match confirm(w, l.ndms()).await? {
            Some(iface) => {
                let own = prove_link(op, iface, l)?;
                Ok(Claimed { own, dev: l.kernel().to_owned(), created_now: false })
            }
            None => {
                let k = l.kernel();
                match op.kind(k) {
                    DevKind::Absent => {}
                    // Чужой tun с держателем не трогаем (F500).
                    DevKind::Tun if netdev::tun_holder(&w.proc, k).is_some() => {
                        return Err(Reason::Foreign(l.ndms().to_owned()));
                    }
                    // Запись не создать, пока живо устройство (B3).
                    _ => {
                        op.ip(&["link", "del", "dev", k]).await?;
                    }
                }
                // Р22: до POST запись переходит из `link` в `creating` одним мутатором —
                // прерванное пересоздание продолжит ветка `creating`, а не встретит свою
                // запись без метки как чужую. Замок создания (В3) — до него: номер занят
                // `creating` раньше, чем модуль выберет свой.
                let flight = w.ndms.creation_flight().await;
                let n = l.ndms().to_owned();
                op.save(move |d, id| {
                    record::set_link(d, id, None)?;
                    record::set_creating(d, id, Some(n))
                })
                .await?;
                create(op, t, l.ndms(), Some(k), &flight).await
            }
        },
        (None, Some(n)) => match confirm(w, n).await? {
            None => {
                op.save(|d, id| record::set_creating(d, id, None)).await?;
                create_free(op, t).await
            }
            Some(iface) => match own::prove(iface.clone(), op.id, Claim::Creating { name: n, held: held(op, &iface) }) {
                Err(e) => {
                    op.save(|d, id| record::set_creating(d, id, None)).await?;
                    Err(e)
                }
                Ok(own) => {
                    let k = w
                        .ndms
                        .ifaces()
                        .kernel_name(own.iface())
                        .ok_or_else(|| Reason::Ndms(format!("{n}: нет имени ядра")))?;
                    // Создана прерванной попыткой — для отката это создание этой же.
                    if let Err(e) = link_described(op, t, &own, &k).await {
                        discard(op, own.id(), &k, None).await;
                        return Err(e);
                    }
                    Ok(Claimed { own, dev: k, created_now: true })
                }
            },
        },
        (None, None) => create_free(op, t).await,
    }
}

/// Устройство ядра записи — `tun` с живым держателем (чужой процесс, F500).
pub(super) fn held(op: &Op<'_>, iface: &Iface) -> bool {
    op.w.ndms.ifaces().kernel_name(iface).is_some_and(|k| op.kind(&k) == DevKind::Tun && netdev::tun_holder(&op.w.proc, &k).is_some())
}

/// Младший свободный `OpkgTun` по свежему списку (rci B8, В3): список не прочитан — номер не
/// выдаётся. Номер выбирается и занимается (`creating`) одним мутатором: два старта
/// разом не получат один номер (ревью I4). Входы мутатора — снимки до него. Замок создания
/// — до списка: снятый раньше замка, список не увидит интерфейс, созданный модулем между
/// списком и замком; держится до конца создания.
async fn create_free(op: &Op<'_>, t: &Tunnel) -> Result<Claimed, Reason> {
    let w = op.w;
    let flight = w.ndms.creation_flight().await;
    let map = w.ndms.ifaces().confirm_all().await.map_err(|e| Reason::Ndms(e.to_string()))?;
    let names = netdev::names(&w.sysfs).map_err(|e| Reason::Kernel(format!("{}: {e}", w.sysfs.display())))?;
    let live = link::live_opkgtun_devices(&names);
    let id = op.id.clone();
    let picked = w
        .store
        .update(move |d| {
            let name = link::free_opkgtun(&map, &d.tunnels, &|dev| live.contains(dev));
            record::set_creating(d, &id, Some(name))
        })
        .await;
    match picked {
        Ok(_) => {}
        Err(UpdateError::Rejected(e)) => return Err(Reason::Kernel(e.to_string())),
        Err(UpdateError::Io(e)) => return Err(Reason::Kernel(format!("core.json: {e}"))),
        Err(UpdateError::Closed) => return Err(Reason::Kernel("core.json: хранилище закрыто".into())),
    }
    let snap = w.store.get();
    // Только что записано мутатором выше.
    let name = tunnel(&snap, op.id)?.creating().ok_or_else(|| Reason::Kernel("core.json: creating пропал".into()))?;
    create(op, t, name, None, &flight).await
}

/// Создание записи `name`, уже записанной в `creating` (Р22: до POST); `want` — имя ядра,
/// которое запись обязана получить (пересоздание по прежнему `link`). Отказ после
/// создания — созданное сносится (rci B6, F560).
async fn create(op: &Op<'_>, t: &Tunnel, name: &str, want: Option<&str>, flight: &Flight) -> Result<Claimed, Reason> {
    op.mark();
    let created = match op.w.ndms.create(name, flight).await {
        Ok(c) => c,
        Err(e) => return Err(create_failed(op, name, e).await),
    };
    let k = created.kernel().to_owned();
    match describe_created(op, t, &created, want).await {
        Ok(own) => Ok(Claimed { own, dev: k, created_now: true }),
        Err(e) => {
            discard(op, name, &k, None).await;
            Err(e)
        }
    }
}

async fn describe_created(op: &Op<'_>, t: &Tunnel, created: &Created, want: Option<&str>) -> Result<OwnedIface, Reason> {
    let (name, k) = (created.id(), created.kernel());
    if let Some(want) = want
        && want != k
    {
        return Err(Reason::Rejected(format!("{name}: устройство {k}, а не {want}")));
    }
    let own = own::created(created, "OpkgTun");
    link_described(op, t, &own, k).await?;
    Ok(own)
}

/// Метка, затем `link` (он же снимает `creating`). Не наоборот: `link` без метки после
/// падения доказал бы свою запись чужой; `creating` с меткой — продолжение (Р22).
async fn link_described(op: &Op<'_>, t: &Tunnel, own: &OwnedIface, k: &str) -> Result<(), Reason> {
    op.write(&own.describe(&link::description(t.name(), op.id)), tolerate_none).await?;
    let l = Link::from_system(Backend::Kernel, own.id().to_owned(), k.to_owned());
    op.save(move |d, id| record::set_link(d, id, Some(l))).await
}

/// Отказ создания. Запись могла остаться — тогда `creating` держит её имя: следующий старт
/// продолжит по нему (Р22), а не бросит сиротой.
async fn create_failed(op: &Op<'_>, name: &str, e: CreateError) -> Reason {
    let (left, reason) = match e {
        // POST мог дойти.
        CreateError::Write(e @ WriteError::Transport(_)) => (true, Reason::from(e)),
        CreateError::Write(e) => (false, Reason::from(e)),
        CreateError::NotCreated { messages } => (false, Reason::Rejected(messages.join("; "))),
        // В3: следующий номер не пробуется.
        e @ CreateError::NoFreeIndex => (false, Reason::Rejected(e.to_string())),
        e @ CreateError::Unconfirmed { removed: true, .. } => (false, Reason::Ndms(e.to_string())),
        e @ CreateError::Unconfirmed { removed: false, .. } => {
            crate::log::error(format_args!("туннель {}: запись {name} осталась в NDMS: {e}", op.id));
            (true, Reason::Ndms(e.to_string()))
        }
    };
    if !left && let Err(e) = op.save(|d, id| record::set_creating(d, id, None)).await {
        crate::log::warn(format_args!("туннель {}: {e}", op.id));
    }
    reason
}

/// Снос записи, созданной этой попыткой (с удержанием сохранения, rci B9), и остатка
/// устройства. `global` — ставили `ip global` (шаг 4): снимается до `no interface` (B9).
/// Снос не прошёл — `creating` держит имя (Р22), `link` снят: запись не потеряна.
pub(super) async fn discard(op: &Op<'_>, name: &str, k: &str, global: Option<&OwnedIface>) {
    let w = op.w;
    let hold = w.ndms.saver().hold_for_removal().await;
    if let Some(o) = global
        && let Err(e) = op.write(&o.no_ip_global(), tolerate_none).await
    {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
    op.mark();
    let gone = match w.ndms.remove(name, &hold).await {
        Ok(_) => true,
        Err(e) => {
            crate::log::error(format_args!("туннель {}: запись {name} не снесена: {e}", op.id));
            false
        }
    };
    drop(hold);
    if gone && let Err(e) = del_leftover(op, k).await {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
    let n = name.to_owned();
    let saved = op
        .save(move |d, id| {
            record::set_link(d, id, None)?;
            record::set_creating(d, id, (!gone).then_some(n))
        })
        .await;
    if let Err(e) = saved {
        crate::log::warn(format_args!("туннель {}: откат: {e}", op.id));
    }
}
