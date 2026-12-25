//! Порты модулей на WAN (право `ports`): заявка живёт в `core.json`, порт открывают строки списков
//! доступа роутера — на каждом выходе в интернет своя. Потеря связи и смена текущего WAN их не трогают.
//! Поводы сверить строки — старт ядра, новый WAN, запуск модуля и `PUT`; событий о правке списков у
//! прошивки нет, поэтому показ состояния тоже читает роутер, но ничего в нём не меняет.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use awgm_proto::events::{CoreEvent, ModuleState};
use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::{labeled, owner_of};
use awgm_proto::ports::{PortState, PortView, Proto};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use super::Modules;
use super::install::unremoved;
use crate::bus::{Bus, Event};
use crate::data::CoreData;
use crate::grant::{self, Granted};
use crate::log;
use crate::ndms::acl::{Added, EDITED, Ipv4Net, Line, Lists, Rule, RuleProto, Taken, acl_edited, same_owner};
use crate::ndms::facade::{GuestError, Ndms, Unremoved, guest_rci, guest_write};
use crate::ndms::write::{WriteError, escape};
use crate::store::{Changed, StoreHandle};
use crate::sys::listen;
use crate::tunnel::wan::Wans;

const NO_WAN: &str = "нет подключения к интернету";
const UNCHECKED: &str = "правило ещё не проверено";
const LISTENING: &str = "порт слушает другой процесс";
const GONE: &str = "правила больше нет в настройках роутера";
const CLOSED: &str = "порт закрыли в панели";

/// Ключ инвалидации панели.
pub const RESOURCE: &str = "ports";

/// Ключ заявки; в `core.json` — `"tcp/2053"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PortKey {
    pub proto: Proto,
    pub port: NonZeroU16,
}

impl fmt::Display for PortKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.proto.as_str(), self.port)
    }
}

impl FromStr for PortKey {
    type Err = String;

    fn from_str(s: &str) -> Result<PortKey, String> {
        let key = s.split_once('/').and_then(|(proto, port)| {
            let proto = [Proto::Tcp, Proto::Udp].into_iter().find(|p| p.as_str() == proto)?;
            Some(PortKey { proto, port: port.parse().ok()? })
        });
        // Одна запись на порт: `tcp/02053` — не второй ключ.
        key.filter(|k| k.to_string() == s).ok_or_else(|| format!("порт {s:?}: нужно tcp/<порт> или udp/<порт>"))
    }
}

impl Serialize for PortKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PortKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<PortKey, D::Error> {
        String::deserialize(d)?.parse().map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortClaim {
    pub module: ModuleName,
    /// WAN, где ядро видело порт открытым: правила там больше нет — убрали не мы.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub on: BTreeSet<String>,
    /// WAN, где правило убрали или изменили: сами туда его не ставим.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub closed: BTreeSet<String>,
    /// Порт закрыл человек в панели: ни на какой WAN сами его не ставим.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Порт заявил другой модуль.
    Held(ModuleName),
    /// Порт слушает процесс не этого модуля: заявка открыла бы наружу чужую службу.
    Listening,
    /// Роутер не ответил или отказал: строки могли остаться, заявка на месте.
    Ndms(GuestError),
    Internal(String),
}

#[derive(Clone)]
pub struct Ports(Arc<Inner>);

struct Inner {
    store: StoreHandle<CoreData>,
    bus: Bus,
    ndms: Ndms,
    modules: Modules,
    /// `/proc`.
    proc: PathBuf,
    /// Выходы в интернет (`Tunnels::wans`).
    wans: watch::Receiver<Wans>,
    /// Последнее состояние заявок; под замком — и правки списков, и запись `core.json`.
    st: Mutex<BTreeMap<PortKey, Now>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Now {
    state: PortState,
    reason: Option<String>,
}

impl Now {
    fn new(state: PortState, reason: &str) -> Now {
        Now { state, reason: Some(reason.to_owned()) }
    }

    /// Заявка, до которой ещё не дошли.
    fn unknown() -> Now {
        Now::new(PortState::NotApplied, NO_WAN)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    /// Только посмотреть: в роутере ничего не меняется.
    Look,
    /// Довести: поставить строку там, где её ещё не было.
    Keep,
    /// То же и вернуть удалённое (`PUT`).
    Again,
}

/// Что стоит в роутере: одно чтение на все заявки. Отказ чтения — текстом; без WAN не читается.
struct Seen {
    wans: Wans,
    lists: Option<Result<Lists, String>>,
}

/// Итог по одной заявке.
struct Step {
    claim: PortClaim,
    /// `None` — состояние прежнее: судить не по чему.
    now: Option<Now>,
    /// Отказ роутера в журнале уже есть (`warn_rejected`).
    told: bool,
}

fn own_id(k: PortKey) -> OwnId {
    format!("port-{}-{}", k.proto.as_str(), k.port).parse().expect("буквы, цифры и дефис, короче 32")
}

/// Обратное к `own_id`; `None` — метка не порта.
fn port_of(own: &OwnId) -> Option<PortKey> {
    own.as_str().strip_prefix("port-")?.replacen('-', "/", 1).parse().ok()
}

fn rule(module: &ModuleName, k: PortKey) -> Rule {
    Rule {
        proto: match k.proto {
            Proto::Tcp => RuleProto::Tcp(k.port),
            Proto::Udp => RuleProto::Udp(k.port),
        },
        src: Ipv4Net::ANY,
        dst: Ipv4Net::ANY,
        description: labeled(&format!("{module}: порт {}", k.port), module, &own_id(k)).expect("имя модуля и порт короче предела"),
    }
}

impl Ports {
    pub fn new(store: StoreHandle<CoreData>, bus: Bus, ndms: Ndms, modules: Modules, proc: PathBuf, wans: watch::Receiver<Wans>) -> Ports {
        Ports(Arc::new(Inner { store, bus, ndms, modules, proc, wans, st: Mutex::default() }))
    }

    /// Задача сверки: сразу, на каждой смене WAN и на запуске модуля с заявками — порт мог занять
    /// чужой процесс или, наоборот, освободить. Бросать можно в любой момент: сделанное видно по
    /// строкам роутера. `read` — каталог модулей прочитан: заявки модулей, которых в нём нет, снимаются
    /// (и тех, у кого нет права: его могло забрать обновление).
    pub fn start(&self, read: bool) -> JoinHandle<()> {
        let (p, mut wans, mut tap) = (self.clone(), self.0.wans.clone(), self.0.bus.tap());
        tokio::spawn(async move {
            let mut swept = false;
            loop {
                wans.borrow_and_update();
                swept = swept || p.sweep_all().await;
                if read {
                    p.forget_barred().await;
                }
                p.converge(None).await;
                loop {
                    tokio::select! {
                        r = wans.changed() => if r.is_err() { return } else { break },
                        e = tap.recv() => match e.as_deref() {
                            Some(Event::Core(CoreEvent::ModuleChanged { name, state: ModuleState::Running })) => {
                                if read {
                                    p.forget_barred().await;
                                }
                                p.converge(Some(name)).await;
                            }
                            Some(_) => {}
                            None => return,
                        },
                    }
                }
            }
        })
    }

    /// Строки без заявок, есть заявки или нет: удалённая последней иначе не нашлась бы — без заявок
    /// сверка роутер не читает. `false` — не вышло: повторит смена WAN.
    async fn sweep_all(&self) -> bool {
        let _st = self.0.st.lock().await;
        match self.0.ndms.acl_lines().await {
            Ok(mut lines) => self.0.sweep(&mut lines, true).await,
            Err(e) => {
                log::warn(format_args!("порты модулей: правила роутера не прочитаны: {}", escape(&e.to_string())));
                false
            }
        }
    }

    /// Привести строки роутера к заявкам; `Some` — только этого модуля. Не вышло — `not_applied`,
    /// доведёт следующий повод.
    async fn converge(&self, of: Option<&ModuleName>) {
        self.0.settle_all(Act::Keep, of, &mut *self.0.st.lock().await).await;
    }

    /// Заявки модулей, которых уже нет (удаление прошло с `force` мимо отказа роутера) или у которых
    /// нет права. Не вышло — `W`, повторит следующий повод; панель такую заявку показывает и снимает.
    async fn forget_barred(&self) {
        let mut st = self.0.st.lock().await;
        let gone: BTreeSet<ModuleName> = self.0.store.get().ports.values().map(|c| c.module.clone()).filter(|m| self.0.barred(m)).collect();
        for name in gone {
            match self.0.purge(&mut st, Some(&name)).await {
                Ok(()) => log::warn(format_args!("модуль {name} не установлен или без права ports: его порты закрыты")),
                Err(left) => log::warn(format_args!("модуль {name} не установлен или без права ports, его порты не закрыты: {}", escape(&unremoved(left).message))),
            }
        }
    }

    /// `PUT /ports/{proto}/{port}`. `Ok` — заявка сохранена, открыт ли порт — в состоянии.
    pub async fn claim(&self, _g: &Granted<grant::Ports>, name: &ModuleName, key: PortKey) -> Result<PortView, Refusal> {
        let (i, name) = (self.0.clone(), name.clone());
        detached(async move { i.claim(name, key).await }).await
    }

    /// `DELETE /ports/{proto}/{port}`; заявки нет или она чужая — успех.
    pub async fn release(&self, _g: &Granted<grant::Ports>, name: &ModuleName, key: PortKey) -> Result<(), Refusal> {
        let (i, name) = (self.0.clone(), name.clone());
        detached(async move { i.withdraw(&mut *i.st.lock().await, &name, |k| k == key).await }).await
    }

    /// Снять все заявки модуля со строками: сброс. Модуль работает — ничего не делает: в сбросе ему
    /// откажут, а порты ему нужны.
    pub async fn forget(&self, name: &ModuleName) -> Result<(), Refusal> {
        let (i, name) = (self.0.clone(), name.clone());
        detached(async move {
            let mut st = i.st.lock().await;
            if i.modules.pid(name.as_str()).is_some() { Ok(()) } else { i.withdraw(&mut st, &name, |_| true).await }
        })
        .await
    }

    /// Снять всё, что узнаётся по метке модуля, и его заявки: удаление. Без имени — любого модуля
    /// (`cleanup`).
    pub async fn purge(&self, of: Option<&ModuleName>) -> Result<(), Vec<Unremoved>> {
        let (i, of) = (self.0.clone(), of.cloned());
        let r = tokio::spawn(async move { i.purge(&mut *i.st.lock().await, of.as_ref()).await }).await;
        r.unwrap_or_else(|e| Err(vec![Unremoved { id: None, why: GuestError::Internal(e.to_string()) }]))
    }

    /// Модуль удаляют мимо отказа роутера: оставшиеся заявки — закрыты. Модулю, поставленному под тем
    /// же именем, порт не достанется, а строку снимет сверка.
    pub async fn shut(&self, name: &ModuleName) -> Result<(), String> {
        let (_st, name) = (self.0.st.lock().await, name.clone());
        let shut = move |p: &mut BTreeMap<PortKey, PortClaim>| {
            for c in p.values_mut().filter(|c| c.module == name) {
                c.off = true;
                c.on.clear();
            }
        };
        self.0.write(shut).await
    }

    /// Закрыть порт из панели. Заявка остаётся в `removed`: сам порт не откроется ни на каком WAN,
    /// вернёт `PUT` модуля. Модуля уже нет или он без права — уходит и заявка.
    pub async fn close(&self, key: PortKey) -> Result<(), Refusal> {
        let i = self.0.clone();
        detached(async move { i.close(key).await }).await
    }

    /// Заявки с владельцем; `Some` — только этого модуля. Роутер не ответил — состояние прежнее.
    pub async fn list(&self, of: Option<&ModuleName>) -> Vec<(ModuleName, PortView)> {
        let own = |c: &PortClaim| of.is_none_or(|m| *m == c.module);
        // Мимо очереди: молчащий роутер держал бы и того, кому показать нечего.
        if !self.0.store.get().ports.values().any(own) {
            return Vec::new();
        }
        let mut st = self.0.st.lock().await;
        self.0.settle_all(Act::Look, of, &mut st).await;
        let claims = self.0.store.get();
        claims.ports.iter().filter(|(_, c)| own(c)).map(|(k, c)| (c.module.clone(), view(*k, st.get(k)))).collect()
    }
}

/// В своей задаче: обрыв соединения не разрывает строку и запись о ней.
async fn detached<T: Send + 'static>(f: impl Future<Output = Result<T, Refusal>> + Send + 'static) -> Result<T, Refusal> {
    tokio::spawn(f).await.unwrap_or_else(|e| Err(Refusal::Internal(e.to_string())))
}

fn view(k: PortKey, now: Option<&Now>) -> PortView {
    let now = now.cloned().unwrap_or_else(|| Now::new(PortState::NotApplied, UNCHECKED));
    PortView { proto: k.proto, port: k.port, state: now.state, reason: now.reason }
}

type States = BTreeMap<PortKey, Now>;

impl Inner {
    async fn claim(&self, name: ModuleName, key: PortKey) -> Result<PortView, Refusal> {
        let mut st = self.st.lock().await;
        let was = self.store.get().ports.get(&key).cloned();
        if let Some(c) = was.as_ref().filter(|c| c.module != name) {
            return Err(Refusal::Held(c.module.clone()));
        }
        let c = match was {
            Some(c) => c,
            // До роутера: строка без заявки осталась бы ничьей.
            None => {
                if self.foreign(key, &name).await.map_err(Refusal::Internal)? {
                    return Err(Refusal::Listening);
                }
                let c = PortClaim { module: name, on: BTreeSet::new(), closed: BTreeSet::new(), off: false };
                let new = c.clone();
                self.write(move |p| drop(p.insert(key, new))).await.map_err(Refusal::Internal)?;
                c
            }
        };
        let mut seen = self.see(Act::Again).await;
        self.settle(key, &c, &mut seen, Act::Again, &mut st).await;
        Ok(view(key, st.get(&key)))
    }

    /// Модуля нет или он без права `ports`. Манифест не прочитан — право могло быть.
    fn barred(&self, m: &ModuleName) -> bool {
        let man = self.modules.manifest(m.as_str());
        !self.modules.has(m) || man.is_some_and(|x| Granted::<grant::Ports>::from_manifest(&x).is_none())
    }

    async fn foreign(&self, key: PortKey, name: &ModuleName) -> Result<bool, String> {
        let (proc, group) = (self.proc.clone(), self.modules.pid(name.as_str()));
        let r = tokio::task::spawn_blocking(move || listen::foreign_listener(&proc, key.proto, key.port, group)).await;
        r.unwrap_or_else(|e| Err(e.into())).map_err(|e| format!("кто слушает порт {key}: {e}"))
    }

    /// Строки, затем заявка: роутер отказал — заявка остаётся, и снятие можно повторить.
    async fn withdraw(&self, st: &mut States, name: &ModuleName, which: impl Fn(PortKey) -> bool) -> Result<(), Refusal> {
        let keys: Vec<PortKey> = self.store.get().ports.iter().filter(|(k, c)| c.module == *name && which(**k)).map(|(k, _)| *k).collect();
        if keys.is_empty() {
            return Ok(());
        }
        let lines = self.ndms.acl_lines().await.map_err(|e| Refusal::Ndms(guest_rci(e)))?;
        for key in keys {
            self.take_down(name, key, &rule(name, key), lines.iter()).await.map_err(|e| Refusal::Ndms(guest_write(e)))?;
            self.write(move |p| drop(p.remove(&key))).await.map_err(Refusal::Internal)?;
            st.remove(&key);
        }
        Ok(())
    }

    /// Строки — по метке, есть на них заявка или нет; заявка уходит, когда её строк не осталось.
    /// Отказ по одной строке остальные не держит; нет ответа или связи — дальше не идём.
    async fn purge(&self, st: &mut States, of: Option<&ModuleName>) -> Result<(), Vec<Unremoved>> {
        let mine = |m: &ModuleName| of.is_none_or(|n| n == m);
        let lines = self.ndms.acl_lines().await.map_err(|e| vec![Unremoved { id: None, why: guest_rci(e) }])?;
        let ours: Vec<_> = lines.iter().filter_map(|l| owner_of(l.1.description()).filter(|(m, _)| mine(m)).map(|(m, own)| (l, m, own))).collect();
        let (mut left, mut stay) = (Vec::new(), BTreeSet::new());
        let mut it = ours.iter();
        for (l, m, own) in it.by_ref() {
            let key = port_of(own);
            let r = match (key, &l.1) {
                (Some(k), _) => self.take_down(m, k, &rule(m, k), std::iter::once(*l)).await,
                (None, Line::Known(r)) if acl_edited(own, r) => {
                    log::warn(format_args!("модуль {m}: {EDITED}, строка в списке {} оставлена", l.0));
                    Ok(())
                }
                (None, Line::Known(r)) => self.ndms.acl_remove(m, &l.0, r).await.map(drop),
                (None, Line::Other { .. }) => {
                    log::warn(format_args!("модуль {m}: {EDITED}, строка в списке {} оставлена", l.0));
                    Ok(())
                }
            };
            if let Err(why) = r.map_err(guest_write) {
                let rejected = matches!(why, GuestError::Rejected(_));
                left.push(Unremoved { id: Some(format!("список {}, {own}", l.0)), why });
                stay.extend(key);
                if !rejected {
                    break;
                }
            }
        }
        stay.extend(it.filter_map(|(_, _, own)| port_of(own)));
        let gone: BTreeSet<PortKey> = self.store.get().ports.iter().filter(|(k, c)| mine(&c.module) && !stay.contains(k)).map(|(k, _)| *k).collect();
        st.retain(|k, _| !gone.contains(k));
        if let Err(e) = self.write(move |p| p.retain(|k, _| !gone.contains(k))).await {
            left.push(Unremoved { id: None, why: GuestError::Internal(e) });
        }
        if left.is_empty() { Ok(()) } else { Err(left) }
    }

    async fn close(&self, key: PortKey) -> Result<(), Refusal> {
        let mut st = self.st.lock().await;
        let Some(mut c) = self.store.get().ports.get(&key).cloned() else { return Ok(()) };
        if self.barred(&c.module) {
            return self.withdraw(&mut st, &c.module, |k| k == key).await;
        }
        let lines = self.ndms.acl_lines().await.map_err(|e| Refusal::Ndms(guest_rci(e)))?;
        self.take_down(&c.module, key, &rule(&c.module, key), lines.iter()).await.map_err(|e| Refusal::Ndms(guest_write(e)))?;
        // Строки сняли мы: после `PUT` их отсутствие — не дело рук человека.
        c.off = true;
        c.on.clear();
        let new = c.clone();
        self.write(move |p| drop(p.insert(key, new))).await.map_err(Refusal::Internal)?;
        let mut seen = Seen { wans: Wans::default(), lists: None };
        self.settle(key, &c, &mut seen, Act::Look, &mut st).await;
        Ok(())
    }

    /// Снять строку `r` из списков, где среди `lines` есть её метка. Изменённая человеком — уже его:
    /// остаётся.
    async fn take_down<'a>(&self, name: &ModuleName, key: PortKey, r: &Rule, lines: impl Iterator<Item = &'a (String, Line)>) -> Result<(), WriteError> {
        for acl in lines.filter(|(_, l)| owned(l, r)).map(|(acl, _)| acl).collect::<BTreeSet<_>>() {
            if self.ndms.acl_remove(name, acl, r).await? == Taken::Edited {
                log::warn(format_args!("модуль {name}: порт {key}: {EDITED}, строка в списке {acl} оставлена"));
            }
        }
        Ok(())
    }

    async fn settle_all(&self, act: Act, of: Option<&ModuleName>, st: &mut States) {
        // Для модуля, которого нет, порт не открывается: заявку снимет `forget_barred`.
        let ours = |c: &PortClaim| of.is_none_or(|m| *m == c.module) && (act == Act::Look || !self.barred(&c.module));
        let claims: Vec<(PortKey, PortClaim)> = self.store.get().ports.iter().filter(|(_, c)| ours(c)).map(|(k, c)| (*k, c.clone())).collect();
        if claims.is_empty() {
            return;
        }
        let mut seen = self.see(act).await;
        for (key, c) in &claims {
            self.settle(*key, c, &mut seen, act, st).await;
        }
    }

    async fn see(&self, act: Act) -> Seen {
        let wans = self.wans.borrow().clone();
        let mut lists = if wans.all.is_empty() { None } else { Some(self.ndms.acl_lists().await.map_err(|e| e.to_string())) };
        if act != Act::Look
            && let Some(Ok(l)) = &mut lists
        {
            self.sweep(&mut l.lines, false).await;
        }
        Seen { wans, lists }
    }

    /// Строки портов, которых нет в заявках их модуля или которые закрыл человек в панели: роутер мог
    /// вернуть прежние настройки (питание пропало до их сохранения, восстановили копию). Снятое уходит и
    /// из `lines`. О правленых человеком пишет, только если `tell`: стоять они могут всегда. `false` — роутер
    /// перестал отвечать.
    async fn sweep(&self, lines: &mut Vec<(String, Line)>, tell: bool) -> bool {
        let claims = self.store.get();
        let mut silent = false;
        for line in std::mem::take(lines) {
            let stray = owner_of(line.1.description())
                .and_then(|(m, own)| Some((m, port_of(&own)?)))
                .filter(|(m, k)| claims.ports.get(k).is_none_or(|c| c.module != *m || c.off));
            let gone = match stray {
                Some((m, key)) if !silent => {
                    let r = rule(&m, key);
                    if matches!(&line.1, Line::Known(x) if x.same(&r)) {
                        let res = self.take_down(&m, key, &r, std::iter::once(&line)).await;
                        // Нет ответа или связи — дальше не идём, остальное снимет следующий повод.
                        silent = res.as_ref().is_err_and(|e| !refused(e));
                        let how = match &res {
                            Ok(()) => "снято".to_owned(),
                            Err(e) if refused(e) => "не снято".to_owned(),
                            Err(e) => format!("не снято: {e}"),
                        };
                        log::warn(format_args!("модуль {m}: порт {key}: лишнее правило в списке {} {how}", line.0));
                        res.is_ok()
                    } else {
                        if tell {
                            log::warn(format_args!("модуль {m}: порт {key}: {EDITED}, строка в списке {} оставлена", line.0));
                        }
                        false
                    }
                }
                _ => false,
            };
            if !gone {
                lines.push(line);
            }
        }
        !silent
    }

    /// Одна заявка: строки, запись о них, состояние. На шину — только смена; равную запись хранилище в
    /// файл не пишет.
    async fn settle(&self, key: PortKey, c: &PortClaim, seen: &mut Seen, act: Act, st: &mut States) {
        let Step { claim: n, now, told } = self.step(key, c, seen, act, st.get(&key)).await;
        let m = &c.module;
        for wan in n.closed.difference(&c.closed) {
            log::warn(format_args!("модуль {m}: порт {key}: {wan}: правило удалили или изменили в роутере, вернёт только повторный запрос"));
        }
        if let Err(e) = self.write(move |p| drop(p.insert(key, n))).await {
            log::warn(format_args!("модуль {m}: порт {key}: {e}"));
        }
        let Some(now) = now else { return };
        if st.get(&key).unwrap_or(&Now::unknown()) == &now {
            st.insert(key, now);
            return;
        }
        let whole = match now.state {
            PortState::NotApplied => now.reason.as_deref() == Some(NO_WAN),
            PortState::Applied => now.reason.is_none(),
            PortState::Removed => true,
        };
        if !whole {
            let why = now.reason.as_deref().filter(|_| !told).unwrap_or("роутер отказал");
            let what = if now.state == PortState::Applied { "открыт не везде" } else { "не открыт" };
            log::warn(format_args!("модуль {m}: порт {key} {what}: {why}"));
        }
        self.bus.publish(Event::Module { to: m.clone(), event: CoreEvent::PortChanged { proto: key.proto, port: key.port, state: now.state } });
        st.insert(key, now);
    }

    async fn step(&self, key: PortKey, c: &PortClaim, seen: &mut Seen, act: Act, was: Option<&Now>) -> Step {
        let mut n = c.clone();
        let end = |claim, now| Step { claim, now, told: false };
        let shut = |why: &str| Some(Now::new(PortState::NotApplied, why));
        if act == Act::Again {
            // Не выйдет сейчас — поставит следующий повод: вернуть уже попросили.
            n.off = false;
            n.closed.clear();
        }
        // И при таком же правиле человека: модулю закрывают вход, а не строку.
        if n.off {
            return end(n, Some(Now::new(PortState::Removed, CLOSED)));
        }
        let open = Now { state: PortState::Applied, reason: None };
        let lists = match &mut seen.lists {
            // Без WAN стоящая строка остаётся: порт откроется вместе с ним.
            None => {
                let now = match (n.on.is_empty(), n.closed.is_empty()) {
                    (false, _) => open,
                    (true, false) => Now::new(PortState::Removed, GONE),
                    (true, true) => Now::unknown(),
                };
                return end(n, Some(now));
            }
            // Строки там, где их видели, от ошибки чтения не пропали.
            Some(Err(e)) => {
                let keep = act == Act::Look || was.is_some() && seen.wans.all.is_subset(&n.on);
                if act == Act::Again {
                    // Удаления могли не заметить: пропавшую строку вернуть уже попросили.
                    n.on.clear();
                }
                return end(n, if keep { None } else { shut(e) });
            }
            Some(Ok(l)) => l,
        };
        let r = rule(&c.module, key);
        if act != Act::Look {
            // Порт, может быть, слушает прежний процесс модуля, переживший ядро: его снимают, пока модуль в
            // `starting`. Рассудит повод `Running`. У ждущего (`waiting`) процесса уже нет.
            let early = self.modules.pid(c.module.as_str()).is_none() && self.modules.state(c.module.as_str()) == Some(ModuleState::Starting);
            match self.foreign(key, &c.module).await {
                Ok(false) => {}
                Ok(true) if early => return end(n, None),
                // Строка открыла бы наружу чужую службу.
                Ok(true) => {
                    match self.take_down(&c.module, key, &r, lists.lines.iter()).await {
                        Ok(()) => n.on.clear(),
                        Err(e) => log::warn(format_args!("модуль {}: порт {key}: {LISTENING}, правило не снято{}", c.module, if refused(&e) { String::new() } else { format!(": {e}") })),
                    }
                    return end(n, shut(LISTENING));
                }
                Err(e) => return end(n, shut(&e)),
            }
        }
        // WAN без строки: её убрали или изменили; не поставили — почему; `Look` её не ставит.
        let (mut lost, mut why, mut told, mut unset) = (BTreeMap::new(), None, false, false);
        for wan in &seen.wans.all {
            let bound = match lists.bound_in(wan) {
                Ok(b) => b,
                Err(e) => {
                    if !n.on.contains(wan) {
                        why.get_or_insert(e);
                    }
                    continue;
                }
            };
            // В любом списке этого WAN: порядок привязок человек может сменить.
            let here = || lists.lines.iter().filter(|(acl, _)| bound.contains(acl)).map(|(_, l)| l);
            // Такое же правило человека тоже открывает порт (B7а); метки на нём нет — снимать не станем.
            let stands = here().any(|l| matches!(l, Line::Known(x) if x.same(&r)));
            let edited = here().any(|l| owned(l, &r));
            if stands {
                n.on.insert(wan.clone());
                n.closed.remove(wan);
            } else if edited || act != Act::Again && (n.on.contains(wan) || n.closed.contains(wan)) {
                n.on.remove(wan);
                n.closed.insert(wan.clone());
                lost.insert(wan, if edited { EDITED } else { GONE });
            } else if act == Act::Look {
                unset = true;
            } else {
                let e = match self.ndms.acl_add(wan, &r, lists).await {
                    Ok(Added::NotOpen(e)) => e,
                    Ok(_) => {
                        n.on.insert(wan.clone());
                        continue;
                    }
                    Err(e) => {
                        told |= refused(&e);
                        format!("{wan}: {e}")
                    }
                };
                // Вернуть просили, а строки точно нет: поставит следующий повод.
                n.on.remove(wan);
                why.get_or_insert(e);
            }
        }
        let gone = match &seen.wans.now {
            Some(w) => lost.get(w),
            None => lost.values().next().filter(|_| n.on.is_empty()),
        };
        let other = why.or_else(|| lost.first_key_value().map(|(wan, e)| format!("{wan}: {e}")));
        // На текущем WAN порт открыт: беда на запасном — пояснение, модулю переключаться незачем.
        // Текущего нет — открыт, где строка стоит.
        let open_now = seen.wans.now.as_ref().map_or(!n.on.is_empty(), |w| n.on.contains(w));
        let now = match (gone, other) {
            (Some(e), _) => Some(Now::new(PortState::Removed, e)),
            (None, other) if open_now && (other.is_some() || !unset) => Some(Now { reason: other, ..open }),
            (None, Some(e)) => shut(&e),
            (None, None) if !unset => Some(open),
            // Прежнее «открыт» опровергнуто: строки нет нигде, а когда её убрали, не видели.
            (None, None) => was.filter(|w| w.state == PortState::Applied && n.on.is_empty()).map(|_| Now::new(PortState::NotApplied, UNCHECKED)),
        };
        Step { claim: n, now, told }
    }

    async fn write(&self, f: impl FnOnce(&mut BTreeMap<PortKey, PortClaim>) + Send + 'static) -> Result<(), String> {
        let r = self.store.update(move |c| {
            f(&mut c.ports);
            Ok::<(), std::convert::Infallible>(())
        });
        if r.await.map_err(|e| format!("core.json: {e}"))? == Changed::Written {
            self.bus.publish(Event::Invalidated { resource: RESOURCE.to_owned(), reason: "changed".to_owned() });
        }
        Ok(())
    }
}

/// Отказ самой NDMS: канал уже написал о нём в журнал.
fn refused(e: &WriteError) -> bool {
    matches!(e, WriteError::Status { .. } | WriteError::Batch { .. })
}

/// На строке метка заявки, чьё правило `r`.
fn owned(l: &Line, r: &Rule) -> bool {
    same_owner(l.description(), &r.description)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CORE_SCHEMA;
    use crate::grant::granted;
    use crate::sys::listen::tests::{empty, process, socket};
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::world::{World, test_world};
    use awgm_devkit::KN1810;
    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    const PPP: &str = "PPPoE0";
    const LTE: &str = "UsbLte0";
    /// Группа процесса модуля `hello`.
    const GROUP: i32 = 41;

    struct P {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        p: Ports,
        wan: watch::Sender<Wans>,
        tap: mpsc::UnboundedReceiver<Arc<Event>>,
    }

    fn m(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    fn port(n: u16) -> NonZeroU16 {
        NonZeroU16::new(n).unwrap()
    }

    fn tcp(n: u16) -> PortKey {
        PortKey { proto: Proto::Tcp, port: port(n) }
    }

    fn on(a: &[&str]) -> BTreeSet<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    fn wans(now: Option<&str>, all: &[&str]) -> Wans {
        Wans { now: now.map(str::to_owned), all: on(all) }
    }

    fn strs(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    /// Строка порта, как её отдаёт роутер.
    fn open(acl: &str, module: &str, n: u16) -> Value {
        awgm_devkit::port_line(acl, module, n)
    }

    fn with(mut line: Value, patch: Value) -> Value {
        line.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        line
    }

    fn ssh() -> Value {
        with(open("USER", "x", 22), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255", "description": "home-ssh"}))
    }

    /// Роутер с PPPoE0 и модемом; WAN — только PPPoE0, списков нет, порты никто не слушает.
    async fn px() -> P {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface(LTE, json!({}));
        let d = TmpDir::new("ports");
        let (w, ..) = test_world(&f, &d).await;
        empty(&w.proc);
        let (wan, rx) = watch::channel(wans(Some(PPP), &[PPP]));
        let tap = w.bus.tap();
        let p = ports(&w, w.store.clone(), rx);
        crate::log::take_lines();
        P { f, d, w, p, wan, tap }
    }

    fn ports(w: &World, store: StoreHandle<CoreData>, wan: watch::Receiver<Wans>) -> Ports {
        let mods = ["hello", "other"].map(|n| {
            let mut man = crate::grant::manifest(&["ports"]);
            man.name = m(n);
            let i = crate::module::Installed { manifest: Arc::new(man), dir: PathBuf::new(), source: crate::module::Source::Disk, bare: false };
            (i, (n == "hello").then_some(GROUP))
        });
        Ports::new(store, w.bus.clone(), w.ndms.clone(), Modules::fixed(mods.into()), w.proc.clone(), wan)
    }

    impl P {
        async fn put(&self, module: &str, n: u16) -> Result<(PortState, Option<String>), Refusal> {
            self.p.claim(&granted(), &m(module), tcp(n)).await.map(|v| {
                assert_eq!((v.proto, v.port), (Proto::Tcp, port(n)));
                (v.state, v.reason)
            })
        }

        async fn delete(&self, module: &str, n: u16) -> Result<(), Refusal> {
            self.p.release(&granted(), &m(module), tcp(n)).await
        }

        async fn opened(&self, n: u16) {
            assert_eq!(self.put("hello", n).await, Ok((PortState::Applied, None)));
        }

        /// Состояние единственной заявки.
        async fn state(&self) -> (PortState, Option<String>) {
            let mut l = self.p.list(None).await;
            assert_eq!(l.len(), 1, "{l:?}");
            let v = l.pop().unwrap().1;
            (v.state, v.reason)
        }

        fn lines(&self) -> Vec<Value> {
            self.f.acl(|l, _| l.clone())
        }

        fn posts(&self) -> Vec<Value> {
            self.f.posts().into_iter().filter(|p| !awgm_devkit::is_save(p)).collect()
        }

        /// Карта заявок в файле.
        fn saved(&self) -> Value {
            serde_json::from_slice::<Value>(&std::fs::read(self.d.join("core.json")).unwrap()).unwrap()["ports"].clone()
        }

        fn file(&self) -> u64 {
            use std::os::unix::fs::MetadataExt;
            // Запись атомарная: у нового содержимого — новый файл.
            std::fs::metadata(self.d.join("core.json")).unwrap().ino()
        }

        /// Состояния из событий порта с прошлого вызова; каждое — только `hello`.
        fn events(&mut self) -> Vec<PortState> {
            let mut out = Vec::new();
            while let Ok(e) = self.tap.try_recv() {
                match &*e {
                    Event::Module { to, event: CoreEvent::PortChanged { state, .. } } => {
                        assert_eq!(*to, m("hello"));
                        out.push(*state);
                    }
                    Event::Core(CoreEvent::PortChanged { .. }) => panic!("событие всем модулям"),
                    _ => {}
                }
            }
            out
        }

        fn go(&self, now: Option<&str>, all: &[&str]) {
            self.wan.send_replace(wans(now, all));
        }

        /// Команды записи и чтения списков с прошлого `clear`.
        fn traffic(&self) -> (usize, usize) {
            (self.posts().len(), self.f.gets("/rci/show/rc/access-list"))
        }

        /// Роутер принял то, чего ждём.
        async fn until(&self, cond: impl Fn(&[crate::testutil::Req]) -> bool) {
            tokio::time::timeout(std::time::Duration::from_secs(10), self.f.wait_reqs(cond)).await.expect("запроса не было");
        }

        /// Состояние и pid модуля `hello`.
        fn module(&self, state: ModuleState, pid: Option<i32>) {
            let slot = self.p.0.modules.x.reg.slot("hello").unwrap();
            let mut sh = crate::module::lock(&slot.sh);
            (sh.state, sh.pid) = (state, pid);
        }

        /// Очередь сверок дошла до конца.
        async fn idle(&self) {
            drop(self.p.0.st.lock().await);
        }

        /// Новое ядро на тех же файлах.
        fn restart(&mut self) {
            let store = crate::store::load::<CoreData>(self.d.join("core.json"), CORE_SCHEMA, |m| log::warn(m)).unwrap();
            self.p = ports(&self.w, store, self.wan.subscribe());
        }
    }

    fn removed(why: &str) -> (PortState, Option<String>) {
        (PortState::Removed, Some(why.into()))
    }

    const APPLIED: (PortState, Option<String>) = (PortState::Applied, None);

    /// Списки прочитаны не меньше `n` раз.
    fn reads(n: usize) -> impl Fn(&[crate::testutil::Req]) -> bool {
        move |r| r.iter().filter(|q| q.path == "/rci/show/rc/access-list").count() >= n
    }

    /// Предупреждения с прошлого вызова.
    fn warns() -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect()
    }

    // Мутации: ключ без сверки с записью; `default` у полей заявки снят; без `deny_unknown_fields`
    // → красный.
    #[test]
    fn ports_core_json_form() {
        let c: CoreData = serde_json::from_value(json!({"schema": 1, "ports": {"tcp/2053": {"module": "hello"}, "udp/443": {"module": "x-foo", "on": [PPP], "closed": [LTE]}}})).unwrap();
        let k = |proto, n| PortKey { proto, port: port(n) };
        assert_eq!(c.ports[&k(Proto::Tcp, 2053)], PortClaim { module: m("hello"), on: on(&[]), closed: BTreeSet::new(), off: false });
        assert_eq!(c.ports[&k(Proto::Udp, 443)], PortClaim { module: m("x-foo"), on: on(&[PPP]), closed: [LTE.to_owned()].into(), off: false });
        assert_eq!(serde_json::to_value(&c).unwrap()["ports"], json!({"tcp/2053": {"module": "hello"}, "udp/443": {"module": "x-foo", "on": [PPP], "closed": [LTE]}}));
        assert_eq!(serde_json::to_value(CoreData::default()).unwrap().get("ports"), None);
        for bad in ["tcp/0", "tcp/65536", "tcp/02053", "tcp/+1", "icmp/1", "TCP/1", "tcp", "2053"] {
            assert!(serde_json::from_value::<CoreData>(json!({"schema": 1, "ports": {bad: {"module": "hello"}}})).is_err(), "{bad}");
        }
        assert!(serde_json::from_value::<CoreData>(json!({"schema": 1, "ports": {"tcp/1": {"module": "hello", "x": 1}}})).is_err());
    }

    // Review Focus 1. Мутации: строка — в `_WEBADMIN_`; снятие списка по `index`; описание без метки
    // → красный.
    #[tokio::test]
    async fn ports_put_and_delete_leave_users_list() {
        let x = px().await;
        let users = vec![json!({"acl": "USER", "auto-delete": true}), ssh(), with(open("USER", "x", 80), json!({"action": "deny", "description": ""}))];
        x.f.acl(|l, b| {
            *l = users.clone();
            b.push((PPP.into(), "USER".into()));
        });
        x.opened(2053).await;
        assert_eq!(x.lines(), [users.clone(), vec![open("USER", "hello", 2053)]].concat());
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP]}}));
        x.delete("hello", 2053).await.unwrap();
        assert_eq!(x.lines(), users);
        assert_eq!(x.f.acl(|_, b| b.clone()), [(PPP.to_owned(), "USER".to_owned())]);
        assert_eq!(x.saved(), Value::Null);
        assert_eq!(x.p.list(None).await, []);
        assert_eq!(warns(), strs(&[]));
    }

    // Udp — своя строка; первый порт заводит и привязывает `_WEBADMIN_`. Мутация: протокол строки — всегда
    // tcp → красный.
    #[tokio::test]
    async fn ports_udp_and_tcp_are_two_claims() {
        let x = px().await;
        x.opened(443).await;
        assert_eq!(x.p.claim(&granted(), &m("other"), PortKey { proto: Proto::Udp, port: port(443) }).await.unwrap().state, PortState::Applied);
        let udp = with(open("_WEBADMIN_PPPoE0", "other", 443), json!({"protocol": "udp", "description": "other: порт 443 [awgm:other/port-udp-443]"}));
        assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 443), udp]);
        assert_eq!(x.f.acl(|_, b| b.clone()), [(PPP.to_owned(), "_WEBADMIN_PPPoE0".to_owned())]);
        let own = x.p.list(Some(&m("other"))).await;
        assert_eq!(own.iter().map(|(n, v)| (n.as_str(), v.proto, v.state)).collect::<Vec<_>>(), [("other", Proto::Udp, PortState::Applied)]);
        // Своих нет — ни чтения роутера, ни очереди за другими. Мутация: проверка заявок снята → срок, красный.
        let busy = x.p.0.st.lock().await;
        let nobody = tokio::time::timeout(std::time::Duration::from_secs(5), x.p.list(Some(&m("third")))).await;
        assert_eq!(nobody, Ok(vec![]));
        drop(busy);
        assert_eq!(x.p.list(None).await.len(), 2);
    }

    // Review Focus 2. Мутации: без сверки слушателя; сверка после записи заявки; pid модуля не передан
    // → красный.
    #[tokio::test]
    async fn ports_foreign_listener_refused() {
        let x = px().await;
        process(&x.w.proc, 50, 50, &[200]);
        process(&x.w.proc, 42, GROUP, &[100]);
        socket(&x.w.proc, "tcp", 2222, "0A", 200);
        socket(&x.w.proc, "tcp", 2053, "0A", 100);
        assert_eq!(x.put("hello", 2222).await, Err(Refusal::Listening));
        assert_eq!((x.posts(), x.lines()), (vec![], vec![]));
        assert!(x.w.store.get().ports.is_empty());
        x.opened(2053).await;
        // Кто слушает — не узнать: порт не открывается.
        std::fs::remove_file(x.w.proc.join("net/tcp")).unwrap();
        assert!(matches!(x.put("hello", 2054).await, Err(Refusal::Internal(_))));
        x.go(Some(PPP), &[PPP, LTE]);
        x.p.converge(None).await;
        assert_eq!((x.lines().len(), x.state().await.0), (1, PortState::NotApplied));
    }

    // Мутации: без сверки держателя; чужой `DELETE` снимает → красный.
    #[tokio::test]
    async fn ports_held_by_other_module() {
        let x = px().await;
        x.opened(2053).await;
        x.f.clear();
        assert_eq!(x.put("other", 2053).await, Err(Refusal::Held(m("hello"))));
        x.delete("other", 2053).await.unwrap();
        x.delete("hello", 2054).await.unwrap();
        assert_eq!((x.posts(), x.lines().len()), (vec![], 1));
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP]}}));
    }

    // Мутации: `PUT` забывает, где порт открыт, до чтения и пишет это; строка ставится без чтения; событие без
    // сверки → красный.
    #[tokio::test]
    async fn ports_repeated_put_is_silent() {
        let mut x = px().await;
        x.opened(2053).await;
        assert_eq!(x.events(), [PortState::Applied]);
        x.f.clear();
        let was = x.file();
        x.opened(2053).await;
        x.p.converge(None).await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!((x.posts(), x.file(), x.events()), (vec![], was, vec![]));
    }

    // B2, B4. Старт до первого WAN, затем кабель, модем, обрывы и переключения. Мутации: строка только на текущем
    // WAN; повод — не смена WAN; потеря связи снимает или пишет; `on` забывает пропавший WAN → красный.
    #[tokio::test]
    async fn ports_stand_on_every_wan() {
        let mut x = px().await;
        x.go(None, &[]);
        assert_eq!(x.put("hello", 2053).await, Ok((PortState::NotApplied, Some(NO_WAN.to_owned()))));
        x.f.clear();
        let task = x.p.start(true);
        x.until(reads(1)).await;
        x.idle().await;
        assert_eq!((x.traffic(), x.events()), ((0, 1), vec![]));
        x.go(Some(PPP), &[PPP]);
        let bind = |i: &str| json!({"parse": format!("interface {i} ip access-group _WEBADMIN_{i} in")});
        x.until(|r| r.iter().any(|q| q.body == bind(PPP))).await;
        assert_eq!(x.state().await, APPLIED);
        x.go(Some(PPP), &[PPP, LTE]);
        x.until(|r| r.iter().any(|q| q.body == bind(LTE))).await;
        assert_eq!(x.state().await, APPLIED);
        let both = [open("_WEBADMIN_PPPoE0", "hello", 2053), open("_WEBADMIN_UsbLte0", "hello", 2053)];
        assert_eq!((x.lines(), x.events()), (both.to_vec(), vec![PortState::Applied]));
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP, LTE]}}));

        // Известные WAN: ни команды, ни записи файла, ни события.
        x.f.clear();
        let was = x.file();
        for (i, (now, all)) in [(Some(LTE), &[PPP, LTE][..]), (Some(PPP), &[PPP, LTE]), (Some(LTE), &[LTE]), (None, &[]), (Some(PPP), &[PPP]), (None, &[PPP, LTE])].into_iter().enumerate() {
            x.go(now, all);
            if all.is_empty() {
                assert_eq!(x.state().await, APPLIED);
            }
            let reads = if i < 3 { i + 1 } else { i };
            x.until(|r| r.iter().filter(|q| q.path == "/rci/show/rc/access-list").count() >= reads).await;
            drop(x.p.0.st.lock().await);
        }
        assert_eq!(x.state().await, APPLIED);
        assert_eq!((x.posts(), x.file(), x.events(), x.lines()), (vec![], was, vec![], both.to_vec()));
        assert_eq!(warns(), strs(&[]));
        task.abort();
    }

    // На запасном WAN не вышло — на текущем порт открыт, причина видна; стал текущим — не открыт. Мутации:
    // `not_applied` от беды на запасном; причина потеряна → красный.
    #[tokio::test]
    async fn ports_state_is_of_current_wan() {
        let mut x = px().await;
        x.opened(2053).await;
        x.go(Some(PPP), &[PPP, LTE]);
        x.f.rule("access-list", Reply::Status("boom"));
        x.p.converge(None).await;
        let (state, why) = x.state().await;
        assert_eq!(state, PortState::Applied);
        assert!(why.as_deref().is_some_and(|w| w.starts_with("UsbLte0: ") && w.contains("boom")), "{why:?}");
        assert_eq!(x.events(), [PortState::Applied, PortState::Applied]);
        // Отказ в журнале один раз, порт в нём назван. Мутация: текст отказа и у службы → красный.
        let w = warns();
        assert_eq!((w.len(), w.iter().filter(|w| w.contains("boom")).count(), w.iter().filter(|w| w.contains("tcp/2053")).count()), (2, 1, 1), "{w:?}");
        x.go(Some(LTE), &[PPP, LTE]);
        x.p.converge(None).await;
        assert_eq!(x.state().await.0, PortState::NotApplied);
        x.f.clear_rules();
        x.p.converge(None).await;
        assert_eq!((x.state().await, x.lines().len()), (APPLIED, 2));
    }

    // B5 у стоящей заявки: порт занял чужой процесс. Мутации: `PUT` — 409 и строка стоит; сверка без проверки —
    // строка на новом WAN; строка не снята; `on` не забыт → потом `removed`; запуск модуля — не повод → красный.
    #[tokio::test]
    async fn ports_foreign_listener_closes_port() {
        let mut x = px().await;
        x.opened(2053).await;
        process(&x.w.proc, 50, 50, &[200]);
        socket(&x.w.proc, "tcp", 2053, "0A", 200);
        x.go(Some(PPP), &[PPP, LTE]);
        x.p.converge(None).await;
        let busy = (PortState::NotApplied, Some(LISTENING.to_owned()));
        assert_eq!((x.lines(), x.state().await), (vec![], busy.clone()));
        assert_eq!(x.events(), [PortState::Applied, PortState::NotApplied]);
        x.f.clear();
        assert_eq!(x.put("hello", 2053).await, Ok(busy.clone()));
        x.p.converge(None).await;
        assert_eq!((x.posts(), x.saved()), (vec![], json!({"tcp/2053": {"module": "hello"}})));
        // Порт свободен, модуль запущен.
        empty(&x.w.proc);
        let task = x.p.start(true);
        x.until(|r| r.iter().filter(|q| q.method == "POST" && q.body.get("access-list").is_some()).count() == 2).await;
        assert_eq!((x.state().await, x.lines().len()), (APPLIED, 2));
        socket(&x.w.proc, "tcp", 2053, "0A", 200);
        x.f.clear();
        for (name, state) in [("other", ModuleState::Running), ("hello", ModuleState::Stopped), ("hello", ModuleState::Running)] {
            x.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: m(name), state }));
        }
        x.until(|r| r.iter().filter(|q| q.body.to_string().contains("\"no\":true")).count() == 2).await;
        assert_eq!(x.p.list(None).await[0].1.reason.as_deref(), Some(LISTENING));
        assert_eq!(x.lines(), Vec::<Value>::new());
        task.abort();
    }

    // Роутер не дал снять: строка числится и снимется следующим поводом. Мутация: `on` забыт и при отказе → красный.
    #[tokio::test]
    async fn ports_foreign_listener_refused_by_router() {
        let x = px().await;
        x.opened(2053).await;
        process(&x.w.proc, 50, 50, &[200]);
        socket(&x.w.proc, "tcp", 2053, "0A", 200);
        x.f.rule("access-list", Reply::Status("boom"));
        x.p.converge(None).await;
        assert_eq!((x.lines().len(), x.saved()), (1, json!({"tcp/2053": {"module": "hello", "on": [PPP]}})));
        assert!(warns().iter().any(|w| w.contains("tcp/2053") && w.contains("не снято")));
        x.f.clear_rules();
        x.p.converge(None).await;
        assert_eq!(x.lines(), Vec::<Value>::new());
    }

    // Review Focus 4: обрыв посреди `PUT` — до роутера команда дошла или нет. Мутации: заявка пишется после
    // строки; без строки — `removed`; без сверки со стоящей → красный.
    #[tokio::test]
    async fn ports_lost_reply_finished_later() {
        for landed in [false, true] {
            let mut x = px().await;
            x.f.rule("access-list", Reply::Transport);
            let (state, why) = x.put("hello", 2053).await.unwrap();
            assert_eq!(state, PortState::NotApplied);
            assert!(why.is_some_and(|w| w.contains("оборвалось")));
            assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello"}}));
            // Просмотр ничего не ставит.
            x.f.clear();
            assert_eq!(x.state().await.0, PortState::NotApplied);
            assert_eq!(x.posts(), Vec::<Value>::new());
            x.f.clear_rules();
            if landed {
                x.f.acl(|l, _| l.push(open("_WEBADMIN_PPPoE0", "hello", 2053)));
            }
            x.restart();
            x.p.converge(None).await;
            assert_eq!(x.state().await, APPLIED);
            assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 2053)]);
            assert_eq!(x.f.acl(|_, b| b.len()), 1);
            assert_eq!(x.events(), [PortState::NotApplied, PortState::Applied]);
        }
    }

    // Мутации: ошибка чтения — `removed` или `not_applied` там, где строка стояла; просмотр при ошибке меняет
    // состояние; без WAN из заявки — тоже прежнее → красный.
    #[tokio::test]
    async fn ports_read_error_is_not_removal() {
        let mut x = px().await;
        x.opened(2053).await;
        for path in ["/rci/show/rc/access-list", "/rci/show/rc/interface/"] {
            x.events();
            x.f.get_rule(path, Reply::Http { status: 500, detail: "0x1" });
            for wan in [&[PPP][..], &[], &[PPP]] {
                x.go(wan.first().copied(), wan);
                x.p.converge(None).await;
                assert_eq!(x.state().await, APPLIED);
            }
            assert_eq!((x.events(), warns()), (vec![], strs(&[])), "{path}");
            // Новый WAN: стоит ли там, не узнать.
            x.go(Some(PPP), &[PPP, LTE]);
            assert_eq!(x.state().await, APPLIED, "просмотр");
            x.p.converge(None).await;
            x.p.converge(None).await;
            let (state, why) = x.state().await;
            assert_eq!(state, PortState::NotApplied);
            assert!(why.is_some_and(|w| w.contains("500")), "{path}");
            assert_eq!((x.events(), warns().len()), (vec![PortState::NotApplied], 1));
            // После старта ядра прежнего состояния нет, а интернет есть.
            x.restart();
            assert_eq!(x.state().await, (PortState::NotApplied, Some(UNCHECKED.into())));
            assert_eq!(x.events(), []);
            x.f.clear_rules();
            x.go(Some(PPP), &[PPP]);
            x.p.converge(None).await;
            assert_eq!(x.state().await, APPLIED);
        }
        assert_eq!(x.lines().len(), 1);
    }

    // B7. Мутации: вернуть самим; отметка не хранится (после перезапуска вернулась или `W` снова); новый
    // WAN без строки; `PUT` не возвращает → красный.
    #[tokio::test]
    async fn ports_removed_by_human_stays_removed() {
        let mut x = px().await;
        x.opened(2053).await;
        x.events();
        x.f.acl(|l, _| l.clear());
        x.f.clear();
        // Замечает и просмотр.
        assert_eq!(x.state().await, removed(GONE));
        x.p.converge(None).await;
        assert_eq!(x.state().await, removed(GONE));
        assert_eq!((x.posts(), x.events()), (vec![], vec![PortState::Removed]));
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "closed": [PPP]}}));
        let w = warns();
        assert!(w.len() == 1 && w[0].contains("tcp/2053") && w[0].contains(PPP), "{w:?}");
        x.restart();
        x.go(None, &[]);
        assert_eq!(x.state().await, removed(GONE));
        x.go(Some(PPP), &[PPP]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, removed(GONE));
        assert_eq!((x.posts(), warns()), (vec![], strs(&[])));
        // На новом WAN её никто не удалял; на прежнем — по-прежнему нет.
        x.go(Some(LTE), &[PPP, LTE]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, (PortState::Applied, Some(format!("PPPoE0: {GONE}"))));
        assert_eq!(x.lines(), [open("_WEBADMIN_UsbLte0", "hello", 2053)]);
        x.go(Some(PPP), &[PPP, LTE]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, removed(GONE));
        assert_eq!(x.lines().len(), 1);
        x.opened(2053).await;
        assert_eq!(x.lines(), [open("_WEBADMIN_UsbLte0", "hello", 2053), open("_WEBADMIN_PPPoE0", "hello", 2053)]);
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP, LTE]}}));
    }

    // C1 ревью: удаления никто не видел, а WAN с тех пор менялся. Мутация: `on` — только текущие WAN → строка
    // вернулась, красный.
    #[tokio::test]
    async fn ports_unseen_removal_survives_wan_change() {
        let mut x = px().await;
        x.opened(2053).await;
        x.f.acl(|l, _| l.clear());
        x.go(Some(LTE), &[LTE]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, APPLIED);
        x.restart();
        x.go(Some(PPP), &[PPP, LTE]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, removed(GONE));
        assert_eq!(x.lines(), [open("_WEBADMIN_UsbLte0", "hello", 2053)]);
    }

    // Человек попросил вернуть, роутер промолчал — доводит следующий повод. Мутация: отметка снимается только
    // при успехе → `removed`, красный.
    #[tokio::test]
    async fn ports_return_survives_silence() {
        // Дальше — удаления никто не видел: команда ушла, строки точно нет; списки не прочитаны.
        // Мутация: `on` при ошибке чтения остаётся → `removed`, красный.
        for (silent, seen) in [("access-list", true), ("interface", true), ("access-list", false), ("interface", false)] {
            let x = px().await;
            x.opened(2053).await;
            x.f.acl(|l, _| l.clear());
            if seen {
                assert_eq!(x.state().await, removed(GONE));
            }
            x.f.rule("access-list", Reply::Transport);
            if silent == "interface" {
                x.f.get_rule("/rci/show/rc/interface/", Reply::Http { status: 500, detail: "0x1" });
            }
            // Последнему случаю судить не по чему: состояние прежнее (B8).
            let same = !seen && silent == "interface";
            assert_eq!(x.put("hello", 2053).await.unwrap().0, if same { PortState::Applied } else { PortState::NotApplied });
            x.f.clear_rules();
            if same {
                // Мутация: просмотр без строк оставляет прежнее «открыт» → красный.
                assert_eq!(x.state().await, (PortState::NotApplied, Some(UNCHECKED.into())));
            }
            x.p.converge(None).await;
            assert_eq!((x.state().await, x.lines().len()), (APPLIED, 1), "{silent}");
        }
    }

    // Строка с нашей меткой, которую поправил человек, — его. Мутации: ставить вторую; снимать; `removed` без
    // причины; `release` молча → красный.
    #[tokio::test]
    async fn ports_edited_line_is_left() {
        let mut x = px().await;
        x.opened(2053).await;
        let theirs = with(open("_WEBADMIN_PPPoE0", "hello", 2053), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}));
        x.f.acl(|l, _| *l = vec![theirs.clone()]);
        x.events();
        x.f.clear();
        x.p.converge(None).await;
        assert_eq!(x.state().await, removed(EDITED));
        assert_eq!(x.events(), [PortState::Removed]);
        assert_eq!(warns().len(), 1);
        // И по просьбе вернуть: рядом со своей правкой человек увидел бы вторую.
        assert_eq!(x.put("hello", 2053).await, Ok(removed(EDITED)));
        assert_eq!((x.posts(), warns()), (vec![], strs(&[])));
        // На новом WAN — своя, прежняя остаётся человеку.
        x.go(Some(LTE), &[PPP, LTE]);
        x.p.converge(None).await;
        x.p.converge(None).await;
        assert_eq!(x.state().await, (PortState::Applied, Some(format!("PPPoE0: {EDITED}"))));
        assert_eq!(x.lines(), [theirs.clone(), open("_WEBADMIN_UsbLte0", "hello", 2053)]);
        let left = |w: &[String]| w.len() == 1 && w[0].contains("tcp/2053") && w[0].contains("_WEBADMIN_PPPoE0");
        assert_eq!(warns().len(), 1);
        x.delete("hello", 2053).await.unwrap();
        assert_eq!((x.lines(), x.saved()), (vec![theirs], Value::Null));
        let w = warns();
        assert!(left(&w), "{w:?}");
    }

    // Порядок привязок сменился. Мутация: искать только в первом списке → вторая строка, красный.
    #[tokio::test]
    async fn ports_found_in_any_bound_list() {
        let x = px().await;
        x.opened(2053).await;
        x.f.acl(|l, b| {
            l.insert(0, ssh());
            b.insert(0, (PPP.into(), "USER".into()));
        });
        x.f.clear();
        x.p.converge(None).await;
        assert_eq!((x.state().await, x.posts()), (APPLIED, vec![]));
        // Список с нашей строкой отвязан: порт закрыт, и закрыл его человек.
        x.f.acl(|_, b| b.truncate(1));
        assert_eq!(x.state().await, removed(GONE));
    }

    // B7а и правка одного текста. Мутации: строка ставится рядом с такой же; чужая снимается → красный.
    #[tokio::test]
    async fn ports_users_own_line_counts() {
        for (d, left) in [("mine", 1), ("мой vpn [awgm:hello/port-tcp-2053]", 0)] {
            let x = px().await;
            x.f.acl(|l, b| {
                l.push(with(open("USER", "hello", 2053), json!({"description": d})));
                b.push((PPP.into(), "USER".into()));
            });
            x.opened(2053).await;
            assert_eq!(x.posts(), Vec::<Value>::new());
            x.delete("hello", 2053).await.unwrap();
            assert_eq!((x.lines().len(), warns()), (left, strs(&[])), "{d}");
        }
    }

    // Мутация: `NotOpen` — `applied` → красный.
    #[tokio::test]
    async fn ports_not_open_has_reason() {
        let x = px().await;
        x.f.acl(|l, _| l.push(with(ssh(), json!({"acl": "_WEBADMIN_PPPoE0"}))));
        let (state, why) = x.put("hello", 2053).await.unwrap();
        assert_eq!(state, PortState::NotApplied);
        assert!(why.is_some_and(|w| w.contains("не привязан")));
        assert_eq!(x.posts(), Vec::<Value>::new());
    }

    // Мутации: отказ роутера забывает заявку; снимается и чужая → красный.
    #[tokio::test]
    async fn ports_forget_only_own_and_not_on_refusal() {
        let x = px().await;
        for n in [2053, 2054] {
            assert_eq!(x.put("other", n).await, Ok(APPLIED));
        }
        x.opened(2055).await;
        x.f.rule("access-list", Reply::Status("boom"));
        assert_eq!(x.p.forget(&m("other")).await, Err(Refusal::Ndms(boom())));
        x.f.clear_rules();
        x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
        assert!(matches!(x.p.forget(&m("other")).await, Err(Refusal::Ndms(_))));
        assert_eq!((x.w.store.get().ports.len(), x.lines().len()), (3, 3));
        x.f.clear_rules();
        x.p.forget(&m("other")).await.unwrap();
        // Работающему — ничего.
        x.p.forget(&m("hello")).await.unwrap();
        assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 2055)]);
        assert_eq!(x.saved(), json!({"tcp/2055": {"module": "hello", "on": [PPP]}}));
    }

    fn boom() -> GuestError {
        GuestError::Rejected(vec![(0, "boom".into())])
    }

    /// Заявка мимо `PUT`: модуля нет или он её уже не ведёт.
    async fn seed(x: &P, module: &str, n: u16) {
        let c = PortClaim { module: m(module), on: on(&[PPP]), closed: BTreeSet::new(), off: false };
        x.w.store.update(move |d| { d.ports.insert(tcp(n), c); Ok::<(), ()>(()) }).await.unwrap();
    }

    /// Ни одно снятие не ушло с `index` и ни один список не снят целиком.
    fn only_lines(x: &P) {
        for p in x.posts() {
            let p = p.to_string();
            assert!(!p.contains("index") && !p.contains("no access-list") && !p.contains("no ip"), "{p}");
        }
    }

    // Закрыл человек в панели: сам порт не откроется нигде, вернёт `PUT`. Мутации: заявка стёрта → `list` пуст;
    // отметка на один WAN → строка на LTE; отметка не в файле → открыт после перезапуска; `PUT` её не снимает;
    // нет события; при своей строке человека — `applied`; WAN в заявке остаётся → после `PUT` без WAN `removed` —
    // красный.
    #[tokio::test]
    async fn ports_closed_in_panel_stays_closed() {
        let mut x = px().await;
        let users = vec![ssh(), with(open("USER", "x", 2053), json!({"description": "моё"}))];
        x.opened(2053).await;
        x.f.acl(|l, _| l.extend(users.clone()));
        x.events();
        x.p.close(tcp(2053)).await.unwrap();
        assert_eq!((x.lines(), x.events()), (users.clone(), vec![PortState::Removed]));
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "off": true}}));
        x.f.clear();
        x.f.acl(|_, b| b.push((PPP.into(), "USER".into())));
        for wan in [&[PPP][..], &[], &[LTE], &[PPP]] {
            x.go(wan.first().copied(), wan);
            x.p.converge(None).await;
            assert_eq!(x.state().await, removed(CLOSED));
            x.restart();
        }
        assert_eq!((x.posts(), x.lines()), (vec![], users.clone()));
        x.go(None, &[]);
        assert_eq!(x.put("hello", 2053).await.unwrap().0, PortState::NotApplied);
        x.f.acl(|_, b| b.retain(|(_, acl)| acl != "USER"));
        x.go(Some(PPP), &[PPP]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!(x.lines(), [users, vec![open("_WEBADMIN_PPPoE0", "hello", 2053)]].concat());
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP]}}));
        only_lines(&x);
    }

    // Мутации: отказ роутера всё равно ставит отметку; правленая человеком строка снимается; без заявки — чтение
    // роутера → красный.
    #[tokio::test]
    async fn ports_close_refusal_and_edited_line() {
        let x = px().await;
        x.p.close(tcp(2053)).await.unwrap();
        assert_eq!(x.f.requests().len(), 0);
        x.opened(2053).await;
        x.f.rule("access-list", Reply::Status("boom"));
        assert_eq!(x.p.close(tcp(2053)).await, Err(Refusal::Ndms(boom())));
        assert_eq!((x.state().await, x.saved()), (APPLIED, json!({"tcp/2053": {"module": "hello", "on": [PPP]}})));
        x.f.clear_rules();
        let theirs = with(open("_WEBADMIN_PPPoE0", "hello", 2053), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}));
        x.f.acl(|l, _| *l = vec![theirs.clone()]);
        warns();
        x.p.close(tcp(2053)).await.unwrap();
        assert_eq!((x.lines(), x.state().await), (vec![theirs], removed(CLOSED)));
        assert_eq!(warns().len(), 1);
    }

    // I1: роутер вернул прежние настройки, а заявок нет ни одной. Мутации: `start` без чтения; отказ чтения —
    // снимать; снимается правленая; чтение без заявок и на смене WAN → красный.
    #[tokio::test]
    async fn ports_stray_line_removed_at_start() {
        let mut x = px().await;
        let edited = with(open("USER", "hello", 2054), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}));
        let others = [ssh(), with(open("USER", "x", 81), json!({"description": "[awgm:hello/acl-1]"})), edited];
        x.f.acl(|l, _| *l = [&others[..], &[open("_WEBADMIN_PPPoE0", "hello", 2053)]].concat());
        x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
        for (left, posts) in [(4, 0), (3, 1), (3, 0)] {
            x.f.clear();
            warns();
            let task = x.p.start(true);
            x.until(reads(1)).await;
            x.idle().await;
            assert_eq!((x.lines().len(), x.posts().len()), (left, posts));
            assert!(!warns().is_empty());
            let was = x.traffic();
            x.p.converge(None).await;
            assert_eq!(x.traffic(), was, "без заявок роутер не читается");
            only_lines(&x);
            task.abort();
            x.restart();
            x.f.clear_rules();
        }
        assert_eq!(x.lines(), others);
        // Снимать нечего.
        x.f.acl(|l, _| l.truncate(2));
        x.f.clear();
        warns();
        let task = x.p.start(true);
        x.until(reads(1)).await;
        x.idle().await;
        assert_eq!((x.posts(), warns(), x.lines().len()), (vec![], strs(&[]), 2));
        task.abort();
    }

    // Чтение или снятие на старте сорвалось, заявок нет: повторяет смена WAN, и только она. Мутации: без
    // повтора; повтор и после удачи; обрыв посреди снятия — удача → красный.
    #[tokio::test]
    async fn ports_stray_sweep_retried_on_wan_change() {
        let x = px().await;
        x.f.acl(|l, _| l.push(open("_WEBADMIN_PPPoE0", "hello", 2053)));
        x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
        let task = x.p.start(true);
        x.until(reads(1)).await;
        x.idle().await;
        x.f.clear_rules();
        x.f.rule("access-list", Reply::Transport);
        x.f.clear();
        x.go(None, &[]);
        x.until(|r| r.iter().any(|q| q.method == "POST")).await;
        x.idle().await;
        assert_eq!(x.lines().len(), 1);
        x.f.clear_rules();
        x.f.clear();
        x.go(Some(PPP), &[PPP]);
        x.until(|r| r.iter().any(|q| q.method == "POST")).await;
        x.idle().await;
        assert_eq!(x.lines(), Vec::<Value>::new());
        x.f.clear();
        x.go(None, &[]);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        x.idle().await;
        assert_eq!(x.traffic(), (0, 0));
        task.abort();
    }

    // I1: закрыт в панели, а строка вернулась. Правленая — человека. Мутации: `off` не в счёт; отказ чтения —
    // снимать; просмотр снимает → красный.
    #[tokio::test]
    async fn ports_closed_line_back_is_removed() {
        let x = px().await;
        x.opened(2053).await;
        x.opened(2055).await;
        x.p.close(tcp(2053)).await.unwrap();
        let ours = open("_WEBADMIN_PPPoE0", "hello", 2053);
        x.f.acl(|l, _| l.insert(0, ours.clone()));
        x.f.clear();
        x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
        x.p.converge(None).await;
        x.f.clear_rules();
        x.p.list(None).await;
        assert_eq!((x.posts(), x.lines().len()), (vec![], 2));
        for _ in 0..2 {
            x.p.converge(None).await;
            assert_eq!((x.posts().len(), x.lines()), (1, vec![open("_WEBADMIN_PPPoE0", "hello", 2055)]));
        }
        assert_eq!(x.saved()["tcp/2053"], json!({"module": "hello", "off": true}));
        x.f.acl(|l, _| l.push(with(ours, json!({"action": "deny"}))));
        x.f.clear();
        warns();
        x.p.converge(None).await;
        assert_eq!((x.posts(), x.lines().len(), warns()), (vec![], 2, strs(&[])));
        only_lines(&x);
    }

    // Чужая оставшаяся строка — не причина считать порт открытым: снята потом, она дала бы `removed`. Мутации:
    // сверка по порту без модуля; снятое не убрано из прочитанного; без ответа — дальше по строкам → красный.
    #[tokio::test]
    async fn ports_stray_line_of_other_module_replaced() {
        let x = px().await;
        x.f.acl(|l, b| {
            l.extend([open("USER", "other", 2053), open("USER", "other", 2054)]);
            b.push((PPP.into(), "USER".into()));
        });
        x.opened(2053).await;
        assert_eq!(x.lines(), [open("USER", "hello", 2053)]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, APPLIED);
        x.f.acl(|l, _| l.extend([open("USER", "other", 2055), open("USER", "other", 2056)]));
        x.f.clear();
        x.f.rule("access-list", Reply::Transport);
        x.p.converge(None).await;
        assert_eq!((x.posts().len(), x.lines().len()), (1, 3));
    }

    // I2: ядро упало, модуль и его слушатель живы. Мутации: без `early` → строка снята; `early` и у
    // остановленного или после pid → чужая служба открыта, красный.
    #[tokio::test]
    async fn ports_survive_core_crash() {
        let mut x = px().await;
        x.opened(2053).await;
        process(&x.w.proc, 42, GROUP, &[100]);
        socket(&x.w.proc, "tcp", 2053, "0A", 100);
        x.restart();
        x.events();
        x.f.clear();
        let was = x.file();
        // Прежний процесс ещё не снят, затем модуль запущен.
        for (state, pid) in [(ModuleState::Starting, None), (ModuleState::Running, Some(GROUP))] {
            x.module(state, pid);
            x.p.converge(None).await;
            assert_eq!((x.posts(), x.file()), (vec![], was));
        }
        assert_eq!((x.state().await, x.events()), (APPLIED, vec![PortState::Applied]));
        // Порт у чужого: судят и работающего, и остановленного.
        for (state, pid) in [(ModuleState::Running, Some(50)), (ModuleState::Waiting, None), (ModuleState::Stopped, None), (ModuleState::Failed, None), (ModuleState::Outdated, None)] {
            x.f.acl(|l, _| *l = vec![open("_WEBADMIN_PPPoE0", "hello", 2053)]);
            x.module(state, pid);
            x.p.converge(None).await;
            assert_eq!(x.lines(), Vec::<Value>::new(), "{state:?}");
        }
    }

    // M2, B8: интернета нет, на одном WAN строка стоит, на другом пропала. Мутация: без текущего WAN — не
    // открыт → `not_applied`, красный.
    #[tokio::test]
    async fn ports_applied_without_current_wan() {
        let mut x = px().await;
        x.go(Some(PPP), &[PPP, LTE]);
        x.opened(2053).await;
        x.events();
        x.f.acl(|l, _| l.truncate(1));
        x.go(None, &[PPP, LTE]);
        x.p.converge(None).await;
        assert_eq!(x.state().await, (PortState::Applied, Some(format!("UsbLte0: {GONE}"))));
        assert_eq!(x.events(), [PortState::Applied]);
        x.f.acl(|l, _| l.clear());
        assert_eq!(x.state().await, removed(GONE));
    }

    // M3: удаление мимо отказа роутера, затем модуль с тем же именем. Мутации: `shut` не ставит отметку →
    // порт остался; закрывает и чужие → красный.
    #[tokio::test]
    async fn ports_forced_removal_leaves_no_open_claim() {
        let mut x = px().await;
        x.opened(2053).await;
        assert_eq!(x.put("other", 2054).await, Ok(APPLIED));
        x.f.rule("access-list", Reply::Status("boom"));
        x.p.purge(Some(&m("hello"))).await.unwrap_err();
        x.p.shut(&m("hello")).await.unwrap();
        x.f.clear_rules();
        x.restart();
        x.go(Some(PPP), &[PPP, LTE]);
        x.p.converge(Some(&m("hello"))).await;
        x.p.converge(None).await;
        assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "other", 2054), open("_WEBADMIN_UsbLte0", "other", 2054)]);
        x.p.shut(&m("other")).await.unwrap();
        x.opened(2053).await;
    }

    // M4: обновление забрало право. Мутации: `barred` смотрит только на наличие; запуск модуля — не повод;
    // сверка ведёт и такую заявку → строка на LTE, красный.
    #[tokio::test]
    async fn ports_module_without_right_is_forgotten() {
        let x = px().await;
        x.opened(2053).await;
        x.f.clear();
        let task = x.p.start(true);
        x.until(reads(2)).await;
        x.idle().await;
        let bare = crate::module::Installed { manifest: Arc::new(crate::grant::manifest(&[])), dir: PathBuf::new(), source: crate::module::Source::Disk, bare: false };
        let slot = Arc::new(crate::module::Slot::new(crate::module::Found::Ok(bare)));
        x.p.0.modules.x.reg.lock().slots.insert(m("hello"), slot);
        let left = with(open("USER", "x", 1), json!({"description": "моё"}));
        x.f.acl(|l, _| l.push(left.clone()));
        // Каталог не прочитан: не трогаем, но и нового не открываем.
        x.wan.send_if_modified(|w| {
            *w = wans(Some(PPP), &[PPP, LTE]);
            false
        });
        x.p.converge(None).await;
        assert_eq!(x.lines().len(), 2);
        x.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: m("hello"), state: ModuleState::Running }));
        x.until(|r| r.iter().any(|q| q.body.to_string().contains("\"no\":true"))).await;
        x.idle().await;
        task.abort();
        assert_eq!((x.lines(), x.saved()), (vec![left], Value::Null));
    }

    // Модуль удалили мимо отказа роутера. Мутации: сверка ведёт и его заявку → строка на LTE; `start` снимает и
    // без каталога модулей; отказ роутера стирает заявку; панель оставляет `off` → красный.
    #[tokio::test]
    async fn ports_absent_module_is_forgotten() {
        let x = px().await;
        x.f.acl(|l, _| l.extend([ssh(), open("_WEBADMIN_PPPoE0", "gone", 2053), open("_WEBADMIN_PPPoE0", "gone", 2054)]));
        for n in [2053, 2054] {
            seed(&x, "gone", n).await;
        }
        x.go(Some(LTE), &[PPP, LTE]);
        // Каталог не прочитан: модуль может быть установлен.
        x.p.converge(None).await;
        let task = x.p.start(false);
        x.until(reads(1)).await;
        x.idle().await;
        task.abort();
        assert_eq!((x.posts(), x.lines().len(), x.w.store.get().ports.len()), (vec![], 3, 2));

        x.f.rule("access-list", Reply::Status("boom"));
        x.f.clear();
        let task = x.p.start(true);
        x.until(reads(2)).await;
        drop(x.p.0.st.lock().await);
        assert_eq!((x.lines().len(), x.w.store.get().ports.len()), (3, 2));
        assert!(warns().iter().any(|w| w.contains("gone") && w.contains("не закрыты") && w.contains("boom")));
        // Следующий повод доводит.
        x.f.clear_rules();
        x.go(Some(PPP), &[PPP]);
        x.until(|r| r.iter().filter(|q| q.method == "POST" && q.body.to_string().contains("\"no\":true")).count() >= 4).await;
        drop(x.p.0.st.lock().await);
        task.abort();
        assert_eq!((x.lines(), x.saved()), (vec![ssh()], Value::Null));
        only_lines(&x);

        seed(&x, "gone", 2053).await;
        x.f.acl(|l, _| l.push(open("USER", "gone", 2053)));
        x.p.close(tcp(2053)).await.unwrap();
        assert_eq!((x.lines(), x.saved()), (vec![ssh()], Value::Null));
    }

    // Снятие по метке, без заявки. Чужое, строка туннеля ядра и правленая человеком стоят; отказ по одной
    // строке другую не держит, и заявка на неё остаётся. Мутации: по заявкам, а не по меткам; метка другого
    // модуля; выход на первом отказе; заявка стирается и при отказе; правка человека снимается → красный.
    #[tokio::test]
    async fn ports_purge_by_label() {
        let x = px().await;
        let line = |acl: &str, module: &str, n: u16| open(acl, module, n);
        let tunnel = with(open("USER", "x", 81), json!({"description": "[awgm:t-abcdef]"}));
        let edited = with(line("USER", "hello", 82), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}));
        let acl = with(line("USER", "hello", 83), json!({"description": "[awgm:hello/srv-1]"}));
        let deny = with(line("USER", "hello", 84), json!({"action": "deny", "description": "[awgm:hello/srv-1]"}));
        let all = [ssh(), tunnel.clone(), edited.clone(), acl, deny.clone(), line("USER", "hello", 2053), line("USER", "hello", 2054), line("OLD", "hello", 2055), line("USER", "other", 2056)];
        x.f.acl(|l, _| *l = all.to_vec());
        for (who, n) in [("hello", 2053), ("hello", 2054), ("other", 2056)] {
            seed(&x, who, n).await;
        }
        x.f.rule("\"destination-port\":\"2053\"", Reply::Status("boom"));
        let left = vec![Unremoved { id: Some("список USER, port-tcp-2053".into()), why: boom() }];
        assert_eq!(x.p.purge(Some(&m("hello"))).await, Err(left));
        assert_eq!(x.lines(), [ssh(), tunnel.clone(), edited.clone(), deny.clone(), line("USER", "hello", 2053), line("USER", "other", 2056)]);
        assert_eq!(x.w.store.get().ports.keys().map(ToString::to_string).collect::<Vec<_>>(), ["tcp/2053", "tcp/2056"]);
        let w: Vec<_> = warns().into_iter().filter(|w| w.contains("оставлена")).collect();
        assert!(w.len() == 2 && w[0].contains("tcp/82") && w[1].contains("USER"), "{w:?}");
        // Без имени — любого модуля.
        x.f.clear_rules();
        x.p.purge(None).await.unwrap();
        assert_eq!((x.lines(), x.saved()), (vec![ssh(), tunnel, edited, deny], Value::Null));
        only_lines(&x);
    }

    // Нет ответа: дальше не идём, нетронутые заявки целы. Мутации: продолжать; заявки непройденных строк
    // стираются; чтение списка не вышло — `Ok` → красный.
    #[tokio::test]
    async fn ports_purge_stops_without_answer() {
        let x = px().await;
        for n in [2053, 2054] {
            x.opened(n).await;
        }
        x.f.clear();
        x.f.rule("access-list", Reply::Transport);
        let left = x.p.purge(None).await.unwrap_err();
        assert!(matches!(&left[..], [Unremoved { id: Some(_), why: GuestError::Timeout }]), "{left:?}");
        assert_eq!((x.posts().len(), x.w.store.get().ports.len()), (1, 2));
        x.f.clear_rules();
        x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
        assert!(x.p.purge(None).await.is_err());
        assert_eq!(x.w.store.get().ports.len(), 2);
    }

    // Удаление во время сверки. Мутация: `purge` без очереди → сверка вернула заявку, красный.
    #[tokio::test]
    async fn ports_purge_waits_for_converge() {
        let x = px().await;
        x.w.store.update(|d| { d.ports.insert(tcp(2053), PortClaim { module: m("hello"), on: on(&[]), closed: BTreeSet::new(), off: false }); Ok::<(), ()>(()) }).await.unwrap();
        x.f.rule("access-list", Reply::Delay(std::time::Duration::from_millis(50), Box::new(Reply::Ok)));
        let p = x.p.clone();
        let task = tokio::spawn(async move { p.converge(None).await });
        x.until(|r| r.iter().any(|q| q.method == "POST" && q.body.get("access-list").is_some())).await;
        x.p.purge(Some(&m("hello"))).await.unwrap();
        task.await.unwrap();
        assert_eq!((x.lines(), x.saved()), (vec![], Value::Null));
    }

    // Панель узнаёт о заявке, появившейся и снятой без смены состояния. Мутация: без публикации в `write` →
    // красный.
    #[tokio::test]
    async fn ports_claims_invalidate_panel() {
        let mut x = px().await;
        x.go(None, &[]);
        let told = |x: &mut P| std::iter::from_fn(|| x.tap.try_recv().ok()).filter(|e| **e == Event::Invalidated { resource: "ports".into(), reason: "changed".into() }).count();
        assert_eq!(x.put("hello", 2053).await.unwrap().0, PortState::NotApplied);
        assert_eq!(told(&mut x), 1);
        x.put("hello", 2053).await.unwrap();
        assert_eq!(told(&mut x), 0);
        x.delete("hello", 2053).await.unwrap();
        assert_eq!(told(&mut x), 1);
    }

    // Обрыв соединения посреди `PUT`. Мутация: `claim` без своей задачи → строки нет, красный.
    #[tokio::test]
    async fn ports_put_survives_dropped_request() {
        let x = px().await;
        x.f.rule("access-list", Reply::Delay(std::time::Duration::from_millis(50), Box::new(Reply::Ok)));
        let (p, f) = (x.p.clone(), x.f.clone());
        tokio::select! {
            _ = async { p.claim(&granted(), &m("hello"), tcp(2053)).await } => panic!("ответ раньше обрыва"),
            () = f.wait_reqs(|r| r.iter().any(|q| q.method == "POST" && q.body.get("access-list").is_some())) => {}
        }
        drop(x.p.0.st.lock().await);
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP]}}));
    }

    // Старт ядра: заявка из `core.json` доведена без `PUT`, заявка модуля, которого нет, снята. Мутации: задача не
    // запущена; WAN супервизора не передан → срок; `start(false)` → строка `gone` осталась — красный.
    #[tokio::test]
    async fn ports_applied_at_core_start() {
        use crate::ndms::hooks::SpoolLock;
        let f = FakeNdms::start(KN1810).await;
        f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        let d = TmpDir::new("ports-serve");
        let root = d.join("root");
        std::fs::create_dir_all(root.join("sys/class/net/ppp0")).unwrap();
        empty(&d.join("proc"));
        std::fs::write(d.join("core.json"), json!({"schema": 1, "ports": {"tcp/2053": {"module": "hello"}, "tcp/2054": {"module": "gone"}}}).to_string()).unwrap();
        let cfg = crate::ndms_config(&root, Some(f.addr()), None, Arc::new(SpoolLock::take(d.join("spool")).unwrap()));
        f.acl(|l, _| l.push(open("_WEBADMIN_PPPoE0", "gone", 2054)));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hello = crate::module::Found::Broken(crate::module::Broken { name: m("hello"), version: None, reason: "r".into() });
        let env = crate::TunnelEnv { modules: crate::module::Registry::new(vec![hello]).unwrap(), ..crate::test_env(&d) };
        let core = tokio::spawn(crate::serve_with(l, cfg, env, std::future::pending()));
        let bind = json!({"parse": "interface PPPoE0 ip access-group _WEBADMIN_PPPoE0 in"});
        tokio::time::timeout(std::time::Duration::from_secs(20), f.wait_post(&bind)).await.expect("порт не открыт");
        assert_eq!(f.acl(|l, _| l.clone()), [open("_WEBADMIN_PPPoE0", "hello", 2053)]);
        // Обычная остановка ждала бы 10 с конца сохранения: шины ndm у фейка нет.
        core.abort();
    }
}
