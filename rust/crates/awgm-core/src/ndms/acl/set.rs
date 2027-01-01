//! ACL своего интерфейса: набор пар `PUT /ndms/interfaces/{id}/acl` (на вход и на выход), метки строк и снятие лишних.

use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::{ACL_MAX, AclPair, AclSet, labeled, owner_of};
use sha2::{Digest, Sha256};

use super::dir::{Dir, out_list};
use super::{Added, Ipv4Net, Line, Lists, Rule, RuleProto, Taken, default_list, same_owner, standing};
use crate::grant::{Granted, NdmsWrite};
use crate::log;
use crate::ndms::facade::{GuestError, Ndms, guest_rci, guest_write};
use crate::ndms::transport::RciError;
use crate::ndms::write::WriteError;

pub(crate) const EDITED: &str = "правило изменили в веб-интерфейсе роутера";

/// Набор пар: каждая — IPv4 CIDR, повторы — один раз, не больше `ACL_MAX`.
fn parse_set(field: &str, pairs: &[AclPair]) -> Result<Vec<(Ipv4Net, Ipv4Net)>, String> {
    if pairs.len() > ACL_MAX {
        return Err(format!("{field}: {} пар, не больше {ACL_MAX}", pairs.len()));
    }
    let mut out = Vec::new();
    for (i, p) in pairs.iter().enumerate() {
        let pair = (Ipv4Net::from_cidr(&p.from).map_err(|e| format!("{field}[{i}].from: {e}"))?, Ipv4Net::from_cidr(&p.to).map_err(|e| format!("{field}[{i}].to: {e}"))?);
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

/// Id метки строки интерфейса: `acl-<хеш интерфейса>-<хеш пары>` (на выход — `aco-`), 29 знаков из 32 (адреса не
/// помещаются).
/// Интерфейс нужен, чтобы два интерфейса с общим списком не снимали строки друг друга; пара — чтобы
/// узнать строку, у которой человек поменял адреса.
fn acl_id(dir: Dir, iface: &str, src: Ipv4Net, dst: Ipv4Net) -> OwnId {
    format!("{}-{}-{}", dir.tag(), iface_part(iface), pair_part(src, dst)).parse().expect("29 знаков в пределе")
}

/// (хеш интерфейса, хеш пары) из id метки; `None` — id не нашей формы.
fn acl_parts(own: &OwnId) -> Option<(&str, &str)> {
    let (tag, rest) = own.as_str().split_once('-')?;
    [Dir::In, Dir::Out].iter().any(|d| d.tag() == tag).then(|| rest.split_once('-'))?
}

/// Метка — строки доступа интерфейса `iface`.
pub fn acl_on(own: &OwnId, iface: &str) -> bool {
    acl_parts(own).is_some_and(|(i, _)| i == iface_part(iface))
}

/// Строка цела: `ip`, и адреса в ней те, из которых посчитана метка.
fn acl_intact(own: &OwnId, r: &Rule) -> bool {
    r.proto == RuleProto::Ip && acl_parts(own).is_some_and(|(_, p)| p == pair_part(r.src, r.dst))
}

/// Метка ACL интерфейса, а правило под ней изменили: строка человека, ядро её не снимает.
pub fn acl_edited(own: &OwnId, r: &Rule) -> bool {
    acl_parts(own).is_some() && !acl_intact(own, r)
}

fn acl_rule(dir: Dir, module: &ModuleName, iface: &str, src: Ipv4Net, dst: Ipv4Net) -> Rule {
    let description = labeled(&format!("{module}: доступ"), module, &acl_id(dir, iface, src, dst)).expect("имя модуля и метка короче предела");
    Rule { proto: RuleProto::Ip, src, dst, description }
}

/// Одно направление набора: что поставить и в какой список.
struct Side {
    dir: Dir,
    list: String,
    /// Где действует правка человека: списки этого направления и целевой.
    scope: Vec<String>,
    want: Vec<(Ipv4Net, Ipv4Net)>,
    rules: Vec<Rule>,
}

impl Side {
    fn edited(&self, lines: &[(String, Line)], r: &Rule) -> bool {
        lines.iter().any(|(a, l)| self.scope.contains(a) && same_owner(l.description(), &r.description) && !matches!(l, Line::Known(x) if x.same(r)))
    }

    /// Всё, что может отказать, — до первой команды.
    fn new(dir: Dir, module: &ModuleName, iface: &str, ours: &dyn Fn(&str) -> bool, seen: &Lists, want: Vec<(Ipv4Net, Ipv4Net)>) -> Result<Side, GuestError> {
        let bound = seen.bound_to(iface, dir).map_err(|msg| guest_rci(RciError::Body { op: format!("привязка списка к {iface}"), msg }))?;
        let (list, scope, unbound) = match dir {
            Dir::In => {
                let list = bound.first().cloned().unwrap_or_else(|| default_list(iface));
                (list.clone(), bound.iter().cloned().chain([list]).collect(), bound.is_empty())
            }
            Dir::Out => (out_list(iface), vec![out_list(iface)], !bound.contains(&out_list(iface))),
        };
        let rules: Vec<Rule> = want.iter().map(|&(s, d)| acl_rule(dir, module, iface, s, d)).collect();
        let side = Side { dir, list, scope, want, rules };
        // Проверки ниже — только перед постановкой строки или привязкой: пустой и снимающий набор
        // проходит, иначе модуль не отозвал бы свои разрешения из списка, ставшего общим.
        let writes = !side.want.is_empty() && (unbound || side.rules.iter().any(|r| !side.edited(&seen.lines, r) && standing(&seen.lines, &side.list, r).is_none()));
        if !writes {
            return Ok(side);
        }
        let list = &side.list;
        // Чужой интерфейс с тем же списком (в любую сторону) получил бы наши разрешения.
        for (id, b) in &seen.bound {
            if id.as_str() == iface || ours(id) {
                continue;
            }
            let b = b.as_ref().map_err(|msg| guest_rci(RciError::Body { op: format!("привязка списка к {id}"), msg: msg.clone() }))?;
            if b.iter().any(|(a, _)| a == list) {
                return Err(GuestError::SharedList(format!("список {list} привязан и к интерфейсу {id}, который модулю не принадлежит: правка списка изменила бы и его")));
            }
        }
        // Правила в свежем непривязанном списке начали бы действовать, как только его привяжут.
        if unbound && seen.lines.iter().any(|(a, l)| a == list && owner_of(l.description()).is_none_or(|(m, _)| m != *module)) {
            return Err(GuestError::Rejected(vec![(0, format!("список {list} не привязан к интерфейсу {iface}, и в нём есть чужие правила"))]));
        }
        Ok(side)
    }
}

/// ACL своего интерфейса: те же строки с меткой, но без своего хранения — набор присылает модуль.
impl Ndms {
    /// `PUT /ndms/interfaces/{id}/acl`. Под замком создания: между проверкой «интерфейс есть» и
    /// командой его не должны снять — привязка списка создала бы интерфейс заново. Сначала
    /// добавление (вход, выход), потом снятие лишнего; отказ при добавлении снятия не допускает.
    /// Строку, которую человек изменил, не трогаем, второй не ставим и в ответ не включаем.
    pub async fn set_acl(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, iface: &str, set: &AclSet) -> Result<AclSet, GuestError> {
        let want = parse_set("permit", &set.permit).map_err(GuestError::Invalid)?;
        let want_out = parse_set("permitOut", &set.permit_out).map_err(GuestError::Invalid)?;
        let _flight = self.creation_flight().await;
        let map = self.ifaces.confirm_all().await.map_err(guest_rci)?;
        let ours = |id: &str| map.get(id).is_some_and(|i| self.owner(i).is_some_and(|(m, _)| m == *module));
        match map.get(iface) {
            None => return Err(GuestError::Unknown(format!("интерфейс не известен роутеру: список доступа на него не поставить ({iface})"))),
            Some(_) if !ours(iface) => return Err(GuestError::NotOwned),
            Some(_) => {}
        }
        let mut seen = self.acl_lists().await.map_err(guest_rci)?;
        let sides = [Side::new(Dir::In, module, iface, &ours, &seen, want)?, Side::new(Dir::Out, module, iface, &ours, &seen, want_out)?];
        let mut placed = [Vec::new(), Vec::new()];
        for (side, placed) in sides.iter().zip(&mut placed) {
            for (i, (r, (s, d))) in side.rules.iter().zip(&side.want).enumerate() {
                // Своя метка на другом правиле — правка человека: W пишет `acl_drop`.
                if side.edited(&seen.lines, r) {
                    continue;
                }
                let pair = format!("{} → {}", s.cidr(), d.cidr());
                match self.acl_add_to(iface, r, &mut seen, side.dir).await.map_err(guest_write)? {
                    Added::Own => {}
                    Added::Foreign => log::warn(format_args!("модуль {module}: {iface}: {pair}: такое правило уже есть без нашей метки, оставлено")),
                    Added::NotOpen(why) => return Err(GuestError::Rejected(vec![(i, format!("{pair}: {}", why.message))])),
                }
                placed.push(AclPair { from: s.cidr(), to: d.cidr() });
            }
        }
        for side in &sides {
            self.acl_drop(side.dir, module, iface, &seen.lines, &side.list, &side.rules).await.map_err(guest_write)?;
        }
        if sides[1].want.is_empty() {
            self.acl_out_close(module, iface, &seen).await.map_err(guest_write)?;
        }
        let [permit, permit_out] = placed;
        Ok(AclSet { permit, permit_out })
    }

    /// Снять со стоящего интерфейса все строки модуля и его список на выход, отвязав; чужое остаётся.
    pub(in crate::ndms) async fn acl_close(&self, module: &ModuleName, iface: &str) -> Result<(), WriteError> {
        let seen = self.acl_lists().await?;
        for dir in [Dir::In, Dir::Out] {
            self.acl_drop(dir, module, iface, &seen.lines, "", &[]).await?;
        }
        self.acl_out_close(module, iface, &seen).await
    }

    /// Свой список на выход, в котором строк больше не будет; `seen` — чтение до снятия строк.
    async fn acl_out_close(&self, module: &ModuleName, iface: &str, seen: &Lists) -> Result<(), WriteError> {
        let out = out_list(iface);
        let bound = seen.bound_to(iface, Dir::Out).is_ok_and(|b| b.contains(&out));
        if bound || seen.heads.contains_key(&out) || seen.lines.iter().any(|(a, _)| *a == out) {
            self.acl_out_clear(module, iface, bound).await?;
        }
        Ok(())
    }

    /// Строки и свой список на выход снятого интерфейса, которые прошивка оставила: иначе новый интерфейс с тем
    /// же id получил бы их вместе с привязкой.
    pub(in crate::ndms) async fn acl_leftovers(&self, module: &ModuleName, iface: &str) -> Result<(), WriteError> {
        let lines = self.acl_lines().await?;
        self.acl_drop(Dir::In, module, iface, &lines, "", &[]).await?;
        self.acl_out_leftovers(module, iface).await
    }

    /// Только выход: строки на вход при удалении модуля снимает `ports.purge` по метке, а список на выход без
    /// этого мог бы остаться пустым.
    pub(in crate::ndms) async fn acl_out_leftovers(&self, module: &ModuleName, iface: &str) -> Result<(), WriteError> {
        let lines = self.acl_lines().await?;
        self.acl_drop(Dir::Out, module, iface, &lines, "", &[]).await?;
        self.acl_out_clear(module, iface, false).await
    }

    /// Строки интерфейса с нашей меткой этого направления: целые снимает по одной, кроме тех, что есть среди
    /// `keep` в списке `list`; изменённые человеком оставляет с W. Только по одной: ни `index`, ни списка
    /// целиком (на роутере так уходит и правило SSH владельца).
    async fn acl_drop(&self, dir: Dir, module: &ModuleName, iface: &str, lines: &[(String, Line)], list: &str, keep: &[Rule]) -> Result<(), WriteError> {
        for (acl, l) in lines {
            let Some((m, own)) = owner_of(l.description()) else { continue };
            if m != *module || !own.as_str().starts_with(dir.tag()) || !acl_on(&own, iface) {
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
