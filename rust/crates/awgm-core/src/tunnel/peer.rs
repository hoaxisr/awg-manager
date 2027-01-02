//! Пир nativewg в NDMS: постановка в два запроса — при старте и при смене сервера или WAN
//! (B13, R062), — адрес сервера в ядре, формы сетей. Между запросами пир стоит без сетей: вызывающий
//! держит `Saver::hold_for_edit`, чтобы новое сохранение этого не записало.

use std::net::SocketAddr;
use std::time::Duration;

use serde_json::Value;
use tokio::time::{sleep, timeout};

use super::conf;
use super::kernel::{self, Op};
use super::own::{self, OwnedIface, Psk};
use super::reason::Reason;
use super::record::{self, Backend, Tunnel, WanRef};
use super::route;
use super::world::World;
use crate::data::CoreData;
use crate::ndms::transport::RciError;
use crate::ndms::write::WriteError;
use crate::sys::exec::{Cmd, Runner, WG};

/// Пир заново: `peer no` старого (`old_key`) в том же батче (B13) и `connect` нового — у свежего пира
/// его нет. Сетей и keepalive здесь нет: их ставит `nets`, когда адрес сервера уже в ядре, —
/// раньше рукопожатие начал бы keepalive или чужой трафик (DNS роутера).
pub(super) fn renew(own: &OwnedIface, t: &Tunnel, old_key: &str, ep: SocketAddr, via: Option<&str>) -> Vec<Value> {
    let p = t.peer();
    let psk = p.preshared_key.as_deref().map_or(Psk::Keep, Psk::Set);
    vec![
        own.peer(own::peer_no(old_key)),
        own.peer(own::peer_new(&p.public_key, psk, Some(&ndms_endpoint(ep)))),
        own.peer(own::peer_connect(&p.public_key, via, None)),
    ]
}

/// Сети и keepalive нового пира (`renew`).
pub(super) fn nets(own: &OwnedIface, t: &Tunnel) -> Value {
    let p = t.peer();
    own.peer(own::peer_nets(&p.public_key, &allowed_ips(&p.allowed_ips), p.persistent_keepalive.as_deref()))
}

/// Начало ответа NDMS на снятие пира, которого нет: `7471107`, `Command::Root`, в скобках дальше — кто и
/// откуда (стенд KN-1810, NDMS 5.2.2). Фраза общая: так же отвергнут негодный ключ, но ключи проверены записью.
const NO_PEER: &str = "no input";

/// Снимаемого пира в записи нет: снесли в веб-морде либо снял прошлый, прерванный шаг. Это не отказ:
/// остальное в батче `cmds` NDMS применил. Любой другой отказ — в силе.
pub(super) fn tolerate_gone(op: &Op<'_>, r: Result<Vec<Value>, WriteError>, cmds: &[Value]) -> Result<Vec<Value>, WriteError> {
    let removal = |c: &Value| c["interface"].as_object().into_iter().flatten().any(|(_, v)| v["wireguard"]["peer"][0]["no"] == true);
    match r {
        Err(WriteError::Batch { mut failures, results }) => {
            let all = failures.len();
            failures.retain(|(n, m)| !(m.starts_with(NO_PEER) && cmds.get(*n).is_some_and(removal)));
            if failures.len() < all {
                crate::log::warn(format_args!("туннель {}: снимаемого пира в записи уже нет", op.id));
            }
            if failures.is_empty() { Ok(results) } else { Err(WriteError::Batch { failures, results }) }
        }
        r => r,
    }
}

/// `peer no` пирам записи, кроме `keep`: остаток прерванной или невозвращённой смены ключа. Спрашивается
/// конфигурация NDMS, а не устройство: у лежащей записи его нет.
pub(super) async fn strays(op: &Op<'_>, own: &OwnedIface, keep: &[&str]) -> Result<Vec<Value>, Reason> {
    let keys = op.w.ndms.peer_keys(&own.iface().id).await.map_err(|e| Reason::Ndms(e.to_string()))?;
    Ok(keys.iter().filter(|k| !keep.contains(&k.as_str())).map(|k| own.peer(own::peer_no(k))).collect())
}

/// Прежний пир: новый адрес сервера и путь к нему.
pub(super) fn aim(own: &OwnedIface, key: &str, ep: SocketAddr, via: Option<&str>) -> Vec<Value> {
    vec![own.peer(own::peer_endpoint(key, &ndms_endpoint(ep))), own.peer(own::peer_connect(key, via, None))]
}

/// Конец постановки пира после батча (`applied` — он принят): ждать адрес в ядре, отдать сети и
/// keepalive, IPv6 — `wg set` последним. Сети — и при отказе батча: он мог примениться частью, а пир
/// без сетей оставлять нельзя. `nets: None` — пир прежний, сети при нём.
pub(super) async fn settle(op: &mut Op<'_>, own: &OwnedIface, dev: &str, t: &Tunnel, ep: SocketAddr, nets: Option<Value>, applied: bool) -> Result<(), Reason> {
    if applied && (nets.is_some() || ep.is_ipv6()) {
        await_address(op, own, t, ep).await;
    }
    if let Some(nets) = nets {
        op.batch(&[nets], None).await?;
    }
    if applied && ep.is_ipv6() {
        wg_endpoint(op, dev, &t.peer().public_key, ep).await?;
    }
    Ok(())
}

/// Предел ожидания адреса пира и пауза между чтениями. На стенде адрес вставал через 0,2–0,6 с, а
/// под нагрузкой на RCI после `up` — через 2,8–3 с: с пределом 2 с `wg set` затирался, 2 из 3.
/// Пауза — не больше 20 чтений за предел: каждое стоит NDMS как весь список.
pub(super) const PEER_ADDRESS_WAIT: Duration = Duration::from_secs(5);
pub(super) const PEER_ADDRESS_PAUSE: Duration = Duration::from_millis(250);

/// Ждёт, пока NDMS отдаст ядру роутера адрес пира, посланный батчем: на батч он отвечает раньше,
/// ставит пиру `0.0.0.0`, а адрес пишет потом, из другого потока. До этого рукопожатие уходит в
/// никуда, следующее — через 5 с, а IPv6-адрес от `wg set` эта запись затирает. Стенд (KN-1810, NDMS
/// 5.2.2), сети и keepalive вторым запросом: с ожиданием рукопожатие за 0,2 с, 16 из 16; без него —
/// 5 с в 3–7 случаях из 12, с `wg set` и без.
/// Это ожидание ответа роутера внутри шага, с пределом, — не опрос. Не дождались — шаг идёт
/// дальше: адрес IPv4 NDMS всё равно поставит, рукопожатие лишь запоздает; затёртый IPv6 вернёт
/// страж (`v6_guard`) по хуку. Адреса нет (например, лежит WAN) — чтения идут до предела или до
/// «Выключить»: намерение новее записи `t` шага.
async fn await_address(op: &Op<'_>, own: &OwnedIface, t: &Tunnel, ep: SocketAddr) {
    let key = &t.peer().public_key;
    let same_intent = || op.w.store.get().tunnels.get(op.id).is_some_and(|n| n.intent_rev() == t.intent_rev());
    let want = if ep.is_ipv4() { ep.ip() } else { placeholder().ip() };
    let ready = async {
        while same_intent() && op.w.ndms.peer_remote(&own.iface().id, key).await? != Some(want) {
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

/// IPv6-endpoint — в ядро по имени `nwgN` (B12): NDMS его не принимает. Звать последним: новые
/// `allow-ips`, новое значение keepalive и `connect` с другой привязкой заново пишут пиру адрес из
/// NDMS, то есть заглушку; то же значение и та же привязка — нет. Запись — до ответа на команду,
/// позже её нет: `wg set` сразу после ответа держится, 9 из 9, после смены привязки — 5 из 5 (стенд
/// KN-1810, NDMS 5.2.2).
pub(super) async fn wg_endpoint(op: &Op<'_>, k: &str, key: &str, ep: SocketAddr) -> Result<(), Reason> {
    let cmd = Cmd { program: WG, args: ["set", k, "peer", key, "endpoint", &ep.to_string()].map(str::to_owned).to_vec(), stdin: None };
    op.run(&cmd).await.map(drop).map_err(kernel::kernel)
}

/// Адрес для NDMS (B12): IPv4 — как есть; IPv6 NDMS не принимает (ни импорт, ни команды
/// пира) — заглушка, настоящий ставит `wg set` в ядро.
fn ndms_endpoint(ep: SocketAddr) -> String {
    if ep.is_ipv4() { ep.to_string() } else { conf::NDMS_ENDPOINT_PLACEHOLDER.to_owned() }
}

pub(super) fn placeholder() -> SocketAddr {
    // Инвариант: константа — литерал `ip:port`.
    conf::NDMS_ENDPOINT_PLACEHOLDER.parse().expect("заглушка — ip:port")
}

/// `connect` пира по привязке записи: `Iface` — через него, `Auto` — через WAN, который назвало ядро (`auto`): сама
/// прошивка выбрала бы и туннель, чей маршрут накрыл адрес сервера (B54), `Tunnel` — через запись родителя (B18).
/// Записи у родителя нет — отказ, а не «через любой»: трафик ушёл бы мимо родителя. Пира за реле не ведёт никто (B36).
pub(super) fn via_of(d: &CoreData, t: &Tunnel, auto: Option<&str>) -> Result<Option<String>, Reason> {
    match t.wan() {
        WanRef::Auto => Ok(auto.filter(|_| t.names_wan()).map(str::to_owned)),
        WanRef::Iface(v) => Ok(Some(v.clone())),
        WanRef::Tunnel(p) => {
            let l = d.tunnels.get(p).and_then(Tunnel::link).ok_or(Reason::ParentGone)?;
            Ok(Some(l.ndms().to_owned()))
        }
    }
}

/// nativewg через туннель с адресом сервера IPv6. После перерыва у родителя прошивка ставит пиру свой адрес, а его в
/// NDMS нет — заглушка (B12), и сказать нам об этом нечему.
pub(super) fn v6_via_tunnel(t: &Tunnel, ep: SocketAddr) -> bool {
    ep.is_ipv6() && t.backend() == Backend::NativeWg && matches!(t.wan(), WanRef::Tunnel(_))
}

/// Адрес, на который ставится пир записи `t`, — до любой команды.
pub(super) async fn server(w: &World, t: &Tunnel) -> Result<SocketAddr, Reason> {
    let ep = route::resolve_endpoint(&*w.dns, &t.peer_endpoint()).await.map_err(Reason::Dns)?;
    if v6_via_tunnel(t, ep) { Err(Reason::Unsupported(record::V6_VIA_TUNNEL.into())) } else { Ok(ep) }
}

/// `allow-ips` NDMS: IPv4 — маска точками (стенд 5.02.C.2); IPv6 — длиной префикса, как в
/// 2.x (на стенде не снималось). Пусто — весь трафик, как `AllowedIPs` в `.conf`.
pub(super) fn allowed_ips(list: &[String]) -> Vec<(String, String)> {
    if list.is_empty() {
        return vec![("0.0.0.0".into(), "0.0.0.0".into()), ("::".into(), "0".into())];
    }
    list.iter().filter_map(|a| ndms_net(a)).collect()
}

/// Префикс `адрес/длина` в форме `allow-ips` NDMS.
pub(super) fn ndms_net(prefix: &str) -> Option<(String, String)> {
    match kernel::v4(prefix) {
        Some((ip, mask)) => Some((ip.to_string(), mask.to_string())),
        None => prefix.split_once('/').map(|(ip, p)| (ip.to_owned(), p.to_owned())),
    }
}
