//! Публикации KeenDNS (право `publications`): заявка модуля — имя и пути на нём — живёт в `core.json`; ядро
//! ведёт за неё запись `ip http proxy <имя>` и таблицу входа. Свои записи — только имена из `owned`: поля под
//! метку у записи нет, чужая не правится и не снимается (B4). Поводы сверить записи — старт ядра, заявка,
//! отзыв и «Применить» (B7); показ состояния роутер читает, но ничего не меняет.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use awgm_proto::events::CoreEvent;
use awgm_proto::name::ModuleName;
use awgm_proto::ports::Proto;
use awgm_proto::publications::{Label, PathPrefix, PublicationState, PublicationView, Route, Target};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use super::Modules;
use super::install::unremoved;
use crate::bus::{Bus, Event};
use crate::data::CoreData;
use crate::grant::{self, Granted};
use crate::ingress::{Dest, Hop, Ingress, Table};
use crate::log;
use crate::ndms::facade::{GuestError, Ndms, Unremoved, guest_write};
use crate::ndms::httpproxy::{self, KeenDns, Record};
use crate::ndms::transport::RciError;
use crate::ndms::write::{WriteError, escape};
use crate::store::{Changed, StoreHandle};
use crate::sys::listen;
use crate::sys::nginx::Nginx;

const NO_KEENDNS: &str = "KeenDNS не настроен";
const FOREIGN: &str = "имя занято записью роутера";
const DRIFTED: &str = "запись в роутере удалили или изменили";
const UNCHECKED: &str = "публикация ещё не проверена";
const OWNERLESS: &str = "владельцев нет, запись ещё не снята";
const NO_RIGHT: &str = "владелец не установлен или без права publications";

/// Ключ инвалидации панели.
pub const RESOURCE: &str = "publications";

/// Раздел `core.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Published {
    /// Имена, чьи записи `ip http proxy` ведёт ядро: имя здесь раньше, чем запись в роутере.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub owned: BTreeSet<Label>,
    /// Пустого набора владельцев нет: с последней заявкой уходит и имя.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub claims: BTreeMap<Label, BTreeMap<ModuleName, Vec<Route>>>,
}

impl Published {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Published::default()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Путь, вложенный в него или накрывающий его — у другого модуля.
    Held(ModuleName),
    /// Имя занято записью роутера, заведённой не ядром.
    Foreign,
    /// Порт цели слушает процесс не этого модуля.
    Listening,
    /// Роутер не ответил или отказал: запись могла остаться, заявка на месте.
    Ndms(GuestError),
    Internal(String),
}

/// Данные страницы «Публикации» (B24).
#[derive(Debug, PartialEq)]
pub struct Overview {
    pub keendns: Option<KeenDns>,
    pub ssl: bool,
    pub items: Vec<Item>,
    pub foreign: Vec<Foreign>,
    /// Роутер не прочитан: `keendns`, `ssl` и `foreign` пусты поэтому, состояния — прежние.
    pub error: Option<String>,
}

/// Имя с заявками; без них — имя, чью запись роутер не дал снять.
#[derive(Debug, PartialEq)]
pub struct Item {
    pub name: Label,
    pub fqdn: Option<String>,
    pub state: PublicationState,
    pub reason: Option<String>,
    pub claims: BTreeMap<ModuleName, Vec<Route>>,
}

/// Чужая запись — только показать.
#[derive(Debug, PartialEq, Eq)]
pub struct Foreign {
    pub name: String,
    pub upstream: String,
}

#[derive(Clone)]
pub struct Publications(Arc<Inner>);

struct Inner {
    store: StoreHandle<CoreData>,
    bus: Bus,
    ndms: Ndms,
    modules: Modules,
    /// `/proc`.
    proc: PathBuf,
    ingress: Ingress,
    nginx: Nginx,
    /// Почему не вышла правка nginx (B26); пишется под замком `st`.
    unpatched: std::sync::Mutex<Option<String>>,
    /// Итог последнего сведения имён с заявками; под замком — чтение роутера, команды и запись `core.json`.
    st: Mutex<States>,
}

type States = BTreeMap<Label, Now>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Now {
    fqdn: Option<String>,
    /// Почему не применено; `None` — применено.
    why: Option<String>,
}

impl Now {
    fn new(fqdn: Option<String>, why: &str) -> Now {
        Now { fqdn, why: Some(why.to_owned()) }
    }

    fn state(&self) -> PublicationState {
        if self.why.is_none() { PublicationState::Applied } else { PublicationState::NotApplied }
    }
}

/// Одно чтение роутера.
struct Router {
    dns: Option<KeenDns>,
    ssl: bool,
    records: Vec<Record>,
}

/// Отказ чтения — текстом.
type Seen = Result<Router, String>;

impl Router {
    /// Имя — как есть: NDMS приводит имена записей к нижнему регистру (стенд 26.12), `Label` и так строчный.
    fn record(&self, name: &Label) -> Option<&Record> {
        self.records.iter().find(|r| r.name == name.as_str())
    }

    fn stands(&self, name: &Label, port: u16) -> bool {
        self.record(name).is_some_and(|r| httpproxy::matches(r, port))
    }

    /// Каким имя станет, когда его запись будет на месте.
    fn aim(&self, name: &Label, owned: bool) -> Now {
        let Some(dns) = &self.dns else { return Now::new(None, NO_KEENDNS) };
        let fqdn = Some(format!("{name}.{}", dns.name));
        if !owned && self.record(name).is_some() { Now::new(fqdn, FOREIGN) } else { Now { fqdn, why: None } }
    }
}

impl Publications {
    pub fn new(store: StoreHandle<CoreData>, bus: Bus, ndms: Ndms, modules: Modules, proc: PathBuf, ingress: Ingress, nginx: Nginx) -> Publications {
        Publications(Arc::new(Inner { store, bus, ndms, modules, proc, ingress, nginx, unpatched: Default::default(), st: Mutex::default() }))
    }

    /// Сведение на старте. `read` — каталог модулей прочитан: заявки модулей, которых в нём нет или у которых
    /// нет права, снимаются. Событий модулей задача не слушает: остановка и падение ничего не снимают (B9).
    pub fn start(&self, read: bool) -> JoinHandle<()> {
        let i = self.0.clone();
        tokio::spawn(async move {
            let mut st = i.st.lock().await;
            if read {
                i.forget_barred(&mut st).await;
            }
            i.converge(&mut st).await;
        })
    }

    /// `PUT /publications/{name}`: весь набор путей модуля на имени. `Ok` — заявка сохранена, действует ли она —
    /// в состоянии (B8).
    pub async fn claim(&self, _g: &Granted<grant::Publications>, by: &ModuleName, name: Label, routes: Vec<Route>) -> Result<PublicationView, Refusal> {
        let (i, by) = (self.0.clone(), by.clone());
        detached(async move { i.claim(by, name, routes).await }).await
    }

    /// `DELETE /publications/{name}`; заявки нет — успех.
    pub async fn release(&self, _g: &Granted<grant::Publications>, by: &ModuleName, name: &Label) -> Result<(), Refusal> {
        let (i, by, name) = (self.0.clone(), by.clone(), name.clone());
        detached(async move { refused_by(i.withdraw(&mut *i.st.lock().await, Some(&by), |n| *n == name).await) }).await
    }

    /// Отозвать все заявки модуля: сброс. Модуль работает — ничего не делает: в сбросе ему откажут.
    pub async fn forget(&self, by: &ModuleName) -> Result<(), Refusal> {
        let (i, by) = (self.0.clone(), by.clone());
        detached(async move {
            let mut st = i.st.lock().await;
            if i.modules.pid(by.as_str()).is_some() { Ok(()) } else { refused_by(i.withdraw(&mut st, Some(&by), |_| true).await) }
        })
        .await
    }

    /// Отозвать все заявки модуля и снять записи, оставшиеся без владельцев: удаление. Без имени — всех модулей
    /// и все записи из `owned` (`cleanup`).
    pub async fn purge(&self, of: Option<&ModuleName>) -> Result<(), Vec<Unremoved>> {
        let (i, of) = (self.0.clone(), of.cloned());
        let r = tokio::spawn(async move {
            let mut st = i.st.lock().await;
            let mut left = i.withdraw(&mut st, of.as_ref(), |_| true).await;
            // `cleanup`: правка nginx снимается и тогда, когда роутер не дал снять заявки.
            if of.is_none() && let Err(e) = i.nginx.sync(false).await {
                left.push(Unremoved { id: Some("правка nginx".into()), why: GuestError::Internal(e) });
            }
            left
        })
        .await;
        let left = r.unwrap_or_else(|e| vec![Unremoved { id: None, why: GuestError::Internal(e.to_string()) }]);
        if left.is_empty() { Ok(()) } else { Err(left) }
    }

    /// Модуль удаляют мимо отказа роутера: заявки стёрты, имя остаётся в `owned` — запись снимет следующее
    /// сведение.
    pub async fn shut(&self, by: &ModuleName) -> Result<(), String> {
        let (mut st, by) = (self.0.st.lock().await, by.clone());
        self.0.write(move |p| drop_claims(p, Some(&by), |_| true)).await?;
        self.0.serve(&mut st);
        self.0.patch_nginx(&st).await;
        Ok(())
    }

    /// «Снять» в панели: заявки всех владельцев имени. `false` — имени в реестре нет.
    pub async fn unpublish(&self, name: &Label) -> Result<bool, Refusal> {
        let (i, name) = (self.0.clone(), name.clone());
        detached(async move { i.unpublish(name).await }).await
    }

    /// Заявки с владельцем; `Some` — только этого модуля.
    pub async fn list(&self, of: Option<&ModuleName>) -> Vec<(ModuleName, PublicationView)> {
        let own = |m: &ModuleName| of.is_none_or(|o| o == m);
        // Мимо очереди: молчащий роутер держал бы и того, кому показать нечего.
        if !self.0.store.get().publications.claims.values().flat_map(BTreeMap::keys).any(own) {
            return Vec::new();
        }
        let st = self.0.st.lock().await;
        let (seen, d) = (self.0.see().await, self.0.store.get());
        let mut out = Vec::new();
        for (name, claims) in &d.publications.claims {
            let now = self.0.look(name, &st, &seen);
            out.extend(claims.iter().filter(|(m, _)| own(m)).map(|(m, routes)| (m.clone(), self.0.view(name, &now, routes.clone()))));
        }
        out
    }

    pub async fn overview(&self) -> Overview {
        let st = self.0.st.lock().await;
        let (seen, d) = (self.0.see().await, self.0.store.get());
        let p = &d.publications;
        let items = p.claims.keys().chain(&p.owned).collect::<BTreeSet<_>>().into_iter().map(|name| {
            let claims = p.claims.get(name).cloned().unwrap_or_default();
            let now = if claims.is_empty() { Now::new(None, OWNERLESS) } else { self.0.look(name, &st, &seen) };
            let (state, reason) = (now.state(), now.why.or_else(|| self.0.unpatched(claims.values().flatten())));
            Item { name: name.clone(), state, fqdn: now.fqdn, reason, claims }
        });
        let items = items.collect();
        match seen {
            Ok(r) => {
                let foreign = r.records.iter().filter(|x| !p.owned.iter().any(|o| o.as_str() == x.name));
                let foreign = foreign.map(|x| Foreign { name: x.name.clone(), upstream: upstream(x) }).collect();
                Overview { keendns: r.dns, ssl: r.ssl, items, foreign, error: None }
            }
            Err(e) => Overview { keendns: None, ssl: false, items, foreign: Vec::new(), error: Some(e) },
        }
    }

    /// «Применить»: полное сведение и его итог.
    pub async fn apply(&self) -> Overview {
        let i = self.0.clone();
        // Отмена — только вместе с рантаймом: ядро останавливается.
        let _ = tokio::spawn(async move { i.converge(&mut *i.st.lock().await).await }).await;
        self.overview().await
    }
}

/// В своей задаче: обрыв соединения не разрывает команду, запись о ней и таблицу входа.
async fn detached<T: Send + 'static>(f: impl Future<Output = Result<T, Refusal>> + Send + 'static) -> Result<T, Refusal> {
    tokio::spawn(f).await.unwrap_or_else(|e| Err(Refusal::Internal(e.to_string())))
}

fn refused_by(left: Vec<Unremoved>) -> Result<(), Refusal> {
    left.into_iter().next().map_or(Ok(()), |u| Err(Refusal::Ndms(u.why)))
}

fn view(name: &Label, now: &Now, routes: Vec<Route>) -> PublicationView {
    PublicationView { name: name.clone(), fqdn: now.fqdn.clone(), state: now.state(), reason: now.why.clone(), routes }
}

/// Куда ведёт чужая запись: `http://192.168.0.1:2222`.
fn upstream(r: &Record) -> String {
    let s = |k: &str| r.raw["upstream"][k].as_str().unwrap_or_default();
    format!("{}://{}:{}", s("proto"), s("upstream"), s("port"))
}

fn long<'a>(routes: impl IntoIterator<Item = &'a Route>) -> bool {
    routes.into_iter().any(|r| r.long_uploads)
}

/// `a` — тот же путь, что `b`, или накрывает его: по границе сегмента, как у входа.
fn covers(a: &PathPrefix, b: &PathPrefix) -> bool {
    a.as_str() == "/" || b.as_str().strip_prefix(a.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Стереть заявки `of` (`None` — всех) на именах `which`; имя без владельцев уходит из заявок.
fn drop_claims(p: &mut Published, of: Option<&ModuleName>, which: impl Fn(&Label) -> bool) {
    p.claims.retain(|n, c| {
        if which(n) {
            c.retain(|m, _| of.is_some_and(|o| o != m));
        }
        !c.is_empty()
    });
}

impl Inner {
    async fn claim(&self, by: ModuleName, name: Label, routes: Vec<Route>) -> Result<PublicationView, Refusal> {
        let mut st = self.st.lock().await;
        let d = self.store.get();
        let theirs = d.publications.claims.get(&name).into_iter().flatten().filter(|(m, _)| **m != by);
        for (m, held) in theirs {
            let meets = |r: &Route| held.iter().any(|h| covers(&h.path_prefix, &r.path_prefix) || covers(&r.path_prefix, &h.path_prefix));
            if routes.iter().any(meets) {
                return Err(Refusal::Held(m.clone()));
            }
        }
        if self.foreign(&by, &routes).await.map_err(Refusal::Internal)? {
            return Err(Refusal::Listening);
        }
        let seen = self.see().await;
        if !d.publications.owned.contains(&name) && seen.as_ref().is_ok_and(|r| r.record(&name).is_some()) {
            return Err(Refusal::Foreign);
        }
        let (n, set) = (name.clone(), routes.clone());
        self.write(move |p| drop(p.claims.entry(n).or_default().insert(by, set))).await.map_err(Refusal::Internal)?;
        self.settle(&mut st, Some(&name), seen).await;
        Ok(self.view(&name, &st[&name], routes))
    }

    /// Порт хоть одной цели слушает не этот модуль. Сам вход до первого пути не слушает, но станет: цель на него —
    /// петля.
    async fn foreign(&self, by: &ModuleName, routes: &[Route]) -> Result<bool, String> {
        for r in routes {
            let Target::Port(port) = r.target else { continue };
            if port.get() == self.ingress.port() {
                return Ok(true);
            }
            let (proc, group) = (self.proc.clone(), self.modules.pid(by.as_str()));
            let r = tokio::task::spawn_blocking(move || listen::foreign_listener(&proc, Proto::Tcp, port, group)).await;
            if r.unwrap_or_else(|e| Err(e.into())).map_err(|e| format!("кто слушает порт {port}: {e}"))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Модуля нет или он без права `publications`. Манифест не прочитан — право могло быть.
    fn barred(&self, m: &ModuleName) -> bool {
        let man = self.modules.manifest(m.as_str());
        !self.modules.has(m) || man.is_some_and(|x| Granted::<grant::Publications>::from_manifest(&x).is_none())
    }

    /// Заявки модулей, которых уже нет или у которых нет права. Не вышло — `W`: повторит следующий старт, а
    /// панель такую заявку показывает и снимает.
    async fn forget_barred(&self, st: &mut States) {
        let gone: BTreeSet<ModuleName> = self.store.get().publications.claims.values().flat_map(BTreeMap::keys).filter(|m| self.barred(m)).cloned().collect();
        for m in gone {
            let left = self.withdraw(st, Some(&m), |_| true).await;
            if left.is_empty() {
                log::warn(format_args!("модуль {m} не установлен или без права publications: его публикации сняты"));
            } else {
                let silent = left.iter().any(|u| !matches!(u.why, GuestError::Rejected(_)));
                log::warn(format_args!("модуль {m} не установлен или без права publications, его публикации не сняты: {}", escape(&unremoved(left).message)));
                // Роутер молчит: каждый следующий модуль ждал бы под замком столько же.
                if silent {
                    break;
                }
            }
        }
    }

    async fn see(&self) -> Seen {
        let read = async {
            let (records, ssl) = self.ndms.proxy_records().await?;
            Ok::<_, RciError>(Router { dns: self.ndms.keendns().await?, ssl, records })
        };
        read.await.map_err(|e| e.to_string())
    }

    /// Полное сведение (B6): имена с заявками, затем записи без владельцев.
    async fn converge(&self, st: &mut States) {
        let seen = self.see().await;
        if !self.settle(st, None, seen).await {
            return;
        }
        let d = self.store.get();
        let left = self.withdraw(st, None, |n| !d.publications.claims.contains_key(n)).await;
        if !left.is_empty() {
            log::warn(format_args!("записи публикаций без владельцев не сняты: {}", escape(&unremoved(left).message)));
        }
    }

    /// Свести имена с заявками; `Some` — одно это. `false` — роутер молчит.
    async fn settle(&self, st: &mut States, of: Option<&Label>, mut seen: Seen) -> bool {
        let (d, port) = (self.store.get(), self.ingress.port());
        let (mut next, mut todo) = (st.clone(), Vec::new());
        for name in d.publications.claims.keys().filter(|n| of.is_none_or(|o| o == *n)) {
            let was = st.get(name);
            let now = match &seen {
                Ok(r) => {
                    let now = r.aim(name, d.publications.owned.contains(name));
                    if now.why.is_none() && !r.stands(name, port) {
                        todo.push(name.clone());
                    }
                    now
                }
                // Запись, которую видели, от ошибки чтения не пропала.
                Err(_) if was.is_some_and(|w| w.why.is_none()) => continue,
                Err(e) => Now::new(was.and_then(|w| w.fqdn.clone()), e),
            };
            next.insert(name.clone(), now);
        }
        // Адрес занимается до команд: запись на закрытый порт дала бы посетителям 502.
        if let Err(e) = self.ingress.set(self.table(&next)) {
            next.values_mut().filter(|n| n.why.is_none()).for_each(|n| n.why = Some(e.clone()));
            todo.clear();
        }
        // Отказ роутера в журнале уже есть (`warn_rejected`).
        let mut told = BTreeSet::new();
        for name in todo {
            let owned = d.publications.owned.contains(&name);
            let mut now = match &seen {
                // Перечитано после чужой неудачи: имя мог занять человек.
                Ok(r) => r.aim(&name, owned),
                // Роутер замолчал — остальным именам команд нет.
                Err(e) => Now::new(next[&name].fqdn.clone(), e),
            };
            if now.why.is_none() && let Err(e) = self.put(&name).await {
                now.why = match e {
                    Put::File(e) => Some(e),
                    Put::Ndms(e) => {
                        let why = e.to_string();
                        if matches!(e, WriteError::Status { .. }) {
                            told.insert(name.clone());
                        }
                        seen = self.see().await;
                        let gone = seen.as_ref().is_ok_and(|r| r.record(&name).is_none());
                        let ours = match guest_write(e) {
                            // Команда не ушла: наша запись — только прежняя.
                            GuestError::Unavailable(_) => owned && !gone,
                            // Отказ бывает и по одному полю, а запись при этом заводится (стенд 26.12).
                            GuestError::Rejected(_) => !gone,
                            // Ответа нет: запись могла лечь.
                            _ => true,
                        };
                        // Имя не наше: запись, которую под ним заведёт человек, не трогаем.
                        if !ours {
                            let n = name.clone();
                            let disown = move |p: &mut Published| {
                                p.owned.remove(&n);
                            };
                            if let Err(e) = self.save(disown).await {
                                log::warn(format_args!("публикация {name}: {}", escape(&e)));
                            }
                        }
                        let stands = ours && seen.as_ref().is_ok_and(|r| r.stands(&name, port));
                        (!stands).then_some(why)
                    }
                };
            }
            next.insert(name, now);
        }
        self.tell(st, &next, &told);
        *st = next;
        self.serve(st);
        self.patch_nginx(st).await;
        seen.is_ok()
    }

    /// Имя — в `owned` раньше команды: запись, о которой ядро забыло, осталась бы ничьей.
    async fn put(&self, name: &Label) -> Result<(), Put> {
        let n = name.clone();
        let own = |p: &mut Published| {
            p.owned.insert(n);
        };
        // Панель узнает об имени со сменой его состояния.
        self.save(own).await.map_err(Put::File)?;
        self.ndms.proxy_publish(name, self.ingress.port()).await.map_err(Put::Ndms)
    }

    /// Отозвать заявки `of` (`None` — всех) на именах `which`. Имя остаётся без владельцев — сначала снимается
    /// запись, потом заявка и имя в `owned` одной записью файла: роутер отказал — заявка на месте. Отказ по
    /// одному имени остальных не держит; нет ответа или связи — дальше не идём.
    async fn withdraw(&self, st: &mut States, of: Option<&ModuleName>, which: impl Fn(&Label) -> bool) -> Vec<Unremoved> {
        let d = self.store.get();
        let p = &d.publications;
        let owners = |n: &Label| p.claims.get(n).into_iter().flat_map(BTreeMap::keys);
        // Имя без владельцев — не модуля: его снимают только «всех».
        let ours = |n: &Label| which(n) && of.is_none_or(|o| owners(n).any(|m| m == o));
        let (mut gone, mut left) = (BTreeSet::new(), Vec::new());
        for name in p.claims.keys().chain(&p.owned).filter(|n| ours(n)).collect::<BTreeSet<_>>() {
            let last = of.is_none_or(|o| owners(name).all(|m| m == o));
            if last
                && p.owned.contains(name)
                && let Err(e) = self.ndms.proxy_unpublish(name).await
            {
                let why = guest_write(e);
                let refused = matches!(why, GuestError::Rejected(_));
                left.push(Unremoved { id: Some(format!("публикация {name}")), why });
                if refused {
                    continue;
                }
                break;
            }
            gone.insert(name.clone());
        }
        let (of, changed) = (of.cloned(), !gone.is_empty());
        let wrote = self.write(move |p| {
            drop_claims(p, of.as_ref(), |n| gone.contains(n));
            p.owned.retain(|n| !gone.contains(n) || p.claims.contains_key(n));
        });
        match wrote.await {
            Ok(()) => {
                self.serve(st);
                if changed {
                    self.patch_nginx(st).await;
                }
            }
            Err(e) => left.push(Unremoved { id: None, why: GuestError::Internal(e) }),
        }
        left
    }

    async fn unpublish(&self, name: Label) -> Result<bool, Refusal> {
        let mut st = self.st.lock().await;
        let d = self.store.get();
        let owners = d.publications.claims.get(&name);
        if owners.is_none() && !d.publications.owned.contains(&name) {
            return Ok(false);
        }
        refused_by(self.withdraw(&mut st, None, |n| *n == name).await)?;
        self.notify(&name, owners.into_iter().flat_map(BTreeMap::keys), PublicationState::Removed);
        Ok(true)
    }

    /// Состояние по чтению, без правок: «применено» — запись на месте и вход имя обслуживает.
    fn look(&self, name: &Label, st: &States, seen: &Seen) -> Now {
        let was = st.get(name).cloned().unwrap_or_else(|| Now::new(None, UNCHECKED));
        // Вход такое имя не обслуживает (`table`).
        if self.store.get().publications.claims.get(name).is_some_and(|c| c.keys().all(|m| self.barred(m))) {
            return Now::new(was.fqdn, NO_RIGHT);
        }
        let Ok(r) = seen else { return was };
        let now = r.aim(name, self.store.get().publications.owned.contains(name));
        if now.why.is_some() {
            return now;
        }
        let why = match was.why {
            // Имя KeenDNS сменили: новое вход узнает при сведении.
            None if was.fqdn != now.fqdn => UNCHECKED.to_owned(),
            None if r.stands(name, self.ingress.port()) => return now,
            None => DRIFTED.to_owned(),
            // Прежняя причина ушла, но сведения после неё не было.
            Some(w) if w == NO_KEENDNS || w == FOREIGN => UNCHECKED.to_owned(),
            Some(w) => w,
        };
        Now { fqdn: now.fqdn, why: Some(why) }
    }

    /// Пути применённых имён. Модулю без права вход не служит, даже если роутер не дал снять его заявку.
    fn table(&self, st: &States) -> Table {
        let d = self.store.get();
        let hop = |m: &ModuleName, r: &Route| {
            let dest = match &r.target {
                Target::Unix(sock) => Dest::Unix(self.modules.run_dir(m)?.join(sock)),
                Target::Port(n) => Dest::Port(*n),
            };
            Some(Hop { prefix: r.path_prefix.to_string(), owner: m.clone(), dest })
        };
        let served = st.iter().filter(|(_, now)| now.why.is_none()).filter_map(|(name, now)| {
            let claims = d.publications.claims.get(name)?.iter().filter(|(m, _)| !self.barred(m));
            let hops = claims.flat_map(|(m, routes)| routes.iter().filter_map(move |r| hop(m, r)));
            Some((now.fqdn.as_ref()?.to_ascii_lowercase(), hops.collect()))
        });
        Table(served.collect())
    }

    /// Таблица входа — по нынешним заявкам и состояниям; состояния имён без заявок забываются.
    fn serve(&self, st: &mut States) {
        let d = self.store.get();
        st.retain(|n, _| d.publications.claims.contains_key(n));
        if let Err(e) = self.ingress.set(self.table(st)) {
            log::warn(format_args!("публикации: {e}"));
        }
    }

    /// Правка nginx — по заявкам, а не по состояниям. Отказ состояний не меняет: он в причине имён с долгими
    /// закачками, событием их владельцам и строкой `W` на смену.
    async fn patch_nginx(&self, st: &States) {
        let d = self.store.get();
        let claims = d.publications.claims.values().flatten().filter(|(m, _)| !self.barred(m));
        let want = long(claims.flat_map(|(_, routes)| routes));
        let failed = self.nginx.sync(want).await.err();
        let mut was = crate::module::lock(&self.unpatched);
        if *was != failed {
            if let Some(e) = &failed {
                log::warn(format_args!("долгие закачки не действуют: {}", escape(e)));
            }
            *was = failed;
            for (name, claims) in d.publications.claims.iter().filter(|(n, _)| st.get(n).is_some_and(|now| now.why.is_none())) {
                self.notify(name, claims.iter().filter(|(_, routes)| long(*routes)).map(|(m, _)| m), PublicationState::Applied);
            }
            self.invalidate();
        }
    }

    /// Причина у применённого имени с путями `routes`.
    fn unpatched<'a>(&self, routes: impl IntoIterator<Item = &'a Route>) -> Option<String> {
        if long(routes) { crate::module::lock(&self.unpatched).clone() } else { None }
    }

    fn view(&self, name: &Label, now: &Now, routes: Vec<Route>) -> PublicationView {
        let mut v = view(name, now, routes);
        v.reason = v.reason.or_else(|| self.unpatched(&v.routes));
        v
    }

    /// Смены состояния — в журнал, владельцам и панели; `told` — отказ в журнале уже есть.
    fn tell(&self, was: &States, next: &States, told: &BTreeSet<Label>) {
        let d = self.store.get();
        let mut changed = false;
        for (name, now) in next.iter().filter(|(n, now)| was.get(n) != Some(now)) {
            changed = true;
            if let Some(why) = &now.why {
                let why = if told.contains(name) { "роутер отказал" } else { why };
                log::warn(format_args!("публикация {name} не действует: {}", escape(why)));
            }
            self.notify(name, d.publications.claims.get(name).into_iter().flat_map(BTreeMap::keys), now.state());
        }
        if changed {
            self.invalidate();
        }
    }

    fn notify<'a>(&self, name: &Label, owners: impl Iterator<Item = &'a ModuleName>, state: PublicationState) {
        for m in owners {
            self.bus.publish(Event::Module { to: m.clone(), event: CoreEvent::PublicationChanged { name: name.clone(), state } });
        }
    }

    fn invalidate(&self) {
        self.bus.publish(Event::Invalidated { resource: RESOURCE.to_owned(), reason: "changed".to_owned() });
    }

    /// `true` — файл изменился.
    async fn save(&self, f: impl FnOnce(&mut Published) + Send + 'static) -> Result<bool, String> {
        let r = self.store.update(move |c| {
            f(&mut c.publications);
            Ok::<(), std::convert::Infallible>(())
        });
        Ok(r.await.map_err(|e| format!("core.json: {e}"))? == Changed::Written)
    }

    async fn write(&self, f: impl FnOnce(&mut Published) + Send + 'static) -> Result<(), String> {
        if self.save(f).await? {
            self.invalidate();
        }
        Ok(())
    }
}

/// Отказ `put`: имя не записано — команды не было.
enum Put {
    File(String),
    Ndms(WriteError),
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::num::NonZeroU16;
    use std::time::Duration;

    use awgm_devkit::KN1810;
    use awgm_proto::events::ModuleState;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc;

    use super::*;
    use crate::data::CORE_SCHEMA;
    use crate::grant::{granted, manifest};
    use crate::module::proxy::tests::{head, soon};
    use crate::module::{Installed, Source};
    use crate::sys::listen::tests::{process, socket};
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::world::{World, test_world};

    /// Группа процесса модуля `hello`; у прочих процесса нет.
    const GROUP: i32 = 41;
    const HTTP: &str = "/rci/show/rc/ip/http";
    const APPLIED: (PublicationState, Option<String>) = (PublicationState::Applied, None);
    const FAIL: Reply = Reply::Http { status: 500, detail: "0x1" };

    struct P {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        p: Publications,
        tap: mpsc::UnboundedReceiver<Arc<Event>>,
    }

    fn m(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    fn l(s: &str) -> Label {
        s.parse().unwrap()
    }

    fn to(path: &str, target: Target) -> Route {
        Route { path_prefix: path.parse().unwrap(), target, long_uploads: false }
    }

    /// Пути на порт 8080, который никто не слушает.
    fn paths(a: &[&str]) -> Vec<Route> {
        a.iter().map(|p| to(p, Target::Port(NonZeroU16::new(8080).unwrap()))).collect()
    }

    fn publish(name: &str) -> Value {
        httpproxy::publish(&l(name), 9009)
    }

    /// Запись после `publish`: `auth` в ней нет.
    fn record(name: &str) -> Value {
        let mut v = publish(name)["ip"]["http"]["proxy"][name].take();
        v.as_object_mut().unwrap().remove("auth");
        v
    }

    fn not(why: &str) -> (PublicationState, Option<String>) {
        (PublicationState::NotApplied, Some(why.to_owned()))
    }

    fn boom() -> GuestError {
        GuestError::Rejected(vec![(0, "boom".into())])
    }

    fn installed(name: &str, caps: &[&str]) -> Installed {
        let mut man = manifest(caps);
        man.name = m(name);
        Installed { manifest: Arc::new(man), dir: PathBuf::new(), source: Source::Disk, bare: false }
    }

    fn modules() -> Modules {
        let ms = Modules::fixed(["hello", "other", "third"].map(|n| (installed(n, &["publications"]), (n == "hello").then_some(GROUP))).into());
        for n in ["hello", "other", "third"] {
            crate::module::lock(&ms.x.reg.slot(n).unwrap().sh).state = ModuleState::Running;
        }
        ms
    }

    /// Роутер с именем `h.keenetic.pro`, записей нет, порты никто не слушает.
    async fn px() -> P {
        let f = FakeNdms::start(KN1810).await;
        f.ndns(Some(("h", "keenetic.pro")));
        let d = TmpDir::new("publications");
        let (w, ..) = test_world(&f, &d).await;
        let p = crate::testutil::publications(&w, modules());
        let tap = w.bus.tap();
        crate::log::take_lines();
        P { f, d, w, p, tap }
    }

    impl P {
        async fn put(&self, by: &str, name: &str, routes: Vec<Route>) -> Result<(PublicationState, Option<String>), Refusal> {
            self.p.claim(&granted(), &m(by), l(name), routes.clone()).await.map(|v| {
                assert_eq!((&v.name, v.routes), (&l(name), routes));
                (v.state, v.reason)
            })
        }

        async fn delete(&self, by: &str, name: &str) -> Result<(), Refusal> {
            self.p.release(&granted(), &m(by), &l(name)).await
        }

        /// Имя `cloud` модуля `hello` действует.
        async fn cloud(&self, a: &[&str]) {
            assert_eq!(self.put("hello", "cloud", paths(a)).await, Ok(APPLIED));
        }

        async fn state(&self, name: &str) -> (PublicationState, Option<String>) {
            let i = self.p.overview().await.items.into_iter().find(|i| i.name == l(name)).expect("имени нет");
            (i.state, i.reason)
        }

        /// «Применить», пока имя не заработает: копию закрытого слушателя на миг держит процесс, который запускает
        /// параллельный тест.
        async fn applied(&self, name: &str) {
            soon(async {
                loop {
                    let o = self.p.apply().await;
                    let i = o.items.into_iter().find(|i| i.name == l(name)).expect("имени нет");
                    match i.reason {
                        None => return,
                        Some(w) => assert!(w.starts_with("порт входа занят"), "{w}"),
                    }
                }
            })
            .await;
        }

        fn posts(&self) -> Vec<Value> {
            self.f.posts().into_iter().filter(|p| !awgm_devkit::is_save(p)).collect()
        }

        fn records(&self) -> Value {
            self.f.proxies(|p| Value::Object(p.clone()))
        }

        /// Раздел в файле.
        fn saved(&self) -> Value {
            serde_json::from_slice::<Value>(&std::fs::read(self.d.join("core.json")).unwrap()).unwrap()["publications"].clone()
        }

        /// Кто заявил имя — по файлу.
        fn owners(&self, name: &str) -> Vec<String> {
            self.saved()["claims"][name].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default()
        }

        fn inode(&self) -> u64 {
            use std::os::unix::fs::MetadataExt;
            // Запись атомарная: у нового содержимого — новый файл.
            std::fs::metadata(self.d.join("core.json")).unwrap().ino()
        }

        async fn seed(&self, p: Published) {
            self.w.store.update(move |c| { c.publications = p; Ok::<(), ()>(()) }).await.unwrap();
        }

        /// События публикаций модулям с прошлого вызова и число инвалидаций панели.
        fn events(&mut self) -> (Vec<(String, String, PublicationState)>, usize) {
            let (mut out, mut told) = (Vec::new(), 0);
            while let Ok(e) = self.tap.try_recv() {
                match &*e {
                    Event::Module { to, event: CoreEvent::PublicationChanged { name, state } } => out.push((to.to_string(), name.to_string(), *state)),
                    Event::Core(CoreEvent::PublicationChanged { .. }) => panic!("событие всем модулям"),
                    Event::Invalidated { resource, .. } if resource == "publications" => told += 1,
                    _ => {}
                }
            }
            (out, told)
        }

        async fn until_post(&self) {
            soon(self.f.wait_reqs(|r| r.iter().any(|q| q.method == "POST" && q.body.get("ip").is_some()))).await;
        }

        /// Что ответил вход: тело либо код.
        async fn get(&self, host: &str, path: &str) -> String {
            let addr = self.p.0.ingress.local_addr().expect("вход не слушает");
            let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
            c.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut b = String::new();
            soon(c.read_to_string(&mut b)).await.unwrap();
            let (h, body) = b.split_once("\r\n\r\n").expect("нет ответа");
            if body.is_empty() { h.split(' ').nth(1).unwrap().to_owned() } else { body.to_owned() }
        }

        /// Новое ядро на тех же файлах.
        fn restart(&mut self) {
            self.w.store = crate::store::load::<CoreData>(self.d.join("core.json"), CORE_SCHEMA, |m| log::warn(m)).unwrap();
            self.p = crate::testutil::publications(&self.w, modules());
        }
    }

    /// Цель на порту, отвечающая `tag`.
    async fn target(tag: &'static str) -> Target {
        let s = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = NonZeroU16::new(s.local_addr().unwrap().port()).unwrap();
        tokio::spawn(async move {
            loop {
                let (mut c, _) = s.accept().await.unwrap();
                head(&mut c).await;
                c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{tag}", tag.len()).as_bytes()).await.unwrap();
            }
        });
        Target::Port(port)
    }

    fn warns() -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect()
    }

    const CLOUD: &str = "cloud.h.keenetic.pro";

    // B4, B5. Мутации: пустой раздел пишется; без `deny_unknown_fields`; `owned` без `default` → красный.
    #[test]
    fn publications_core_json_form() {
        let body = json!({"owned": ["cloud"], "claims": {"cloud": {"hello": [{"pathPrefix": "/a", "target": {"unix": "x.sock"}}]}}});
        let c: CoreData = serde_json::from_value(json!({"schema": 1, "publications": body})).unwrap();
        assert_eq!(c.publications.claims[&l("cloud")][&m("hello")], [to("/a", Target::Unix("x.sock".into()))]);
        assert_eq!(serde_json::to_value(&c).unwrap()["publications"], body);
        assert_eq!(serde_json::to_value(CoreData::default()).unwrap().get("publications"), None);
        let part = |v: Value| serde_json::from_value::<CoreData>(json!({"schema": 1, "publications": v}));
        assert_eq!(serde_json::to_value(part(json!({"owned": ["a"]})).unwrap()).unwrap()["publications"], json!({"owned": ["a"]}));
        assert!(part(json!({"claims": {}})).is_ok());
        for bad in [json!({"own": []}), json!({"owned": ["Admin"]}), json!({"claims": {"a.b": {}}})] {
            assert!(part(bad.clone()).is_err(), "{bad}");
        }
    }

    // B1, B4. Мутация: `owned` после команды → красный.
    #[tokio::test]
    async fn publications_claim_writes_owned_before_record() {
        let x = px().await;
        x.f.rule("proxy", Reply::Delay(Duration::from_secs(60), Box::new(Reply::Ok)));
        let p = x.p.clone();
        let claim = tokio::spawn(async move { p.claim(&granted(), &m("hello"), l("cloud"), paths(&["/a"])).await });
        x.until_post().await;
        // Роутер ещё не ответил.
        assert_eq!(x.posts(), [publish("cloud")]);
        let claims = json!({"cloud": {"hello": [{"pathPrefix": "/a", "target": {"port": 8080}}]}});
        assert_eq!(x.saved(), json!({"owned": ["cloud"], "claims": claims}));
        assert!(!claim.is_finished());
    }

    // Review Focus 1. Мутации: «переиспользовать» совместимую запись; сведение не смотрит `owned`; отзыв снимает и
    // имя не из `owned` → красный.
    #[tokio::test]
    async fn publications_foreign_record_untouched() {
        let x = px().await;
        let theirs = json!({"cloud": record("cloud"), "nas": {"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}, "auth": true}});
        // Заявка раньше чужой записи: KeenDNS ещё не настроен.
        x.f.ndns(None);
        assert_eq!(x.put("hello", "nas", paths(&["/"])).await, Ok(not(NO_KEENDNS)));
        x.f.ndns(Some(("h", "keenetic.pro")));
        x.f.proxies(|p| *p = theirs.as_object().unwrap().clone());
        assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Err(Refusal::Foreign));
        let o = x.p.apply().await;
        assert_eq!(o.items.iter().map(|i| (i.name.as_str(), i.reason.as_deref())).collect::<Vec<_>>(), [("nas", Some(FOREIGN))]);
        assert_eq!(o.foreign.len(), 2);
        assert_eq!(x.p.unpublish(&l("cloud")).await, Ok(false));
        x.delete("hello", "nas").await.unwrap();
        x.f.proxies(|p| p.remove("nas"));
        assert_eq!(x.put("hello", "nas", paths(&["/"])).await, Ok(APPLIED));
        x.f.proxies(|p| p.insert("nas2".into(), theirs["nas"].clone()));
        x.p.purge(None).await.unwrap();
        assert_eq!(x.posts(), [publish("nas"), httpproxy::unpublish(&l("nas"))]);
        assert_eq!(x.records(), json!({"cloud": theirs["cloud"], "nas2": theirs["nas"]}));
        assert_eq!(x.saved(), Value::Null);
    }

    // B6. Мутация: не сравнивать поля → красный.
    #[tokio::test]
    async fn publications_own_drift_restored() {
        let x = px().await;
        x.cloud(&["/"]).await;
        x.f.proxies(|p| {
            p["cloud"]["auth"] = json!(true);
            p["cloud"]["upstream"]["port"] = json!("22");
            p["cloud"]["comment"] = json!("человека");
        });
        x.f.clear();
        assert_eq!(x.state("cloud").await, not(DRIFTED));
        assert_eq!(x.posts(), Vec::<Value>::new());
        x.applied("cloud").await;
        assert_eq!(x.posts(), [publish("cloud")]);
        let mut want = record("cloud");
        want["comment"] = json!("человека");
        assert_eq!(x.records()["cloud"], want);
        // Лишнее поле человека — не повод для команды.
        x.applied("cloud").await;
        assert_eq!(x.posts().len(), 1);
        // Запись удалена человеком — возвращается.
        x.f.proxies(|p| p.clear());
        x.applied("cloud").await;
        assert_eq!((x.posts().len(), x.records()), (2, json!({"cloud": record("cloud")})));
    }

    // B6. Мутации: убрать имя из `owned` до ответа; на старте не снимать → красный.
    #[tokio::test]
    async fn publications_ownerless_name_removed_after_confirm() {
        let x = px().await;
        x.seed(Published { owned: [l("cloud")].into(), claims: BTreeMap::new() }).await;
        x.f.proxies(|p| drop(p.insert("cloud".into(), record("cloud"))));
        for (reply, left) in [(Some(Reply::Status("boom")), true), (Some(Reply::Transport), true), (None, false)] {
            x.f.clear();
            x.f.clear_rules();
            if let Some(r) = reply {
                x.f.rule("proxy", r);
            }
            x.p.start(true).await.unwrap();
            assert_eq!(x.posts(), [httpproxy::unpublish(&l("cloud"))]);
            assert_eq!(x.saved(), if left { json!({"owned": ["cloud"]}) } else { Value::Null });
            assert_eq!(x.p.overview().await.items.iter().map(|i| i.reason.as_deref()).collect::<Vec<_>>(), if left { vec![Some(OWNERLESS)] } else { vec![] });
        }
        assert_eq!(x.records(), json!({}));
    }

    // B3. Мутации: сравнивать только равенство; одна сторона вложенности; без границы сегмента; сверять и со своими
    // → красный.
    #[tokio::test]
    async fn publications_conflicts_b3() {
        let x = px().await;
        x.cloud(&["/a/b"]).await;
        assert_eq!(x.put("hello", "root", paths(&["/"])).await, Ok(APPLIED));
        x.f.clear();
        let was = x.saved();
        for path in ["/a/b", "/a", "/a/b/c", "/"] {
            assert_eq!(x.put("other", "cloud", paths(&["/z", path])).await, Err(Refusal::Held(m("hello"))), "{path}");
        }
        assert_eq!(x.put("other", "root", paths(&["/x"])).await, Err(Refusal::Held(m("hello"))));
        assert_eq!((x.saved(), x.posts()), (was, vec![]));
        assert_eq!(x.put("other", "cloud", paths(&["/a/bc", "/c"])).await, Ok(APPLIED));
        // Свои — вложенные друг в друга, набор заменяется целиком.
        x.cloud(&["/a/b", "/a/b/x", "/d"]).await;
        let c = x.w.store.get().publications.claims[&l("cloud")].clone();
        assert_eq!(c, [(m("hello"), paths(&["/a/b", "/a/b/x", "/d"])), (m("other"), paths(&["/a/bc", "/c"]))].into());
        assert_eq!(x.posts(), Vec::<Value>::new());
    }

    // B3, B5. Мутации: команда всегда; событие всегда; заявка пишется с отметкой времени — файл новый → красный.
    #[tokio::test]
    async fn publications_repeat_put_no_write_no_command() {
        let mut x = px().await;
        x.cloud(&["/a", "/b"]).await;
        let (events, told) = x.events();
        assert_eq!(events, [("hello".to_owned(), "cloud".to_owned(), PublicationState::Applied)]);
        // Заявка и смена состояния. Мутация: запись `owned` — ещё одна → красный.
        assert_eq!(told, 2);
        x.f.clear();
        let was = x.inode();
        x.cloud(&["/a", "/b"]).await;
        x.p.apply().await;
        assert_eq!((x.posts(), x.inode(), x.events()), (vec![], was, (vec![], 0)));
    }

    // B8. Мутации: отказать в заявке, пока применить нельзя; причина потеряна; команда при занятом входе или без
    // KeenDNS → красный.
    #[tokio::test]
    async fn publications_not_applied_keeps_claim_b8() {
        let mut x = px().await;
        for case in ["keendns", "ndms", "вход"] {
            x.f.clear();
            let name = l(if case == "ndms" { "b" } else if case == "вход" { "c" } else { "a" });
            let mut busy = None;
            match case {
                "keendns" => x.f.ndns(None),
                "ndms" => x.f.rule("proxy", Reply::Status("boom")),
                _ => {
                    // Адрес свободен, только пока действующих имён нет.
                    let addr = x.p.0.ingress.local_addr().unwrap();
                    x.p.purge(None).await.unwrap();
                    x.f.clear();
                    busy = Some(soon(bind(addr)).await);
                }
            }
            x.events();
            let (state, why) = x.put("hello", name.as_str(), paths(&["/"])).await.unwrap();
            assert_eq!(state, PublicationState::NotApplied, "{case}");
            let (want, posts) = match case {
                "keendns" => (NO_KEENDNS, 0),
                "ndms" => ("boom", 1),
                _ => ("порт входа занят", 0),
            };
            assert!(why.as_deref().is_some_and(|w| w.contains(want)), "{case}: {why:?}");
            assert_eq!((x.owners(name.as_str()), x.posts().len()), (vec!["hello".to_owned()], posts), "{case}");
            assert_eq!(x.state(name.as_str()).await, (state, why), "{case}");
            assert_eq!(x.events().0, [("hello".to_owned(), name.to_string(), PublicationState::NotApplied)]);
            drop(busy);
            x.f.clear_rules();
            x.f.ndns(Some(("h", "keenetic.pro")));
            // Причина ушла, но сведения ещё не было. Мутация: `look` верит записи, а не входу → красный.
            if case == "keendns" {
                x.f.proxies(|p| drop(p.insert("a".into(), record("a"))));
                assert_eq!(x.state("a").await, not(FOREIGN));
                x.f.proxies(|p| p.clear());
                assert_eq!(x.state("a").await, not(UNCHECKED));
            }
            x.applied(name.as_str()).await;
            assert_eq!(x.records()[name.as_str()], record(name.as_str()));
            assert_eq!(x.events().0.last().unwrap().2, PublicationState::Applied);
        }
    }

    /// Занять адрес, как только он свободен.
    async fn bind(addr: std::net::SocketAddr) -> TcpListener {
        loop {
            if let Ok(l) = TcpListener::bind(addr) {
                return l;
            }
            tokio::task::yield_now().await;
        }
    }

    // B10. Мутации: не проверять; смотреть только первую цель; pid модуля не передан; порт входа не отсечён; ошибка
    // чтения `/proc` — «не слушают» → красный.
    #[tokio::test]
    async fn publications_port_target_of_foreign_process_409() {
        let x = px().await;
        process(&x.w.proc, 50, 50, &[200]);
        process(&x.w.proc, 42, GROUP, &[100]);
        socket(&x.w.proc, "tcp", 79, "0A", 200);
        socket(&x.w.proc, "tcp", 2053, "0A", 100);
        let port = |path: &str, n: u16| to(path, Target::Port(NonZeroU16::new(n).unwrap()));
        assert_eq!(x.put("hello", "cloud", vec![port("/a", 2053), port("/b", 79)]).await, Err(Refusal::Listening));
        assert_eq!((x.posts(), x.w.store.get().publications.is_empty()), (vec![], true));
        // Порт самого входа: до первого пути его никто не слушает.
        assert_eq!(x.put("hello", "cloud", vec![port("/", 9009)]).await, Err(Refusal::Listening));
        assert_eq!((x.posts(), x.w.store.get().publications.is_empty()), (vec![], true));
        assert_eq!(x.put("hello", "cloud", vec![port("/a", 2053), port("/b", 2054)]).await, Ok(APPLIED));
        std::fs::remove_file(x.w.proc.join("net/tcp")).unwrap();
        assert!(matches!(x.put("hello", "x", vec![port("/", 2054)]).await, Err(Refusal::Internal(_))));
    }

    // Мутации: таблица из всех заявок; имя после отказа роутера остаётся у входа; имя KeenDNS как есть, без нижнего
    // регистра; пути второго владельца не доходят до входа → красный.
    #[tokio::test]
    async fn publications_table_only_applied() {
        let x = px().await;
        x.f.ndns(Some(("H", "Keenetic.pro")));
        let (a, b) = (target("a").await, target("b").await);
        assert_eq!(x.put("hello", "cloud", vec![to("/a", a.clone())]).await, Ok(APPLIED));
        assert_eq!(x.p.list(None).await[0].1.fqdn.as_deref(), Some("cloud.H.Keenetic.pro"));
        x.f.rule("\"drop\"", Reply::Status("boom"));
        assert_eq!(x.put("hello", "drop", vec![to("/", a)]).await.unwrap().0, PublicationState::NotApplied);
        assert_eq!(x.get("drop.h.keenetic.pro", "/").await, "404");
        assert_eq!(x.put("other", "cloud", vec![to("/b", b)]).await, Ok(APPLIED));
        for (host, path, want) in [(CLOUD, "/a", "a"), (CLOUD, "/b/x", "b"), (CLOUD, "/", "404"), ("drop.h.keenetic.pro", "/", "404")] {
            assert_eq!(x.get(host, path).await, want, "{host} {path}");
        }
        x.f.clear_rules();
        x.applied("drop").await;
        assert_eq!(x.get("drop.h.keenetic.pro", "/").await, "a");
        // KeenDNS сменил имя: до сведения вход знает прежнее. Мутация: `look` не сверяет имя → красный.
        x.f.ndns(Some(("n", "keenetic.pro")));
        assert_eq!(x.state("cloud").await, not(UNCHECKED));
        x.applied("cloud").await;
        assert_eq!((x.get("cloud.n.keenetic.pro", "/a").await, x.get(CLOUD, "/a").await), ("a".into(), "404".into()));
        // KeenDNS выключен: имён нет, вход закрыт.
        x.f.ndns(None);
        x.p.apply().await;
        assert_eq!(x.p.0.ingress.local_addr(), None);
    }

    // B10: сокет — в рабочем каталоге своего модуля. Мутация: путь без каталога модуля → красный.
    #[tokio::test]
    async fn publications_unix_target_in_run_dir() {
        let mut x = px().await;
        let mut i = crate::module::test_module(&x.d, "app", "exec sleep 1000");
        i.manifest = Arc::new(awgm_proto::manifest::Manifest { capabilities: manifest(&["publications"]).capabilities, ..(*i.manifest).clone() });
        let run = x.d.join("run");
        let paths = crate::module::Paths { run: run.clone(), data: x.d.join("data"), fetch: x.d.join("awgm-fetch") };
        let ms = crate::module::spawn(crate::module::Registry::of(vec![i]), paths, x.w.bus.clone(), None, crate::module::Boot::Run);
        ms.ready(&m("app"), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        x.p = crate::testutil::publications(&x.w, ms.clone());
        let s = tokio::net::UnixListener::bind(run.join("mod-app/x.sock")).unwrap();
        tokio::spawn(async move {
            let (mut c, _) = s.accept().await.unwrap();
            head(&mut c).await;
            c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nunix").await.unwrap();
        });
        assert_eq!(x.put("app", "cloud", vec![to("/", Target::Unix("x.sock".into()))]).await, Ok(APPLIED));
        assert_eq!(x.get(CLOUD, "/").await, "unix");
        ms.shutdown().await;
    }

    // B3, B6. Мутации: снимать на любом отзыве; последнего не снимать; чужой `DELETE` стирает; путь ушедшего
    // остаётся у входа → красный.
    #[tokio::test]
    async fn publications_release_last_owner_only() {
        let mut x = px().await;
        assert_eq!(x.put("hello", "cloud", vec![to("/a", target("a").await)]).await, Ok(APPLIED));
        assert_eq!(x.put("other", "cloud", vec![to("/b", target("b").await)]).await, Ok(APPLIED));
        x.f.clear();
        x.events();
        x.delete("third", "cloud").await.unwrap();
        x.delete("hello", "none").await.unwrap();
        assert_eq!(x.owners("cloud"), ["hello", "other"]);
        x.delete("hello", "cloud").await.unwrap();
        assert_eq!((x.posts(), x.owners("cloud")), (vec![], vec!["other".to_owned()]));
        assert_eq!((x.get(CLOUD, "/a").await, x.get(CLOUD, "/b").await), ("404".into(), "b".into()));
        assert_eq!(x.state("cloud").await, APPLIED);
        x.delete("other", "cloud").await.unwrap();
        assert_eq!((x.posts(), x.records(), x.saved()), (vec![httpproxy::unpublish(&l("cloud"))], json!({}), Value::Null));
        assert_eq!(x.p.0.ingress.local_addr(), None);
        // Отзывает сам модуль: событий ему нет, панели — по одному на правку.
        assert_eq!(x.events(), (vec![], 2));
    }

    // Решение контроллера: `DELETE` при отказе и молчании. Мутации: стереть заявку до команды; отказ «записи нет» —
    // ошибка → красный.
    #[tokio::test]
    async fn publications_release_refused_keeps_claim() {
        let x = px().await;
        assert_eq!(x.put("hello", "cloud", vec![to("/", target("a").await)]).await, Ok(APPLIED));
        let was = x.saved();
        for (reply, why) in [(Reply::Status("boom"), boom()), (Reply::Transport, GuestError::Timeout)] {
            x.f.clear_rules();
            x.f.rule("proxy", reply);
            assert_eq!(x.delete("hello", "cloud").await, Err(Refusal::Ndms(why)));
            assert_eq!((x.saved(), x.get(CLOUD, "/").await), (was.clone(), "a".to_owned()));
        }
        // Снята, но ответ потерян: повтор — удача.
        x.f.clear_rules();
        x.f.rule("proxy", Reply::Lost);
        assert_eq!(x.delete("hello", "cloud").await, Err(Refusal::Ndms(GuestError::Timeout)));
        assert_eq!((x.saved(), x.records()), (was, json!({})));
        x.f.clear_rules();
        x.delete("hello", "cloud").await.unwrap();
        assert_eq!(x.saved(), Value::Null);
    }

    // Старт: модулей уже нет. Роутер молчит — на одной команде и стоп, отказ остальных не держит. Мутации: идти
    // дальше и при молчании; стоп и на отказе → красный.
    #[tokio::test]
    async fn publications_silent_router_stops_forgetting() {
        let x = px().await;
        let claims = [("a", "gone"), ("b", "lost")].map(|(n, who)| (l(n), [(m(who), paths(&["/"]))].into())).into();
        x.seed(Published { owned: [l("a"), l("b")].into(), claims }).await;
        let was = x.saved();
        x.f.proxies(|p| p.extend(["a", "b"].map(|n| (n.to_owned(), record(n)))));
        for (reply, n) in [(Reply::Transport, 1), (Reply::Status("boom"), 2)] {
            x.f.clear();
            x.f.clear_rules();
            x.f.rule("proxy", reply);
            x.p.start(true).await.unwrap();
            assert_eq!((x.posts().len(), x.saved()), (n, was.clone()));
        }
        x.f.clear_rules();
        x.p.start(true).await.unwrap();
        assert_eq!((x.records(), x.saved()), (json!({}), Value::Null));
    }

    // Вход имя без владельцев с правом не обслуживает — «применено» ему не говорят. Мутации: без проверки; хватает
    // одного владельца без права → красный.
    #[tokio::test]
    async fn publications_barred_owner_not_applied() {
        let x = px().await;
        let claim = |who: &str, path: &str| (m(who), paths(&[path]));
        let claims = [(l("a"), [claim("gone", "/")].into()), (l("b"), [claim("gone", "/g"), claim("hello", "/h")].into())].into();
        x.seed(Published { owned: [l("a"), l("b")].into(), claims }).await;
        x.f.proxies(|p| p.extend(["a", "b"].map(|n| (n.to_owned(), record(n)))));
        x.p.apply().await;
        assert_eq!(x.state("a").await, not(NO_RIGHT));
        assert_eq!(x.state("b").await, APPLIED);
    }

    // B9. Мутации: событие всем; событие и при отказе; инвалидации нет → красный.
    #[tokio::test]
    async fn publications_unpublish_tells_every_owner() {
        let mut x = px().await;
        x.cloud(&["/a"]).await;
        assert_eq!(x.put("other", "cloud", paths(&["/b"])).await, Ok(APPLIED));
        assert_eq!(x.put("third", "x", paths(&["/"])).await, Ok(APPLIED));
        x.events();
        x.f.rule("proxy", Reply::Status("boom"));
        assert_eq!(x.p.unpublish(&l("cloud")).await, Err(Refusal::Ndms(boom())));
        assert_eq!((x.owners("cloud").len(), x.events()), (2, (vec![], 0)));
        x.f.clear_rules();
        assert_eq!(x.p.unpublish(&l("cloud")).await, Ok(true));
        let gone = |who: &str| (who.to_owned(), "cloud".to_owned(), PublicationState::Removed);
        assert_eq!(x.events(), (vec![gone("hello"), gone("other")], 1));
        assert_eq!((x.records(), x.saved()["owned"].clone()), (json!({"x": record("x")}), json!(["x"])));
        assert_eq!(x.p.unpublish(&l("cloud")).await, Ok(false));
        assert_eq!(x.events(), (vec![], 0));
    }

    // B9. Мутации: снимать по событию модуля; на старте снимать заявки неработающих → красный.
    #[tokio::test]
    async fn publications_stopped_module_keeps_record() {
        let mut x = px().await;
        x.cloud(&["/"]).await;
        x.f.clear();
        let was = x.inode();
        for state in [ModuleState::Stopped, ModuleState::Failed, ModuleState::Outdated] {
            x.restart();
            let ms = &x.p.0.modules;
            let slot = ms.x.reg.slot("hello").unwrap();
            {
                let mut sh = crate::module::lock(&slot.sh);
                (sh.state, sh.pid) = (state, None);
            }
            let task = x.p.start(true);
            x.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: m("hello"), state }));
            task.await.unwrap();
            // Слушай задача события, её правка встала бы в очередь раньше этой.
            x.p.apply().await;
            assert_eq!((x.posts(), x.inode(), x.state("cloud").await), (vec![], was, APPLIED), "{state:?}");
        }
        assert_eq!(x.records(), json!({"cloud": record("cloud")}));
    }

    // B7. Мутации: повтор команды; без перечитывания; потерянный ответ — всегда удача → красный.
    #[tokio::test]
    async fn publications_unknown_outcome_rereads_once() {
        for (reply, landed) in [(Reply::Lost, true), (Reply::Transport, false)] {
            let x = px().await;
            x.f.rule("proxy", reply);
            let (state, why) = x.put("hello", "cloud", paths(&["/"])).await.unwrap();
            assert_eq!((state == PublicationState::Applied, why.is_none()), (landed, landed));
            assert_eq!((x.posts().len(), x.f.gets(HTTP)), (1, 2), "{landed}");
            // Имя записано: запись, легшая позже, ничьей не останется.
            assert_eq!(x.saved()["owned"], json!(["cloud"]));
            x.f.clear_rules();
            x.applied("cloud").await;
        }
    }

    // Решение контроллера: отказ, и записи нет — имя не наше; нет ответа — запись могла лечь. Мутации: не убирать;
    // убирать и при потере ответа; убирать без чтения (отказ в правке) → красный.
    #[tokio::test]
    async fn publications_refused_name_is_not_ours() {
        for (reply, ours) in [(Reply::Status("boom"), false), (FAIL, false), (Reply::Transport, true)] {
            let x = px().await;
            x.f.rule("proxy", reply);
            assert_eq!(x.put("hello", "cloud", paths(&["/"])).await.unwrap().0, PublicationState::NotApplied);
            assert_eq!((x.owners("cloud").len(), x.saved()["owned"] == json!(["cloud"])), (1, ours));
            // Запись под этим именем завёл человек.
            let theirs = json!({"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}});
            x.f.proxies(|p| p.insert("cloud".into(), theirs.clone()));
            x.f.clear_rules();
            x.f.clear();
            if ours {
                x.applied("cloud").await;
                // Отказ в правке стоящей записи: она по-прежнему наша.
                x.f.proxies(|p| p["cloud"]["upstream"]["port"] = json!("22"));
                x.f.rule("proxy", Reply::Status("boom"));
                x.p.apply().await;
                assert_eq!((x.state("cloud").await, x.saved()["owned"].clone()), (not("ndms: boom"), json!(["cloud"])));
            } else {
                x.p.apply().await;
                assert_eq!(x.state("cloud").await, not(FOREIGN));
                assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Err(Refusal::Foreign));
                x.delete("hello", "cloud").await.unwrap();
                assert_eq!((x.posts(), x.records()), (vec![], json!({"cloud": theirs})));
            }
        }
    }

    // Решение контроллера: команда не ушла — нашей может быть только прежняя запись. Мутации: как потеря ответа;
    // имя новое, а чтения нет или запись завёл человек — оставить; имя прежнее, а чтения нет — убрать → красный.
    #[tokio::test]
    async fn publications_unsent_command_name_is_not_ours() {
        for (owned, read, theirs, left) in [
            (false, true, false, false),
            (false, false, false, false),
            (false, true, true, false),
            (true, true, false, false),
            (true, false, false, true),
        ] {
            let x = px().await;
            let claims = [(l("cloud"), [(m("hello"), paths(&["/"]))].into())].into();
            x.seed(Published { owned: owned.then(|| l("cloud")).into_iter().collect(), claims }).await;
            x.w.ndms.close().await.unwrap();
            let i = &x.p.0;
            let mut st = i.st.lock().await;
            let seen = i.see().await;
            if theirs {
                x.f.proxies(|p| drop(p.insert("cloud".into(), record("cloud"))));
            }
            if !read {
                x.f.get_rule(HTTP, FAIL);
            }
            assert_eq!(i.settle(&mut st, None, seen).await, read);
            assert_eq!((x.posts(), st[&l("cloud")].state()), (vec![], PublicationState::NotApplied));
            assert_eq!(x.saved().get("owned").is_some(), left, "{owned} {read} {theirs}");
        }
    }

    // Запись второго имени человек завёл, пока роутер отвечал на команду первого. Мутации: после отказа не
    // перечитывать; прочитанное ко второму имени не применять; роутер замолчал — команды дальше → красный.
    #[tokio::test]
    async fn publications_settle_looks_before_every_command() {
        for (reply, read) in [(Reply::Transport, true), (Reply::Status("boom"), true), (Reply::Status("boom"), false)] {
            let x = px().await;
            x.f.ndns(None);
            for n in ["a", "b"] {
                assert_eq!(x.put("hello", n, paths(&["/"])).await, Ok(not(NO_KEENDNS)));
            }
            x.f.ndns(Some(("h", "keenetic.pro")));
            let i = &x.p.0;
            let mut st = i.st.lock().await;
            let seen = i.see().await;
            let theirs = json!({"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}, "auth": true});
            x.f.proxies(|p| drop(p.insert("b".into(), theirs.clone())));
            x.f.rule("\"a\"", reply);
            if !read {
                x.f.get_rule(HTTP, FAIL);
            }
            assert_eq!(i.settle(&mut st, None, seen).await, read);
            assert_eq!((x.posts(), x.records()), (vec![publish("a")], json!({"b": theirs})));
            assert!(!x.saved()["owned"].to_string().contains("\"b\""));
            let why = st[&l("b")].why.as_deref().unwrap();
            assert!(if read { why == FOREIGN } else { why.contains("500") }, "{why}");
        }
    }

    // Мутация: сводить все имена на каждой заявке → красный.
    #[tokio::test]
    async fn publications_claim_settles_only_its_name() {
        let x = px().await;
        x.f.ndns(None);
        for (who, n) in [("hello", "a"), ("other", "b")] {
            assert_eq!(x.put(who, n, paths(&["/"])).await, Ok(not(NO_KEENDNS)));
        }
        x.f.ndns(Some(("h", "keenetic.pro")));
        assert_eq!(x.put("other", "b", paths(&["/"])).await, Ok(APPLIED));
        assert_eq!((x.posts(), x.records()), (vec![publish("b")], json!({"b": record("b")})));
    }

    // `core.json` не пишется. Мутации: заявка принята; `owned` не записан, а команда ушла; ошибка отзыва
    // проглочена → красный.
    #[tokio::test]
    async fn publications_unwritable_core_json() {
        let x = px().await;
        // И у root: на месте временного файла — непустой каталог.
        let part = x.d.join("core.json.part");
        let broken = |on: bool| if on { std::fs::create_dir_all(part.join("x")) } else { std::fs::remove_dir_all(&part) }.unwrap();
        x.f.ndns(None);
        assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Ok(not(NO_KEENDNS)));
        x.f.ndns(Some(("h", "keenetic.pro")));
        let was = x.saved();
        broken(true);
        assert!(matches!(x.put("hello", "new", paths(&["/"])).await, Err(Refusal::Internal(e)) if e.contains("core.json")));
        x.p.apply().await;
        let (state, why) = x.state("cloud").await;
        assert!(state == PublicationState::NotApplied && why.as_ref().is_some_and(|w| w.contains("core.json")), "{why:?}");
        assert_eq!((x.posts(), x.saved()), (vec![], was));
        broken(false);
        x.applied("cloud").await;
        let was = x.saved();
        broken(true);
        assert!(matches!(x.delete("hello", "cloud").await, Err(Refusal::Ndms(GuestError::Internal(e))) if e.contains("core.json")));
        assert_eq!((x.records(), x.saved(), x.p.list(None).await.len()), (json!({}), was, 1));
        broken(false);
        x.delete("hello", "cloud").await.unwrap();
        assert_eq!(x.saved(), Value::Null);
    }

    // Стенд 26.12: отказ у одного поля, а запись заведена — она наша, и отзыв её снимает. Чтение после отказа не
    // вышло — тоже наша. Мутации: убирать имя без чтения; убирать, когда прочитать не вышло → красный.
    #[tokio::test]
    async fn publications_partly_created_record_is_ours() {
        let x = px().await;
        x.f.rule("proxy", Reply::Partial);
        assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Ok(not(r#"ndms: "cloud": invalid upstream port: "9009"."#)));
        let mut part = record("cloud");
        part.as_object_mut().unwrap().remove("upstream");
        assert_eq!((x.records(), x.saved()["owned"].clone()), (json!({"cloud": part}), json!(["cloud"])));
        x.f.clear_rules();
        x.delete("hello", "cloud").await.unwrap();
        assert_eq!((x.records(), x.saved()), (json!({}), Value::Null));
        x.f.ndns(None);
        assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Ok(not(NO_KEENDNS)));
        x.f.ndns(Some(("h", "keenetic.pro")));
        let i = &x.p.0;
        let mut st = i.st.lock().await;
        let seen = i.see().await;
        x.f.rule("proxy", Reply::Status("boom"));
        x.f.get_rule(HTTP, FAIL);
        i.settle(&mut st, None, seen).await;
        assert_eq!((st[&l("cloud")].why.as_deref(), x.saved()["owned"].clone()), (Some("ndms: boom"), json!(["cloud"])));
    }

    // Отказ — не потерянный ответ: команда одна, чтение после неё одно, и текст в журнале один. Мутации: читать
    // дважды; текст отказа и у службы → красный.
    #[tokio::test]
    async fn publications_refusal_is_final_and_logged_once() {
        let x = px().await;
        x.f.rule("proxy", Reply::Status("boom"));
        assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Ok(not("ndms: boom")));
        assert_eq!((x.posts().len(), x.f.gets(HTTP)), (1, 2));
        let w = warns();
        assert_eq!((w.len(), w.iter().filter(|w| w.contains("boom")).count(), w.iter().filter(|w| w.contains("публикация cloud")).count()), (2, 1, 1), "{w:?}");
    }

    // Роутер замолчал посреди сведения. Мутация: команды остальным именам — каждая ждала бы своего срока → красный.
    #[tokio::test]
    async fn publications_silent_router_stops_commands() {
        let x = px().await;
        x.f.ndns(None);
        for n in ["a", "b", "c"] {
            assert_eq!(x.put("hello", n, paths(&["/"])).await, Ok(not(NO_KEENDNS)));
        }
        x.f.ndns(Some(("h", "keenetic.pro")));
        let i = &x.p.0;
        let mut st = i.st.lock().await;
        let seen = i.see().await;
        x.f.rule("proxy", Reply::Transport);
        x.f.get_rule(HTTP, FAIL);
        assert!(!i.settle(&mut st, None, seen).await);
        assert_eq!((x.posts(), st.values().filter(|n| n.why.is_some()).count()), (vec![publish("a")], 3));
    }

    // Review Focus 4. Мутация: сверка B3 вне замка → два `Ok`, красный.
    #[tokio::test]
    async fn publications_race_one_owner() {
        let x = px().await;
        let (a, b) = tokio::join!(x.put("hello", "cloud", paths(&["/a"])), x.put("other", "cloud", paths(&["/a"])));
        let (won, lost) = if a.is_ok() { (a, b) } else { (b, a) };
        assert_eq!(won, Ok(APPLIED));
        assert!(matches!(lost, Err(Refusal::Held(_))), "{lost:?}");
        assert_eq!((x.posts(), x.owners("cloud").len()), (vec![publish("cloud")], 1));
    }

    // Review Focus 4. Мутация: `claim` без своей задачи → красный.
    #[tokio::test]
    async fn publications_claim_survives_disconnect() {
        let x = px().await;
        x.f.rule("proxy", Reply::Delay(Duration::from_millis(50), Box::new(Reply::Ok)));
        tokio::select! {
            biased;
            () = x.until_post() => {}
            _ = x.put("hello", "cloud", vec![to("/", target("a").await)]) => panic!("ответ раньше обрыва"),
        }
        drop(x.p.0.st.lock().await);
        assert_eq!((x.state("cloud").await, x.get(CLOUD, "/").await), (APPLIED, "a".to_owned()));
    }

    // Чтение не вышло. Мутации: новая заявка отброшена; действующее имя пропало у входа; `list` при ошибке меняет
    // состояние → красный.
    #[tokio::test]
    async fn publications_read_error_is_not_removal() {
        let mut x = px().await;
        assert_eq!(x.put("hello", "cloud", vec![to("/a", target("a").await)]).await, Ok(APPLIED));
        for path in [HTTP, "/rci/show/ndns"] {
            x.f.clear();
            x.f.get_rule(path, FAIL);
            x.events();
            let o = x.p.apply().await;
            assert!(o.error.is_some_and(|e| e.contains("500")) && o.keendns.is_none() && o.foreign.is_empty());
            assert_eq!(x.state("cloud").await, APPLIED);
            assert_eq!((x.get(CLOUD, "/a").await, x.events()), ("a".to_owned(), (vec![], 0)));
            // Второй владелец действующего имени.
            assert_eq!(x.put("other", "cloud", vec![to("/b", target("b").await)]).await, Ok(APPLIED));
            assert_eq!(x.get(CLOUD, "/b").await, "b");
            let (state, why) = x.put("hello", "new", paths(&["/"])).await.unwrap();
            assert!(state == PublicationState::NotApplied && why.is_some_and(|w| w.contains("500")), "{path}");
            assert_eq!((x.owners("new").len(), x.posts()), (1, vec![]));
            x.f.clear_rules();
            x.applied("new").await;
            x.delete("hello", "new").await.unwrap();
        }
    }

    // Модуль удалён мимо отказа роутера либо остался без права. Мутации: `read` не смотрится; `barred` — только
    // наличие; отказ стирает заявку; вход служит модулю без права → красный.
    #[tokio::test]
    async fn publications_barred_module_is_forgotten() {
        let mut x = px().await;
        for (who, name) in [("hello", "a"), ("other", "b")] {
            assert_eq!(x.put(who, name, vec![to("/", target("t").await)]).await, Ok(APPLIED));
        }
        x.w.store.update(|c| { let r = paths(&["/g"]); c.publications.claims.get_mut(&l("b")).unwrap().insert(m("gone"), r); Ok::<(), ()>(()) }).await.unwrap();
        x.restart();
        x.f.clear();
        // Каталог модулей не прочитан: модуль может быть установлен.
        x.p.start(false).await.unwrap();
        assert_eq!((x.posts(), x.owners("b")), (vec![], vec!["gone".to_owned(), "other".to_owned()]));
        let slot = Arc::new(crate::module::Slot::new(crate::module::Found::Ok(installed("other", &[]))));
        crate::module::lock(&slot.sh).state = ModuleState::Running;
        x.p.0.modules.x.reg.lock().slots.insert(m("other"), slot);
        x.f.rule("proxy", Reply::Status("boom"));
        x.p.start(true).await.unwrap();
        // `gone` не последний на имени — уходит без команды; `other` остаётся: роутер отказал.
        assert_eq!((x.owners("a"), x.owners("b")), (vec!["hello".to_owned()], vec!["other".to_owned()]));
        assert_eq!((x.get("a.h.keenetic.pro", "/").await, x.get("b.h.keenetic.pro", "/").await), ("t".to_owned(), "404".to_owned()));
        assert!(warns().iter().any(|w| w.contains("other") && w.contains("не сняты") && w.contains("boom")));
        x.f.clear_rules();
        x.p.start(true).await.unwrap();
        assert_eq!((x.owners("b"), x.records()), (vec![], json!({"a": record("a")})));
    }

    // B9: удаление с `force`. Мутации: `shut` стирает и `owned`; стирает чужие заявки; путь остаётся у входа;
    // модуль снимает имя без владельцев → красный.
    #[tokio::test]
    async fn publications_shut_leaves_name_owned() {
        let x = px().await;
        x.cloud(&["/"]).await;
        assert_eq!(x.put("other", "x", vec![to("/", target("t").await)]).await, Ok(APPLIED));
        x.f.rule("proxy", Reply::Status("boom"));
        let left = vec![Unremoved { id: Some("публикация cloud".into()), why: boom() }];
        assert_eq!(x.p.purge(Some(&m("hello"))).await, Err(left));
        assert_eq!(x.owners("cloud"), ["hello"]);
        x.p.shut(&m("hello")).await.unwrap();
        assert_eq!((x.owners("cloud").len(), x.owners("x").len(), x.saved()["owned"].clone()), (0, 1, json!(["cloud", "x"])));
        assert_eq!((x.get(CLOUD, "/").await, x.get("x.h.keenetic.pro", "/").await), ("404".to_owned(), "t".to_owned()));
        // Имя без владельцев — не модуля: команды нет, а роутер отказал бы.
        x.delete("other", "cloud").await.unwrap();
        x.f.clear_rules();
        x.p.apply().await;
        assert_eq!((x.records(), x.saved()["owned"].clone()), (json!({"x": record("x")}), json!(["x"])));
    }

    // B9. Мутации: снимать и у работающего; снимать чужие; отказ по одному имени держит остальные; после молчания
    // идти дальше → красный.
    #[tokio::test]
    async fn publications_forget_and_purge_only_own() {
        let x = px().await;
        for (who, name, path) in [("hello", "a", "/h"), ("other", "a", "/o"), ("other", "b", "/"), ("other", "c", "/")] {
            assert_eq!(x.put(who, name, paths(&[path])).await, Ok(APPLIED));
        }
        x.f.clear();
        x.p.forget(&m("hello")).await.unwrap();
        assert_eq!(x.owners("a"), ["hello", "other"]);
        x.f.rule("\"b\"", Reply::Transport);
        assert_eq!(x.p.forget(&m("other")).await, Err(Refusal::Ndms(GuestError::Timeout)));
        assert_eq!((x.posts().len(), x.owners("a"), x.owners("b").len(), x.owners("c").len()), (1, vec!["hello".to_owned()], 1, 1));
        x.f.clear_rules();
        x.f.rule("\"b\"", Reply::Status("boom"));
        let left = x.p.purge(Some(&m("other"))).await.unwrap_err();
        assert_eq!(left, [Unremoved { id: Some("публикация b".into()), why: boom() }]);
        assert_eq!((x.owners("b").len(), x.owners("c").len()), (1, 0));
        x.f.clear_rules();
        x.p.forget(&m("other")).await.unwrap();
        assert_eq!((x.records(), x.saved()["owned"].clone()), (json!({"a": record("a")}), json!(["a"])));
        x.p.purge(None).await.unwrap();
        assert_eq!((x.records(), x.saved()), (json!({}), Value::Null));
    }

    // B24. Мутации: показ шлёт команду или событие; чужие заявки модулю; своя запись в `foreign`; `list` без заявок
    // встаёт в очередь → красный.
    #[tokio::test]
    async fn publications_list_and_overview_only_look() {
        let mut x = px().await;
        let nobody = x.p.0.st.lock().await;
        assert_eq!(soon(x.p.list(None)).await, []);
        drop(nobody);
        x.cloud(&["/a"]).await;
        assert_eq!(x.put("other", "cloud", paths(&["/b"])).await, Ok(APPLIED));
        assert_eq!(x.p.overview().await.foreign, []);
        x.f.proxies(|p| {
            p.insert("nas".into(), json!({"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}}));
            p.remove("cloud");
        });
        x.f.clear();
        x.events();
        let v = PublicationView { name: l("cloud"), fqdn: Some(CLOUD.into()), state: PublicationState::NotApplied, reason: Some(DRIFTED.into()), routes: paths(&["/b"]) };
        assert_eq!(x.p.list(Some(&m("other"))).await, [(m("other"), v)]);
        assert_eq!(x.p.list(Some(&m("third"))).await, []);
        let o = x.p.overview().await;
        assert_eq!(o.keendns, Some(KeenDns { name: "h.keenetic.pro".into(), direct: false }));
        let claims = [(m("hello"), paths(&["/a"])), (m("other"), paths(&["/b"]))].into();
        assert_eq!(o.items, [Item { name: l("cloud"), fqdn: Some(CLOUD.into()), state: PublicationState::NotApplied, reason: Some(DRIFTED.into()), claims }]);
        assert_eq!(o.foreign, [Foreign { name: "nas".into(), upstream: "http://192.168.0.1:2222".into() }]);
        assert_eq!((o.ssl, o.error), (false, None));
        x.f.get_rule(HTTP, Reply::Raw(r#"{"ssl":{"enable":true}}"#));
        assert!(x.p.overview().await.ssl);
        assert_eq!((x.posts(), x.events()), (vec![], (vec![], 0)));
    }

    /// Прошивка с nginx под публикациями.
    fn nginx(x: &mut P, broken: &[&str]) -> Arc<crate::sys::exec::Recorder> {
        let (n, rec) = crate::sys::nginx::tests::firmware(&x.d.join("root"), broken);
        Arc::get_mut(&mut x.p.0).expect("публикации ещё никому не отданы").nginx = n;
        rec
    }

    /// Путь `prefix` с долгими закачками.
    fn long_path(prefix: &str) -> Route {
        Route { long_uploads: true, ..paths(&[prefix]).remove(0) }
    }

    /// Команды с прошлого вызова: `m` — монтирование, `u` — снятие; прочие — nginx.
    fn mounts(rec: &crate::sys::exec::Recorder, seen: &mut usize) -> String {
        let lines = rec.lines();
        let new = lines[*seen..].iter().filter_map(|l| l.strip_prefix("mount ").map(|_| 'm').or_else(|| l.strip_prefix("umount ").map(|_| 'u')));
        let new = new.collect();
        *seen = lines.len();
        new
    }

    // B26. Мутации: считать по `applied`; не фильтровать модули без права; не звать после отзыва; не звать из
    // `shut`; `purge(None)` без `sync(false)` → красный.
    #[tokio::test]
    async fn publications_long_uploads_follow_claims() {
        let mut x = px().await;
        let rec = nginx(&mut x, &[]);
        let mut seen = 0;
        x.seed(Published { owned: BTreeSet::new(), claims: [(l("g"), [(m("gone"), vec![long_path("/")])].into())].into() }).await;
        x.cloud(&["/a"]).await;
        assert_eq!(mounts(&rec, &mut seen), "");
        // Имя ещё не действует — правка уже стоит.
        x.f.ndns(None);
        assert_eq!(x.put("hello", "cloud", vec![long_path("/u")]).await, Ok(not(NO_KEENDNS)));
        assert_eq!(mounts(&rec, &mut seen), "m");
        x.f.ndns(Some(("h", "keenetic.pro")));
        assert_eq!(x.put("other", "x", vec![long_path("/")]).await, Ok(APPLIED));
        x.delete("other", "x").await.unwrap();
        assert_eq!(mounts(&rec, &mut seen), "");
        x.cloud(&["/a"]).await;
        assert_eq!(mounts(&rec, &mut seen), "u");
        assert_eq!(x.put("hello", "cloud", vec![long_path("/u")]).await, Ok(APPLIED));
        x.delete("hello", "cloud").await.unwrap();
        assert_eq!(mounts(&rec, &mut seen), "mu");
        assert_eq!(x.put("hello", "cloud", vec![long_path("/u")]).await, Ok(APPLIED));
        x.p.shut(&m("hello")).await.unwrap();
        assert_eq!(mounts(&rec, &mut seen), "mu");
        assert_eq!(x.put("hello", "cloud", vec![long_path("/u")]).await, Ok(APPLIED));
        x.f.rule("proxy", Reply::Status("boom"));
        assert!(x.p.purge(None).await.is_err());
        assert_eq!((mounts(&rec, &mut seen), x.owners("cloud").len()), ("mu".to_owned(), 1));
    }

    // B26. Мутации: отказ меняет состояние; причина и у путей без долгих закачек; `W` на каждом сведении; причина не
    // снимается после удачи; события нет; оно — всем владельцам имени → красный.
    #[tokio::test]
    async fn publications_long_uploads_error_is_reason() {
        let mut x = px().await;
        let rec = nginx(&mut x, &["-t"]);
        assert_eq!(x.put("other", "cloud", paths(&["/b"])).await, Ok(APPLIED));
        x.events();
        let (state, why) = x.put("hello", "cloud", vec![long_path("/u")]).await.unwrap();
        assert!(state == PublicationState::Applied && why.as_deref().is_some_and(|w| w.contains("boom")), "{why:?}");
        let changed = [("hello".to_owned(), "cloud".to_owned(), PublicationState::Applied)];
        let (events, told) = x.events();
        assert!(events == changed && told > 0, "{events:?}");
        assert_eq!(x.p.list(Some(&m("hello"))).await[0].1.reason, why);
        assert_eq!(x.p.list(Some(&m("other"))).await[0].1.reason, None);
        assert_eq!(x.p.apply().await.items[0].reason, why);
        assert_eq!(x.state("cloud").await, (state, why));
        assert_eq!(x.events(), (vec![], 0));
        let w = warns();
        assert_eq!(w.iter().filter(|w| w.contains("долгие закачки")).count(), 1, "{w:?}");
        rec.unrule("-t");
        x.p.apply().await;
        assert_eq!((x.state("cloud").await, x.events().0), (APPLIED, changed.to_vec()));
    }
}
