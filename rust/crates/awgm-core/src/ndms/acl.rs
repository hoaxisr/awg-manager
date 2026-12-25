//! Строки списков доступа NDMS. Опасно: снятие с `index` прошивка понимает как снос ВСЕГО списка
//! вместе с правилами пользователя (стенд KN-1810, 5.02.C.2) — `index` отсюда не уходит, список
//! целиком не снимается никогда.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::{AclPair, AclSet, labeled, owner_of};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::facade::{GuestError, Ndms, guest_rci, guest_write};
use super::transport::RciError;
use super::write::{self, WriteError, tolerate_none};
use crate::grant::{Granted, NdmsWrite};
use crate::log;

/// Пар в наборе `PUT /ndms/interfaces/{id}/acl`.
const ACL_MAX: usize = 64;

/// У tcp и udp — один порт назначения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleProto {
    Ip,
    Tcp(NonZeroU16),
    Udp(NonZeroU16),
}

impl RuleProto {
    fn parts(self) -> (&'static str, Option<NonZeroU16>) {
        match self {
            RuleProto::Ip => ("ip", None),
            RuleProto::Tcp(p) => ("tcp", Some(p)),
            RuleProto::Udp(p) => ("udp", Some(p)),
        }
    }
}

/// Сеть в форме NDMS — адрес и маска; бит узла в адресе нет.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4Net {
    addr: Ipv4Addr,
    mask: Ipv4Addr,
}

impl Ipv4Net {
    pub const ANY: Ipv4Net = Ipv4Net { addr: Ipv4Addr::UNSPECIFIED, mask: Ipv4Addr::UNSPECIFIED };

    /// `None` — маска с дырами или в адресе есть биты узла.
    pub fn new(addr: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Net> {
        let m = mask.to_bits();
        (m.leading_ones() == m.count_ones() && addr.to_bits() & !m == 0).then_some(Ipv4Net { addr, mask })
    }

    /// `10.8.0.0/24`; биты узла не отбрасываются — отказ.
    fn from_cidr(s: &str) -> Result<Ipv4Net, String> {
        let bad = || format!("{s:?}: нужна IPv4-сеть вида 10.8.0.0/24 (IPv6 не поддерживается)");
        let (a, len) = s.split_once('/').ok_or_else(bad)?;
        let addr: Ipv4Addr = a.parse().map_err(|_| bad())?;
        // Только цифры без ведущего нуля: `u32::from_str` принял бы `+24` и `024`.
        let plain = !len.is_empty() && len.bytes().all(|b| b.is_ascii_digit()) && (len == "0" || !len.starts_with('0'));
        let len: u32 = len.parse().ok().filter(|n| plain && *n <= 32).ok_or_else(bad)?;
        let mask = Ipv4Addr::from_bits(u32::MAX.checked_shl(32 - len).unwrap_or(0));
        Ipv4Net::new(addr, mask)
            .ok_or_else(|| format!("{s:?}: в адресе есть биты узла, нужна сеть {}/{len}", Ipv4Addr::from_bits(addr.to_bits() & mask.to_bits())))
    }

    fn cidr(self) -> String {
        format!("{}/{}", self.addr, self.mask.to_bits().count_ones())
    }
}

/// Разрешающая строка списка.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub proto: RuleProto,
    pub src: Ipv4Net,
    pub dst: Ipv4Net,
    pub description: String,
}

impl Rule {
    /// То же правило для NDMS: описание он при сравнении не смотрит.
    pub fn same(&self, o: &Rule) -> bool {
        (self.proto, self.src, self.dst) == (o.proto, o.src, o.dst)
    }
}

/// Метки описаний — одного владельца и об одном и том же; текст вокруг метки человек мог поправить.
pub fn same_owner(a: &str, b: &str) -> bool {
    owner_of(a).is_some_and(|o| owner_of(b) == Some(o))
}

/// Строка из `show/rc/access-list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Known(Rule),
    /// Не наша форма (`deny`, порт источника, диапазон…): ставить и снимать такую ядро не умеет.
    Other { description: String },
}

impl Line {
    pub fn description(&self) -> &str {
        match self {
            Line::Known(r) => &r.description,
            Line::Other { description } => description,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Added {
    /// Строка с нашей меткой в списке — новая или стоявшая.
    Own,
    /// Такое же правило уже есть у пользователя (B7а): снимать его нельзя.
    Foreign,
    /// Правило не действует, и довести его ядро не может; почему — в тексте.
    NotOpen(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    Gone,
    AlreadyAbsent,
    /// Строка с нашей меткой стоит, но правило в ней изменил человек: осталась.
    Edited,
}

fn line(acl: &str, r: &Rule) -> Map<String, Value> {
    let mut o = Map::new();
    let mut put = |k: &str, v: &str| o.insert(k.to_owned(), v.into());
    put("acl", acl);
    put("action", "permit");
    let (proto, port) = r.proto.parts();
    put("protocol", proto);
    put("source", &r.src.addr.to_string());
    put("source-mask", &r.src.mask.to_string());
    put("destination", &r.dst.addr.to_string());
    put("destination-mask", &r.dst.mask.to_string());
    if let Some(p) = port {
        put("dst-port-operator", "eq");
        put("destination-port", &p.to_string());
    }
    o
}

pub fn permit(acl: &str, r: &Rule) -> Value {
    let mut o = line(acl, r);
    o.insert("description".to_owned(), r.description.as_str().into());
    json!({"access-list": [o]})
}

/// Снятие одной строки: те же поля и `no`; ни `index`, ни описания.
pub fn remove(acl: &str, r: &Rule) -> Value {
    let mut o = line(acl, r);
    o.insert("no".to_owned(), true.into());
    json!({"access-list": [o]})
}

fn bind(iface: &str, acl: &str) -> Value {
    json!({"parse": format!("interface {iface} ip access-group {acl} in")})
}

/// `show/rc/access-list`: плоский массив строк всех списков, порядок — как у роутера. Пустой
/// объект — списков нет. Свойство списка (`auto-delete`) — не строка.
pub fn parse(rc: &Value) -> Result<Vec<(String, Line)>, String> {
    let lines = match rc {
        Value::Array(a) => a.as_slice(),
        Value::Object(o) if o.is_empty() => &[],
        _ => return Err("списки доступа: не массив".to_owned()),
    };
    lines
        .iter()
        .filter(|v| v.as_object().is_none_or(|o| !(o.contains_key("acl") && o.keys().all(|k| k == "acl" || k == "auto-delete"))))
        .map(|v| {
            let o = v.as_object().ok_or("строка списка доступа: не объект")?;
            let acl = o.get("acl").and_then(Value::as_str).ok_or("строка списка доступа без имени списка")?;
            let description = o.get("description").and_then(Value::as_str).unwrap_or_default().to_owned();
            let line = match rule(o, &description) {
                Some(r) => Line::Known(r),
                None => Line::Other { description },
            };
            Ok((acl.to_owned(), line))
        })
        .collect()
}

/// Правило целиком понятно: каждое поле известно и разобрано; иначе `None` — снятие по
/// угаданным полям попало бы в чужую строку.
fn rule(o: &Map<String, Value>, description: &str) -> Option<Rule> {
    const KNOWN: [&str; 11] = [
        "acl", "index", "action", "protocol", "source", "source-mask", "destination", "destination-mask",
        "dst-port-operator", "destination-port", "description",
    ];
    if o.keys().any(|k| !KNOWN.contains(&k.as_str())) {
        return None;
    }
    let s = |k: &str| o.get(k).and_then(Value::as_str);
    let net = |a: &str, m: &str| Ipv4Net::new(s(a)?.parse().ok()?, s(m)?.parse().ok()?);
    let port = match (s("dst-port-operator"), o.get("destination-port")) {
        (None, None) => None,
        (Some("eq"), Some(p)) => Some(p.as_str()?.parse().ok()?),
        _ => return None,
    };
    let proto = match (s("protocol")?, port) {
        ("ip", None) => RuleProto::Ip,
        ("tcp", Some(p)) => RuleProto::Tcp(p),
        ("udp", Some(p)) => RuleProto::Udp(p),
        _ => return None,
    };
    if s("action") != Some("permit") {
        return None;
    }
    Some(Rule {
        proto,
        src: net("source", "source-mask")?,
        dst: net("destination", "destination-mask")?,
        description: description.to_owned(),
    })
}

/// Список, в который пишет веб-интерфейс роутера, пока к интерфейсу на вход не привязан другой.
fn default_list(iface: &str) -> String {
    format!("_WEBADMIN_{iface}")
}

/// Привязки интерфейса `iface` по его настройкам `i`: (список, на вход ли).
fn bound_groups(iface: &str, i: &Value) -> Result<Vec<(String, bool)>, String> {
    let groups = match i.pointer("/ip/access-group") {
        None => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(format!("{iface}: ip.access-group — не массив")),
    };
    let mut out = Vec::new();
    for g in groups {
        match (g["acl"].as_str(), g["direction"].as_str()) {
            (Some(acl), Some("in")) => out.push((acl.to_owned(), true)),
            (Some(acl), Some("out")) => out.push((acl.to_owned(), false)),
            _ => return Err(format!("{iface}: привязка списка доступа не разобрана")),
        }
    }
    Ok(out)
}

fn duplicate(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("a duplicate was found")
}

fn no_rule(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("no rule found to delete")
}

/// Списки доступа и их привязки, прочитанные разом. Свои правки `acl_add` вносит и сюда: на все
/// правила — одно чтение.
pub struct Lists {
    pub lines: Vec<(String, Line)>,
    bound: BTreeMap<String, Result<Vec<(String, bool)>, String>>,
}

impl Lists {
    /// Списки, привязанные к `iface` на вход, по порядку: в первый пишет и веб-интерфейс роутера.
    /// Интерфейса в настройках нет — отказ: привязка по имени создала бы его.
    pub fn bound_in(&self, iface: &str) -> Result<Vec<String>, String> {
        match self.bound.get(iface) {
            Some(b) => b.as_ref().map(|b| b.iter().filter(|(_, i)| *i).map(|(a, _)| a.clone()).collect()).map_err(Clone::clone),
            None => Err(format!("интерфейса {iface:?} нет в настройках роутера")),
        }
    }
}

/// Правки одного списка вызывающий ведёт по очереди: между чтением и записью замка нет.
impl Ndms {
    /// Строки всех списков доступа, свежим чтением.
    pub async fn acl_lines(&self) -> Result<Vec<(String, Line)>, RciError> {
        self.rc("show/rc/access-list", parse).await
    }

    /// Настройки интерфейсов — всем деревом: имя вроде `GigabitEthernet0/Vlan2` в путь не
    /// кладётся, а чтение отсутствующего оставило бы E в журнале роутера.
    pub async fn acl_lists(&self) -> Result<Lists, RciError> {
        let bound = self.rc("show/rc/interface/", |v| {
            let o = v.as_object().ok_or("настройки интерфейсов: не объект")?;
            Ok(o.iter().map(|(id, i)| (id.clone(), bound_groups(id, i))).collect())
        });
        Ok(Lists { bound: bound.await?, lines: self.acl_lines().await? })
    }

    async fn rc<T>(&self, path: &str, f: impl FnOnce(&Value) -> Result<T, String>) -> Result<T, RciError> {
        let v = self.rci.get(path).await?;
        f(&v).map_err(|msg| RciError::Body { op: format!("GET /rci/{path}"), msg })
    }

    /// Строка в списке, привязанном к `iface` на вход; такого нет — `_WEBADMIN_<iface>`, и он
    /// привязывается после строки. Повтор после обрыва доводит начатое: стоящую строку второй раз
    /// не ставит (NDMS отказал бы с E в журнале), недостающую привязку добавляет. Отвязанный список
    /// с чужими строками не привязывается: они начали бы действовать.
    pub async fn acl_add(&self, iface: &str, r: &Rule, seen: &mut Lists) -> Result<Added, WriteError> {
        let bound = seen.bound_in(iface).map_err(|msg| RciError::Body { op: format!("привязка списка к {iface}"), msg })?.first().cloned();
        let acl = bound.clone().unwrap_or_else(|| default_list(iface));
        if bound.is_none() && seen.lines.iter().any(|(a, l)| *a == acl && owner_of(l.description()).is_none()) {
            return Ok(Added::NotOpen(format!("список {acl} не привязан к интерфейсу {iface}, и в нём есть чужие правила")));
        }
        let mut own = standing(&seen.lines, &acl, r);
        if own.is_none() {
            // Терпимый отказ — единственный `status: error`, доходящий сюда как `Ok`.
            own = if write::status_errors(&self.write(&permit(&acl, r), duplicate).await?).is_empty() {
                seen.lines.push((acl.clone(), Line::Known(r.clone())));
                Some(true)
            } else {
                seen.lines = self.acl_lines().await?;
                standing(&seen.lines, &acl, r)
            };
        }
        let Some(own) = own else {
            return Ok(Added::NotOpen(format!("в списке {acl} такое правило уже есть, но выключено или изменено")));
        };
        if bound.is_none() {
            self.write(&bind(iface, &acl), tolerate_none).await?;
            seen.bound.insert(iface.to_owned(), Ok(vec![(acl, true)]));
        }
        Ok(if own { Added::Own } else { Added::Foreign })
    }

    /// Снимает строку `r` модуля `by` из `acl`. Команда уходит, только если по свежему чтению строка
    /// стоит с той же меткой и тем же правилом: изменённая — уже человека.
    pub async fn acl_remove(&self, by: &ModuleName, acl: &str, r: &Rule) -> Result<Taken, WriteError> {
        if owner_of(&r.description).is_none_or(|(m, _)| m != *by) {
            return Ok(Taken::AlreadyAbsent);
        }
        let lines = self.acl_lines().await?;
        let ours = || lines.iter().filter(|(a, l)| a == acl && same_owner(l.description(), &r.description)).map(|(_, l)| l);
        let is_same = |l: &Line| matches!(l, Line::Known(x) if x.same(r));
        let mut out = Taken::AlreadyAbsent;
        if ours().any(is_same) {
            let v = self.write(&remove(acl, r), no_rule).await?;
            if write::status_errors(&v).is_empty() {
                out = Taken::Gone;
            }
        }
        Ok(if ours().any(|l| !is_same(l)) { Taken::Edited } else { out })
    }
}

pub(crate) const EDITED: &str = "правило изменили в веб-интерфейсе роутера";

/// Набор пар: каждая — IPv4 CIDR, повторы — один раз, не больше `ACL_MAX`.
fn parse_set(pairs: &[AclPair]) -> Result<Vec<(Ipv4Net, Ipv4Net)>, String> {
    if pairs.len() > ACL_MAX {
        return Err(format!("permit: {} пар, не больше {ACL_MAX}", pairs.len()));
    }
    let mut out = Vec::new();
    for (i, p) in pairs.iter().enumerate() {
        let pair = (Ipv4Net::from_cidr(&p.from).map_err(|e| format!("permit[{i}].from: {e}"))?, Ipv4Net::from_cidr(&p.to).map_err(|e| format!("permit[{i}].to: {e}"))?);
        if !out.contains(&pair) {
            out.push(pair);
        }
    }
    Ok(out)
}

/// Первые `n` байт SHA-256 в hex. Хеш стабилен: метка живёт на роутере дольше версии ядра.
fn hash_hex(data: &str, n: usize) -> String {
    Sha256::digest(data).iter().take(n).map(|b| format!("{b:02x}")).collect()
}

fn iface_part(iface: &str) -> String {
    hash_hex(iface, 4)
}

fn pair_part(src: Ipv4Net, dst: Ipv4Net) -> String {
    hash_hex(&format!("{}\0{}", src.cidr(), dst.cidr()), 8)
}

/// Id метки строки интерфейса: `acl-<хеш интерфейса>-<хеш пары>`, 29 знаков из 32 (адреса не помещаются).
/// Интерфейс нужен, чтобы два интерфейса с общим списком не снимали строки друг друга; пара — чтобы
/// узнать строку, у которой человек поменял адреса.
fn acl_id(iface: &str, src: Ipv4Net, dst: Ipv4Net) -> OwnId {
    format!("acl-{}-{}", iface_part(iface), pair_part(src, dst)).parse().expect("29 знаков в пределе")
}

/// (хеш интерфейса, хеш пары) из id метки; `None` — id не нашей формы.
fn acl_parts(own: &OwnId) -> Option<(&str, &str)> {
    own.as_str().strip_prefix("acl-")?.split_once('-')
}

/// Строка цела: `ip`, и адреса в ней те, из которых посчитана метка.
fn acl_intact(own: &OwnId, r: &Rule) -> bool {
    r.proto == RuleProto::Ip && acl_parts(own).is_some_and(|(_, p)| p == pair_part(r.src, r.dst))
}

/// Метка ACL интерфейса, а правило под ней изменили: строка человека, ядро её не снимает.
pub fn acl_edited(own: &OwnId, r: &Rule) -> bool {
    acl_parts(own).is_some() && !acl_intact(own, r)
}

fn acl_rule(module: &ModuleName, iface: &str, src: Ipv4Net, dst: Ipv4Net) -> Rule {
    let description = labeled(&format!("{module}: доступ"), module, &acl_id(iface, src, dst)).expect("имя модуля и метка короче предела");
    Rule { proto: RuleProto::Ip, src, dst, description }
}

/// ACL своего интерфейса: те же строки с меткой, но без своего хранения — набор присылает модуль.
impl Ndms {
    /// `PUT /ndms/interfaces/{id}/acl`. Под замком создания: между проверкой «интерфейс есть» и
    /// командой его не должны снять — привязка списка создала бы интерфейс заново. Сначала
    /// добавление, потом снятие лишнего; отказ при добавлении снятия не допускает. Строку, которую
    /// человек изменил, не трогаем, второй не ставим и в ответ не включаем.
    pub async fn set_acl(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, iface: &str, set: &AclSet) -> Result<AclSet, GuestError> {
        let want = parse_set(&set.permit).map_err(GuestError::Invalid)?;
        let _flight = self.creation_flight().await;
        let map = self.ifaces.confirm_all().await.map_err(guest_rci)?;
        match map.get(iface) {
            None => return Err(GuestError::Unknown(format!("интерфейс не известен роутеру: список доступа на него не поставить ({iface})"))),
            Some(i) if owner_of(&i.description).is_none_or(|(m, _)| m != *module) => return Err(GuestError::NotOwned),
            Some(_) => {}
        }
        let mut seen = self.acl_lists().await.map_err(guest_rci)?;
        let ins = seen.bound_in(iface).map_err(|msg| guest_rci(RciError::Body { op: format!("привязка списка к {iface}"), msg }))?;
        let unbound = ins.is_empty();
        let list = ins.first().cloned().unwrap_or_else(|| default_list(iface));
        // Правка человека ищется там, где она действует: в списках на входе интерфейса и в целевом.
        let scope: Vec<String> = ins.into_iter().chain([list.clone()]).collect();
        let edited = |lines: &[(String, Line)], r: &Rule| lines.iter().any(|(a, l)| scope.contains(a) && same_owner(l.description(), &r.description) && !matches!(l, Line::Known(x) if x.same(r)));
        let rules: Vec<Rule> = want.iter().map(|&(s, d)| acl_rule(module, iface, s, d)).collect();
        // Проверки ниже — только перед постановкой строки или привязкой: пустой и снимающий набор
        // проходит, иначе модуль не отозвал бы свои разрешения из списка, ставшего общим.
        let writes = !want.is_empty() && (unbound || rules.iter().any(|r| !edited(&seen.lines, r) && standing(&seen.lines, &list, r).is_none()));
        if writes {
            // Чужой интерфейс с тем же списком (в любую сторону) получил бы наши разрешения.
            for (id, b) in &seen.bound {
                if id.as_str() == iface || map.get(id.as_str()).is_some_and(|i| owner_of(&i.description).is_some_and(|(m, _)| m == *module)) {
                    continue;
                }
                let b = b.as_ref().map_err(|msg| guest_rci(RciError::Body { op: format!("привязка списка к {id}"), msg: msg.clone() }))?;
                if b.iter().any(|(a, _)| *a == list) {
                    return Err(GuestError::SharedList(format!("список {list} привязан и к интерфейсу {id}, который модулю не принадлежит: правка списка изменила бы и его")));
                }
            }
            // Правила в свежем непривязанном списке начали бы действовать, как только его привяжут.
            if unbound && seen.lines.iter().any(|(a, l)| *a == list && owner_of(l.description()).is_none_or(|(m, _)| m != *module)) {
                return Err(GuestError::Rejected(vec![(0, format!("список {list} не привязан к интерфейсу {iface}, и в нём есть чужие правила"))]));
            }
        }
        let mut placed = Vec::new();
        for (i, (r, (s, d))) in rules.iter().zip(&want).enumerate() {
            // Своя метка на другом правиле — правка человека: W пишет `acl_drop`.
            if edited(&seen.lines, r) {
                continue;
            }
            let pair = format!("{} → {}", s.cidr(), d.cidr());
            match self.acl_add(iface, r, &mut seen).await.map_err(guest_write)? {
                Added::Own => {}
                Added::Foreign => log::warn(format_args!("модуль {module}: {iface}: {pair}: такое правило уже есть без нашей метки, оставлено")),
                Added::NotOpen(why) => return Err(GuestError::Rejected(vec![(i, format!("{pair}: {why}"))])),
            }
            placed.push(AclPair { from: s.cidr(), to: d.cidr() });
        }
        self.acl_drop(module, iface, &seen.lines, &list, &rules).await.map_err(guest_write)?;
        Ok(AclSet { permit: placed })
    }

    /// Строки снятого интерфейса, которые прошивка оставила: иначе новый интерфейс с тем же id
    /// получил бы их вместе с привязкой.
    pub(super) async fn acl_leftovers(&self, module: &ModuleName, iface: &str) -> Result<(), WriteError> {
        let lines = self.acl_lines().await?;
        self.acl_drop(module, iface, &lines, "", &[]).await
    }

    /// Строки интерфейса с нашей меткой: целые снимает по одной, кроме тех, что есть среди `keep` в
    /// списке `list`; изменённые человеком оставляет с W. Только по одной: ни `index`, ни списка
    /// целиком (на роутере так уходит и правило SSH владельца).
    async fn acl_drop(&self, module: &ModuleName, iface: &str, lines: &[(String, Line)], list: &str, keep: &[Rule]) -> Result<(), WriteError> {
        let mine = iface_part(iface);
        for (acl, l) in lines {
            let Some((m, own)) = owner_of(l.description()) else { continue };
            if m != *module || acl_parts(&own).is_none_or(|(i, _)| i != mine) {
                continue;
            }
            if let Line::Known(r) = l
                && acl_intact(&own, r)
            {
                if acl == list && keep.iter().any(|k| k.same(r)) {
                    continue;
                }
                if self.acl_remove(module, acl, r).await? != Taken::Edited {
                    continue;
                }
            }
            log::warn(format_args!("модуль {module}: {iface}: {EDITED}, строка в списке {acl} оставлена"));
        }
        Ok(())
    }
}

/// Такое же правило в списке `acl`: `Some(true)` — с нашей меткой, `Some(false)` — чужое.
fn standing(lines: &[(String, Line)], acl: &str, r: &Rule) -> Option<bool> {
    lines.iter().find_map(|(a, l)| match l {
        Line::Known(x) if a == acl && x.same(r) => Some(same_owner(&x.description, &r.description)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::facade::{self, NdmsConfig};
    use crate::ndms::hooks::SpoolLock;
    use crate::ndms::transport::RciConfig;
    use crate::testutil::{FakeNdms, Reply, Spool, TmpDir};
    use std::sync::Arc;

    const DESC: &str = "hello: порт 2053 [awgm:hello/port-tcp-2053]";
    /// Привязок у PPPoE0 нет, список в другую сторону — не наш случай.
    const RC_FREE: &str = r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"OUT","direction":"out"}]}},"Bridge0":{}}"#;
    const RC_BOUND: &str = r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"OUT","direction":"out"},{"acl":"USER","direction":"in"},{"acl":"_WEBADMIN_PPPoE0","direction":"in"}]}}}"#;
    /// Форма ответа — стенд KN-1810, 5.02.C.2: правила пользователя (второе — с портом источника,
    /// третье — без порта), свойство списка.
    const LINES: &str = r#"[
        {"acl":"USER","auto-delete":true},
        {"acl":"USER","index":"b1","action":"permit","protocol":"tcp","source":"203.0.113.5","source-mask":"255.255.255.255","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"22","description":"ssh"},
        {"acl":"USER","index":"b0","action":"permit","protocol":"tcp","source":"203.0.113.5","source-mask":"255.255.255.255","destination":"0.0.0.0","destination-mask":"0.0.0.0","description":"home-ssh"},
        {"acl":"USER","index":"b2","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","src-port-operator":"eq","source-port":"2053"}
    ]"#;
    const OURS: &str = r#"[{"acl":"_WEBADMIN_PPPoE0","index":"b3","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"2053","description":"hello: порт 2053 [awgm:hello/port-tcp-2053]"}]"#;
    /// То же правило, поставленное человеком.
    const THEIRS: &str = r#"[{"acl":"_WEBADMIN_PPPoE0","index":"b3","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"2053","description":"mine"}]"#;

    fn port(n: u16) -> Rule {
        Rule { proto: RuleProto::Tcp(NonZeroU16::new(n).unwrap()), src: Ipv4Net::ANY, dst: Ipv4Net::ANY, description: DESC.into() }
    }

    /// Тело постановки порта 2053 — дословно из описания поведения.
    fn permit_body(acl: &str) -> Value {
        json!({"access-list": [{"acl": acl, "action": "permit", "protocol": "tcp", "source": "0.0.0.0", "source-mask": "0.0.0.0",
            "destination": "0.0.0.0", "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": "2053", "description": DESC}]})
    }

    fn remove_body(acl: &str) -> Value {
        json!({"access-list": [{"no": true, "acl": acl, "action": "permit", "protocol": "tcp", "source": "0.0.0.0", "source-mask": "0.0.0.0",
            "destination": "0.0.0.0", "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": "2053"}]})
    }

    fn bind_body() -> Value {
        json!({"parse": "interface PPPoE0 ip access-group _WEBADMIN_PPPoE0 in"})
    }

    struct Chan {
        f: FakeNdms,
        n: Ndms,
        _d: (TmpDir, Spool),
    }

    async fn chan(rc: &'static str, lines: &'static str) -> Chan {
        let f = FakeNdms::start("{}").await;
        let (d, sp) = (TmpDir::new("acl"), Spool::new());
        let n = facade::connect(NdmsConfig {
            rci: RciConfig { addr: f.addr(), ..RciConfig::router() },
            bus_socket: d.join("no-bus.sock"),
            spool: Arc::new(SpoolLock::take(sp.dir().to_owned()).unwrap()),
            ndm_dir: d.join("ndm"),
            sysfs: d.join("sysfs"),
            uptime: || None,
        });
        let c = Chan { f, n, _d: (d, sp) };
        c.answer(rc, lines);
        c
    }

    impl Chan {
        /// Что роутер отвечает на чтения; правила записи сняты, принятые запросы забыты.
        fn answer(&self, rc: &'static str, lines: &'static str) {
            self.f.clear_rules();
            self.f.clear();
            self.f.get_rule("/rci/show/rc/interface/", Reply::Raw(rc));
            self.f.get_rule("/rci/show/rc/access-list", Reply::Raw(lines));
            // Команды фейк сверяет со своими строками.
            self.f.acl(|l, _| *l = serde_json::from_str(lines).unwrap_or_default());
        }

        /// Порт 2053 на PPPoE0 по свежему чтению.
        async fn add(&self) -> Result<Added, WriteError> {
            let mut seen = self.n.acl_lists().await?;
            self.n.acl_add("PPPoE0", &port(2053), &mut seen).await
        }

        async fn bound(&self, iface: &str) -> Result<Vec<String>, String> {
            self.n.acl_lists().await.unwrap().bound_in(iface)
        }

        /// Команды записи по порядку, без сохранения настроек.
        fn sent(&self) -> Vec<Value> {
            self.f.posts().into_iter().filter(|p| !awgm_devkit::is_save(p)).collect()
        }
    }

    // Мутации: `index` или `description` в `remove`; порт числом; `eq` не ставится → красный.
    #[test]
    fn acl_bodies_exact() {
        assert_eq!(permit("X", &port(2053)), permit_body("X"));
        assert_eq!(remove("X", &port(2053)), remove_body("X"));
        let net = |a: &str, m: &str| Ipv4Net::new(a.parse().unwrap(), m.parse().unwrap()).unwrap();
        let r = Rule {
            proto: RuleProto::Ip,
            src: net("10.8.0.0", "255.255.255.0"),
            dst: net("192.168.1.0", "255.255.255.0"),
            description: "d".into(),
        };
        assert_eq!(
            permit("Y", &r),
            json!({"access-list": [{"acl": "Y", "action": "permit", "protocol": "ip", "source": "10.8.0.0", "source-mask": "255.255.255.0",
                "destination": "192.168.1.0", "destination-mask": "255.255.255.0", "description": "d"}]})
        );
    }

    // Мутации: без проверки непрерывности маски / битов узла → красный.
    #[test]
    fn acl_net_canonical_only() {
        let net = |a: &str, m: &str| Ipv4Net::new(a.parse().unwrap(), m.parse().unwrap());
        assert_eq!(net("0.0.0.0", "0.0.0.0"), Some(Ipv4Net::ANY));
        assert!(net("10.8.0.0", "255.255.255.0").is_some() && net("10.8.0.1", "255.255.255.255").is_some());
        assert_eq!(net("10.8.0.1", "255.255.255.0"), None);
        assert_eq!(net("10.0.0.0", "255.0.255.0"), None);
    }

    // Мутации: `deny`, порт источника или лишний ключ считаются понятными; чужая строка
    // выбрасывается; список без массива — «пусто» → красный.
    #[test]
    fn acl_parse_keeps_foreign_lines() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        let ssh = Rule {
            src: Ipv4Net::new("203.0.113.5".parse().unwrap(), "255.255.255.255".parse().unwrap()).unwrap(),
            description: "ssh".into(),
            ..port(22)
        };
        let other = |d: &str| Line::Other { description: d.into() };
        assert_eq!(parse(&v(LINES)).unwrap(), [("USER".to_owned(), Line::Known(ssh)), ("USER".to_owned(), other("home-ssh")), ("USER".to_owned(), other(""))]);
        assert_eq!(parse(&v(OURS)).unwrap(), [("_WEBADMIN_PPPoE0".to_owned(), Line::Known(port(2053)))]);
        for (k, x) in [
            ("action", json!("deny")),
            ("protocol", json!("icmp")),
            ("dst-port-operator", json!("lt")),
            ("destination-port", json!("0")),
            ("source-mask", json!("0.0.0.255")),
            ("schedule", json!("night")),
            ("auto-delete", json!(true)),
        ] {
            let mut l = v(OURS);
            l[0][k] = x;
            let got = parse(&l).unwrap();
            assert_eq!(got, [("_WEBADMIN_PPPoE0".to_owned(), other(DESC))], "{k}");
            assert_eq!(got[0].1.description(), DESC);
        }
        assert_eq!(parse(&json!({})).unwrap(), []);
        for bad in [json!({"acl": "X"}), json!("x"), json!(null), json!(["x"]), json!([{"index": "b1"}])] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }

    // Мутации: обратный порядок; без проверки направления; нет интерфейса или форма
    // незнакома — «не привязан» → красный.
    #[tokio::test]
    async fn acl_bound_in_inbound_in_order() {
        let c = chan(RC_BOUND, "[]").await;
        assert_eq!(c.bound("PPPoE0").await.unwrap(), ["USER", "_WEBADMIN_PPPoE0"]);
        assert!(c.bound("PPPoE1").await.unwrap_err().contains("PPPoE1"));
        c.answer(RC_FREE, "[]");
        assert_eq!(c.bound("PPPoE0").await.unwrap(), Vec::<String>::new());
        assert_eq!(c.bound("Bridge0").await.unwrap(), Vec::<String>::new());
        for bad in [r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"X"}]}}}"#, r#"{"PPPoE0":{"ip":{"access-group":{"acl":"X"}}}}"#] {
            c.answer(bad, "[]");
            assert!(c.bound("PPPoE0").await.is_err(), "{bad}");
        }
    }

    // Несколько правил — одно чтение: второе видит строку и привязку первого. Мутации: строка или привязка
    // в прочитанное не вносится → лишняя команда, красный.
    #[tokio::test]
    async fn acl_add_many_by_one_read() {
        let c = chan(RC_FREE, "{}").await;
        let mut seen = c.n.acl_lists().await.unwrap();
        for _ in 0..2 {
            assert_eq!(c.n.acl_add("PPPoE0", &port(2053), &mut seen).await.unwrap(), Added::Own);
        }
        assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0"), bind_body()]);
        assert_eq!(c.f.gets("/rci/show/rc/access-list"), 1);
    }

    // B3. Мутации: привязка до строки; имя списка не `_WEBADMIN_`; без привязки → красный.
    #[tokio::test]
    async fn acl_add_without_bound_list_line_then_binding() {
        let c = chan(RC_FREE, "{}").await;
        assert_eq!(c.add().await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0"), bind_body()]);
    }

    // B3, Review Focus 1: список пользователя — первый. Мутации: всегда `_WEBADMIN_`; привязка и
    // у привязанного → красный.
    #[tokio::test]
    async fn acl_add_into_users_first_list() {
        let c = chan(RC_BOUND, LINES).await;
        assert_eq!(c.add().await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [permit_body("USER")]);
    }

    /// Одна строка в `USER` с этими полями поверх нашей.
    fn line(patch: Value) -> &'static str {
        let mut v = serde_json::from_str::<Value>(OURS).unwrap();
        v[0]["acl"] = json!("USER");
        v[0].as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        v.to_string().leak()
    }

    // B7а. Мутации: чужое — `Own`; без сверки со стоящими → красный.
    #[tokio::test]
    async fn acl_add_standing_foreign_not_doubled() {
        let c = chan(RC_BOUND, line(json!({"description": "mine"}))).await;
        assert_eq!(c.add().await.unwrap(), Added::Foreign);
        // Человек поправил только текст — строка наша.
        c.answer(RC_BOUND, line(json!({"description": "vpn [awgm:hello/port-tcp-2053]"})));
        assert_eq!(c.add().await.unwrap(), Added::Own);
        // Метка о другом порту или другого модуля — не наша.
        for d in ["[awgm:hello/port-tcp-2054]", "[awgm:other/port-tcp-2053]"] {
            c.answer(RC_BOUND, line(json!({"description": d})));
            assert_eq!(c.add().await.unwrap(), Added::Foreign, "{d}");
        }
        assert_eq!(c.sent(), Vec::<Value>::new());
    }

    // Дубликат сам по себе не говорит, что порт открыт: строка может быть выключена. Мутации: дубликат —
    // `Foreign` или `Own` без чтения; дубликат — отказ → красный.
    #[tokio::test]
    async fn acl_add_duplicate_is_read_again() {
        const DUP: Reply = Reply::Status("Network::Acl: A duplicate was found for the rule being set.");
        let c = chan(RC_BOUND, line(json!({"disable": true}))).await;
        c.f.rule("access-list", DUP);
        let Added::NotOpen(why) = c.add().await.unwrap() else { panic!() };
        assert!(why.contains("USER"), "{why}");
        assert_eq!(c.sent(), [permit_body("USER")]);
        // Гонка: строка встала между чтением и командой.
        for (patch, want) in [(json!({}), Added::Own), (json!({"description": "mine"}), Added::Foreign)] {
            c.answer(RC_BOUND, LINES);
            c.f.rule("access-list", DUP);
            let (f, now) = (c.f.clone(), line(patch));
            let late = tokio::spawn(async move {
                f.wait_reqs(|r| r.iter().any(|q| q.method == "POST")).await;
                f.clear_rules();
                f.get_rule("/rci/show/rc/access-list", Reply::Raw(now));
            });
            // Ответ на команду выбран до того, как задача проснётся: рантайм однопоточный.
            assert_eq!(c.add().await.unwrap(), want);
            late.await.unwrap();
        }
    }

    // Отвязанный `_WEBADMIN_`: чужие правила в нём не должны начать действовать. Мутации: привязка без
    // сверки; строки другого списка — тоже повод отказать → красный.
    #[tokio::test]
    async fn acl_add_never_binds_foreign_lines() {
        let two = format!("[{},{}]", &OURS[1..OURS.len() - 1], &THEIRS[1..THEIRS.len() - 1].replace("2053", "22"));
        for lines in [THEIRS, two.leak()] {
            let c = chan(RC_FREE, lines).await;
            let Added::NotOpen(why) = c.add().await.unwrap() else { panic!() };
            assert!(why.contains("_WEBADMIN_PPPoE0 не привязан"), "{why}");
            assert_eq!(c.sent(), Vec::<Value>::new());
        }
        let c = chan(RC_FREE, LINES).await;
        assert_eq!(c.add().await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0"), bind_body()]);
    }

    // Похожее правило пользователя порт не открывает. Мутации: `same` без `src`, без `dst`, без протокола
    // → красный.
    #[tokio::test]
    async fn acl_add_narrower_line_is_not_ours() {
        let c = chan(RC_BOUND, "[]").await;
        for patch in [
            json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}),
            json!({"destination": "203.0.113.5", "destination-mask": "255.255.255.255"}),
            json!({"protocol": "udp"}),
            json!({"destination-port": "2054"}),
        ] {
            c.answer(RC_BOUND, line(patch.clone()));
            assert_eq!(c.add().await.unwrap(), Added::Own, "{patch}");
            assert_eq!(c.sent(), [permit_body("USER")], "{patch}");
        }
    }

    // Review Focus 4: строка легла, ответ потерян. Повтор — без второй строки, с привязкой.
    // Мутации: без сверки со стоящими; строка в другом списке считается стоящей → красный.
    #[tokio::test]
    async fn acl_add_after_lost_reply_finishes() {
        let c = chan(RC_FREE, "[]").await;
        c.f.rule("access-list", Reply::Transport);
        assert!(matches!(c.add().await, Err(WriteError::Transport(_))));
        assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0")], "привязка без строки");
        c.answer(RC_FREE, OURS);
        assert_eq!(c.add().await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [bind_body()]);
        c.answer(RC_BOUND, OURS);
        assert_eq!(c.add().await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [permit_body("USER")]);
    }

    // Мутации: отказ NDMS терпится; чтение, которое не разобрано, — «пусто» → красный.
    #[tokio::test]
    async fn acl_add_refusals_stop() {
        let c = chan(RC_FREE, "[]").await;
        c.f.rule("access-list", Reply::Status("boom"));
        assert!(matches!(c.add().await, Err(WriteError::Status { .. })));
        assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0")]);
        for (rc, lines) in [("{}", "[]"), (RC_FREE, r#""x""#)] {
            c.answer(rc, lines);
            assert!(c.add().await.is_err());
            assert_eq!(c.sent(), Vec::<Value>::new(), "{rc} {lines}");
        }
    }

    fn m(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    // Мутации: `index` в снятии; снятие без чтения; без проверки, чья метка у `r`; без сверки метки
    // строки; без сверки имени списка; любой отказ — «уже снято» → красный.
    #[tokio::test]
    async fn acl_remove_only_own_line() {
        let c = chan(RC_FREE, OURS).await;
        let hello = m("hello");
        assert_eq!(c.n.acl_remove(&hello, "_WEBADMIN_PPPoE0", &port(2053)).await.unwrap(), Taken::Gone);
        assert_eq!(c.sent(), [remove_body("_WEBADMIN_PPPoE0")]);
        // Гонка: сняли между чтением и командой.
        c.f.rule("access-list", Reply::Status("no rule found to delete."));
        assert_eq!(c.n.acl_remove(&hello, "_WEBADMIN_PPPoE0", &port(2053)).await.unwrap(), Taken::AlreadyAbsent);
        c.answer(RC_FREE, OURS);
        c.f.rule("access-list", Reply::Status("boom"));
        assert!(matches!(c.n.acl_remove(&hello, "_WEBADMIN_PPPoE0", &port(2053)).await, Err(WriteError::Status { .. })));

        let unlabeled = Rule { description: "mine".into(), ..port(2053) };
        for (lines, by, acl, r) in [
            ("[]", "hello", "_WEBADMIN_PPPoE0", port(2053)),
            (OURS, "hello", "USER", port(2053)),
            (OURS, "other", "_WEBADMIN_PPPoE0", port(2053)),
            (THEIRS, "hello", "_WEBADMIN_PPPoE0", port(2053)),
            (THEIRS, "hello", "_WEBADMIN_PPPoE0", unlabeled),
            (line(json!({"description": "[awgm:other/port-tcp-2053]"})), "hello", "USER", port(2053)),
        ] {
            c.answer(RC_FREE, lines);
            assert_eq!(c.n.acl_remove(&m(by), acl, &r).await.unwrap(), Taken::AlreadyAbsent, "{lines} {by} {acl} {r:?}");
            assert_eq!(c.sent(), Vec::<Value>::new(), "{lines} {by} {acl} {r:?}");
        }
    }

    // Текст описания поправлен — строка наша, снимается; изменено правило — остаётся, и это видно.
    // Мутации: сверка всего описания; изменённая — `AlreadyAbsent`; снимать и изменённую → красный.
    #[tokio::test]
    async fn acl_remove_by_label_edited_stays() {
        let c = chan(RC_BOUND, line(json!({"description": "vpn [awgm:hello/port-tcp-2053]"}))).await;
        assert_eq!(c.n.acl_remove(&m("hello"), "USER", &port(2053)).await.unwrap(), Taken::Gone);
        assert_eq!(c.sent(), [remove_body("USER")]);
        for patch in [json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}), json!({"disable": true})] {
            c.answer(RC_BOUND, line(patch.clone()));
            assert_eq!(c.n.acl_remove(&m("hello"), "USER", &port(2053)).await.unwrap(), Taken::Edited, "{patch}");
            assert_eq!(c.sent(), Vec::<Value>::new(), "{patch}");
        }
    }
}
