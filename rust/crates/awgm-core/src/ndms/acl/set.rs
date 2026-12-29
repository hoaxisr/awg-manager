//! ACL своего интерфейса: набор пар `PUT /ndms/interfaces/{id}/acl`, метки строк и снятие лишних.

use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::{AclPair, AclSet, labeled, owner_of};
use sha2::{Digest, Sha256};

use super::{Added, Ipv4Net, Line, Rule, RuleProto, Taken, default_list, same_owner, standing};
use crate::grant::{Granted, NdmsWrite};
use crate::log;
use crate::ndms::facade::{GuestError, Ndms, guest_rci, guest_write};
use crate::ndms::transport::RciError;
use crate::ndms::write::WriteError;

/// Пар в наборе `PUT /ndms/interfaces/{id}/acl`.
const ACL_MAX: usize = 64;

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
                Added::NotOpen(why) => return Err(GuestError::Rejected(vec![(i, format!("{pair}: {}", why.message))])),
            }
            placed.push(AclPair { from: s.cidr(), to: d.cidr() });
        }
        self.acl_drop(module, iface, &seen.lines, &list, &rules).await.map_err(guest_write)?;
        Ok(AclSet { permit: placed })
    }

    /// Строки снятого интерфейса, которые прошивка оставила: иначе новый интерфейс с тем же id
    /// получил бы их вместе с привязкой.
    pub(in crate::ndms) async fn acl_leftovers(&self, module: &ModuleName, iface: &str) -> Result<(), WriteError> {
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
