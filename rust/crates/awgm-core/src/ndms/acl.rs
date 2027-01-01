//! Строки списков доступа NDMS. Опасно: снятие с `index` прошивка понимает как снос ВСЕГО списка
//! вместе с правилами пользователя (стенд KN-1810, 5.02.C.2) — `index` отсюда не уходит, список
//! целиком не снимается никогда.

mod dir;
mod set;

use dir::Dir;

pub(crate) use set::EDITED;
pub use set::{acl_edited, acl_on};

use awgm_proto::error::ErrorBody;
use awgm_proto::ports::PortReason;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use awgm_proto::name::ModuleName;
use awgm_proto::ndms::owner_of;
use serde_json::{Map, Value, json};

use super::facade::Ndms;
use super::transport::RciError;
use super::write::{self, WriteError, tolerate_none};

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
    NotOpen(ErrorBody),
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

fn bind(iface: &str, acl: &str, dir: Dir) -> Value {
    json!({"parse": format!("interface {iface} ip access-group {acl} {}", dir.word())})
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
    /// Списки, названные прошивкой отдельной записью (пустой или со свойством); `true` — с `auto-delete`.
    heads: BTreeMap<String, bool>,
}

impl Lists {
    /// Списки, привязанные к `iface` на вход, по порядку: в первый пишет и веб-интерфейс роутера.
    /// Интерфейса в настройках нет — отказ: привязка по имени создала бы его.
    pub fn bound_in(&self, iface: &str) -> Result<Vec<String>, String> {
        self.bound_to(iface, Dir::In)
    }

    fn bound_to(&self, iface: &str, dir: Dir) -> Result<Vec<String>, String> {
        match self.bound.get(iface) {
            Some(b) => b.as_ref().map(|b| b.iter().filter(|(_, i)| *i == (dir == Dir::In)).map(|(a, _)| a.clone()).collect()).map_err(Clone::clone),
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
        let bound = bound.await?;
        let (lines, heads) = self.acl_read().await?;
        Ok(Lists { bound, lines, heads })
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
        self.acl_add_to(iface, r, seen, Dir::In).await
    }

    /// [`Ndms::acl_add`] в обе стороны. На выход список всегда свой, `AWGM_<iface>`, и после привязки получает
    /// `auto-delete`: без него он пережил бы интерфейс.
    async fn acl_add_to(&self, iface: &str, r: &Rule, seen: &mut Lists, dir: Dir) -> Result<Added, WriteError> {
        let ins = seen.bound_to(iface, dir).map_err(|msg| RciError::Body { op: format!("привязка списка к {iface}"), msg })?;
        let (acl, bound) = match dir {
            Dir::In => (ins.first().cloned().unwrap_or_else(|| default_list(iface)), !ins.is_empty()),
            Dir::Out => {
                let own = dir::out_list(iface);
                let bound = ins.contains(&own);
                (own, bound)
            }
        };
        if !bound && seen.lines.iter().any(|(a, l)| *a == acl && owner_of(l.description()).is_none()) {
            let why = ErrorBody::new(PortReason::ListUnbound, format!("список {acl} не привязан к интерфейсу {iface}, и в нём есть чужие правила"));
            return Ok(Added::NotOpen(why.with_details(json!({ "list": acl, "wan": iface }))));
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
            let why = ErrorBody::new(PortReason::RuleDisabled, format!("в списке {acl} такое правило уже есть, но выключено или изменено"));
            return Ok(Added::NotOpen(why.with_details(json!({ "list": acl }))));
        };
        if !bound {
            self.write(&bind(iface, &acl, dir), tolerate_none).await?;
            if let Some(Ok(b)) = seen.bound.get_mut(iface) {
                b.push((acl.clone(), dir == Dir::In));
            }
        }
        if dir == Dir::Out {
            self.acl_auto_delete(&acl, seen).await?;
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

/// Такое же правило в списке `acl`: `Some(true)` — с нашей меткой, `Some(false)` — чужое.
fn standing(lines: &[(String, Line)], acl: &str, r: &Rule) -> Option<bool> {
    lines.iter().find_map(|(a, l)| match l {
        Line::Known(x) if a == acl && x.same(r) => Some(same_owner(&x.description, &r.description)),
        _ => None,
    })
}

#[cfg(test)]
mod tests;
