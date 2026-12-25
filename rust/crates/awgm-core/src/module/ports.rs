//! Порты модулей на WAN (право `ports`): заявка живёт в `core.json`, порт открывает строка списка
//! доступа роутера на текущем WAN. Поводы сверить строки — старт ядра, смена WAN и `PUT`; событий о
//! правке списков у прошивки нет, поэтому показ состояния тоже читает роутер, но ничего в нём не
//! меняет.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use awgm_proto::events::CoreEvent;
use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::labeled;
use awgm_proto::ports::{PortState, PortView, Proto};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use super::Modules;
use crate::bus::{Bus, Event};
use crate::data::CoreData;
use crate::log;
use crate::ndms::acl::{Added, Ipv4Net, Line, Rule, RuleProto, Taken, default_list, same_owner};
use crate::ndms::facade::Ndms;
use crate::ndms::write::WriteError;
use crate::store::StoreHandle;
use crate::sys::listen;

const NO_WAN: &str = "нет подключения к интернету";
const GONE: &str = "правило удалили в веб-интерфейсе роутера";
const EDITED: &str = "правило изменили в веб-интерфейсе роутера";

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
    /// WAN, на котором ядро последним видело порт открытым: правила там больше нет — убрал человек.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wan: Option<String>,
    /// WAN, где правило убрал или изменил человек: сами туда его не ставим.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub closed: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Порт заявил другой модуль.
    Held(ModuleName),
    /// Порт слушает процесс не этого модуля: заявка открыла бы наружу чужую службу.
    Listening,
    /// Роутер не ответил или отказал: строки могли остаться, заявка на месте.
    Ndms(String),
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
    /// Текущий WAN (`Tunnels::wan`).
    wan: watch::Receiver<Option<String>>,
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
    /// Довести: недостающую строку поставить, лишнюю на прежнем WAN снять.
    Keep,
    /// То же и вернуть удалённое человеком (`PUT`).
    Again,
}

/// Что стоит в роутере: одно чтение на все заявки. Отказ чтения — текстом.
struct Seen {
    wan: Option<String>,
    lines: Result<Vec<(String, Line)>, String>,
    /// WAN → списки, привязанные к нему на вход.
    bound: BTreeMap<String, Result<Vec<String>, String>>,
}

fn rule(module: &ModuleName, k: PortKey) -> Rule {
    let own: OwnId = format!("port-{}-{}", k.proto.as_str(), k.port).parse().expect("буквы, цифры и дефис, короче 32");
    Rule {
        proto: match k.proto {
            Proto::Tcp => RuleProto::Tcp(k.port),
            Proto::Udp => RuleProto::Udp(k.port),
        },
        src: Ipv4Net::ANY,
        dst: Ipv4Net::ANY,
        description: labeled(&format!("{module}: порт {}", k.port), module, &own).expect("имя модуля и порт короче предела"),
    }
}

impl Ports {
    pub fn new(store: StoreHandle<CoreData>, bus: Bus, ndms: Ndms, modules: Modules, proc: PathBuf, wan: watch::Receiver<Option<String>>) -> Ports {
        Ports(Arc::new(Inner { store, bus, ndms, modules, proc, wan, st: Mutex::default() }))
    }

    /// Задача сверки: сразу и на каждой смене WAN. Бросать можно в любой момент: сделанное видно по
    /// строкам роутера.
    pub fn start(&self) -> JoinHandle<()> {
        let (p, mut wan) = (self.clone(), self.0.wan.clone());
        tokio::spawn(async move {
            loop {
                wan.borrow_and_update();
                p.converge().await;
                if wan.changed().await.is_err() {
                    return;
                }
            }
        })
    }

    /// Привести строки роутера к заявкам. Не вышло — `not_applied`, доведёт следующий повод.
    pub async fn converge(&self) {
        self.0.settle_all(Act::Keep, &mut *self.0.st.lock().await).await;
    }
}

#[cfg_attr(not(test), expect(dead_code, reason = "потребители — ручки портов, сброс и удаление модуля"))]
impl Ports {
    /// `PUT /ports/{proto}/{port}`. `Ok` — заявка сохранена, открыт ли порт — в состоянии.
    pub async fn claim(&self, name: &ModuleName, proto: Proto, port: NonZeroU16) -> Result<PortView, Refusal> {
        let (i, name, key) = (self.0.clone(), name.clone(), PortKey { proto, port });
        detached(async move { i.claim(name, key).await }).await
    }

    /// `DELETE /ports/{proto}/{port}`; заявки нет или она чужая — успех.
    pub async fn release(&self, name: &ModuleName, proto: Proto, port: NonZeroU16) -> Result<(), Refusal> {
        let (i, name, key) = (self.0.clone(), name.clone(), PortKey { proto, port });
        detached(async move { i.withdraw(&name, |k| k == key).await }).await
    }

    /// Снять все заявки модуля со строками: сброс и удаление.
    pub async fn forget(&self, name: &ModuleName) -> Result<(), Refusal> {
        let (i, name) = (self.0.clone(), name.clone());
        detached(async move { i.withdraw(&name, |_| true).await }).await
    }

    /// Заявки с владельцем; `Some` — только этого модуля. Роутер не ответил — состояние прежнее.
    pub async fn list(&self, of: Option<&ModuleName>) -> Vec<(ModuleName, PortView)> {
        let mut st = self.0.st.lock().await;
        self.0.settle_all(Act::Look, &mut st).await;
        let claims = self.0.store.get();
        let own = claims.ports.iter().filter(|(_, c)| of.is_none_or(|m| *m == c.module));
        own.map(|(k, c)| (c.module.clone(), view(*k, st.get(k).cloned().unwrap_or_else(Now::unknown)))).collect()
    }
}

/// В своей задаче: обрыв соединения не разрывает строку и запись о ней.
async fn detached<T: Send + 'static>(f: impl Future<Output = Result<T, Refusal>> + Send + 'static) -> Result<T, Refusal> {
    tokio::spawn(f).await.unwrap_or_else(|e| Err(Refusal::Internal(e.to_string())))
}

fn view(k: PortKey, now: Now) -> PortView {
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
        let (proc, group) = (self.proc.clone(), self.modules.pid(name.as_str()));
        let foreign = tokio::task::spawn_blocking(move || listen::foreign_listener(&proc, key.proto, key.port, group));
        if foreign.await.unwrap_or_else(|e| Err(e.into())).map_err(|e| Refusal::Internal(format!("кто слушает порт {key}: {e}")))? {
            return Err(Refusal::Listening);
        }
        let c = match was {
            Some(c) => c,
            // До роутера: строка без заявки осталась бы ничьей.
            None => {
                let c = PortClaim { module: name, wan: None, closed: BTreeSet::new() };
                let new = c.clone();
                self.write(move |p| drop(p.insert(key, new))).await?;
                c
            }
        };
        let seen = self.see([&c]).await;
        self.settle(key, &c, &seen, Act::Again, &mut st).await;
        Ok(view(key, st.get(&key).cloned().unwrap_or_else(Now::unknown)))
    }

    /// Строки, затем заявка: роутер отказал — заявка остаётся, и снятие можно повторить.
    async fn withdraw(&self, name: &ModuleName, which: impl Fn(PortKey) -> bool) -> Result<(), Refusal> {
        let mut st = self.st.lock().await;
        let keys: Vec<PortKey> = self.store.get().ports.iter().filter(|(k, c)| c.module == *name && which(**k)).map(|(k, _)| *k).collect();
        if keys.is_empty() {
            return Ok(());
        }
        let lines = self.ndms.acl_lines().await.map_err(|e| Refusal::Ndms(e.to_string()))?;
        for key in keys {
            let r = rule(name, key);
            self.take_down(name, key, &r, lines.iter().filter(|(_, l)| owned(l, &r))).await.map_err(|e| Refusal::Ndms(e.to_string()))?;
            self.write(move |p| drop(p.remove(&key))).await?;
            st.remove(&key);
        }
        Ok(())
    }

    /// Снять строку `r` из этих списков. Изменённая человеком — уже его: остаётся.
    async fn take_down<'a>(&self, name: &ModuleName, key: PortKey, r: &Rule, lines: impl Iterator<Item = &'a (String, Line)>) -> Result<(), WriteError> {
        for acl in lines.map(|(acl, _)| acl).collect::<BTreeSet<_>>() {
            if self.ndms.acl_remove(name, acl, r).await? == Taken::Edited {
                log::warn(format_args!("модуль {name}: порт {key}: {EDITED}, строка в списке {acl} оставлена"));
            }
        }
        Ok(())
    }

    async fn settle_all(&self, act: Act, st: &mut States) {
        let claims = self.store.get().ports.clone();
        let seen = self.see(claims.values()).await;
        for (key, c) in &claims {
            self.settle(*key, c, &seen, act, st).await;
        }
    }

    async fn see(&self, claims: impl IntoIterator<Item = &PortClaim>) -> Seen {
        let wan = self.wan.borrow().clone();
        let mut bound = BTreeMap::new();
        for c in claims {
            if let Some(w) = wan.as_ref().or(c.wan.as_ref())
                && !bound.contains_key(w)
            {
                bound.insert(w.clone(), self.ndms.acl_bound_in(w).await.map_err(|e| e.to_string()));
            }
        }
        let lines = if bound.is_empty() { Ok(Vec::new()) } else { self.ndms.acl_lines().await.map_err(|e| e.to_string()) };
        Seen { wan, lines, bound }
    }

    /// Одна заявка: строка, запись о ней, состояние. На шину — только смена; равную запись хранилище в
    /// файл не пишет.
    async fn settle(&self, key: PortKey, c: &PortClaim, seen: &Seen, act: Act, st: &mut States) {
        let Some((n, now)) = self.step(key, c, seen, act).await else { return };
        let m = &c.module;
        if n.closed.iter().any(|w| !c.closed.contains(w)) {
            log::warn(format_args!("модуль {m}: порт {key}: {}", now.reason.as_deref().unwrap_or_default()));
        }
        if let Err(e) = self.write(move |p| drop(p.insert(key, n))).await {
            log::warn(format_args!("модуль {m}: порт {key}: {e:?}"));
        }
        if st.get(&key).unwrap_or(&Now::unknown()) == &now {
            st.insert(key, now);
            return;
        }
        if now.state == PortState::NotApplied && now.reason.as_deref() != Some(NO_WAN) {
            log::warn(format_args!("модуль {m}: порт {key} не открыт: {}", now.reason.as_deref().unwrap_or_default()));
        }
        self.bus.publish(Event::Module { to: m.clone(), event: CoreEvent::PortChanged { proto: key.proto, port: key.port, state: now.state } });
        st.insert(key, now);
    }

    /// `None` — состояние прежнее: смотреть нечем или строку надо ставить, а `act` — `Look`.
    async fn step(&self, key: PortKey, c: &PortClaim, seen: &Seen, act: Act) -> Option<(PortClaim, Now)> {
        // Без WAN стоящая строка остаётся: порт откроется вместе с ним.
        let Some(wan) = seen.wan.as_ref().or(c.wan.as_ref()) else { return Some((c.clone(), Now::unknown())) };
        let mut n = c.clone();
        if act == Act::Again {
            // Не выйдет сейчас — поставит следующий повод: человек уже попросил вернуть.
            n.closed.remove(wan);
            n.wan = n.wan.filter(|w| w != wan);
        }
        let (bound, lines) = match (&seen.bound[wan], &seen.lines) {
            (Ok(b), Ok(l)) => (b, l),
            (Err(_), _) | (_, Err(_)) if act == Act::Look => return None,
            (Err(e), _) | (_, Err(e)) => return Some((n, Now::new(PortState::NotApplied, e))),
        };
        let r = rule(&c.module, key);
        // В любом списке этого WAN: порядок привязок человек может сменить.
        let here = |(acl, _): &&(String, Line)| bound.contains(acl);
        let same = |l: &Line| matches!(l, Line::Known(x) if x.same(&r));
        // Такое же правило человека тоже открывает порт (B7а); метки на нём нет — снимать не станем.
        let now = if lines.iter().filter(here).any(|(_, l)| same(l)) {
            n.wan = Some(wan.clone());
            n.closed.remove(wan);
            Now { state: PortState::Applied, reason: None }
        } else if lines.iter().filter(here).any(|(_, l)| owned(l, &r)) {
            n.closed.insert(wan.clone());
            n.wan = Some(wan.clone());
            Now::new(PortState::Removed, EDITED)
        } else if n.wan.as_ref() == Some(wan) || n.closed.contains(wan) {
            n.closed.insert(wan.clone());
            n.wan = Some(wan.clone());
            Now::new(PortState::Removed, GONE)
        } else if act == Act::Look {
            return None;
        } else if seen.wan.is_none() {
            return Some((n, Now::unknown()));
        } else {
            match self.ndms.acl_add(wan, &r).await {
                Ok(Added::NotOpen(why)) => return Some((n, Now::new(PortState::NotApplied, &why))),
                Ok(a) => {
                    n.wan = (a == Added::Own).then(|| wan.clone());
                    Now { state: PortState::Applied, reason: None }
                }
                Err(e) => return Some((n, Now::new(PortState::NotApplied, &e.to_string()))),
            }
        };
        if act != Act::Look {
            // Список, который не привязан, но куда строка только что встала или встанет, — не прежний WAN.
            let stale = |(acl, l): &&(String, Line)| {
                owned(l, &r) && !bound.contains(acl) && !(bound.is_empty() && *acl == default_list(wan)) && (same(l) || c.wan.as_ref() != Some(wan))
            };
            if let Err(e) = self.take_down(&c.module, key, &r, lines.iter().filter(stale)).await {
                log::warn(format_args!("модуль {}: порт {key}: правило на прежнем WAN не снято: {e}", c.module));
            }
        }
        Some((n, now))
    }

    async fn write(&self, f: impl FnOnce(&mut BTreeMap<PortKey, PortClaim>) + Send + 'static) -> Result<(), Refusal> {
        let r = self.store.update(move |c| {
            f(&mut c.ports);
            Ok::<(), std::convert::Infallible>(())
        });
        r.await.map(drop).map_err(|e| Refusal::Internal(format!("core.json: {e}")))
    }
}

/// На строке метка заявки, чьё правило `r`.
fn owned(l: &Line, r: &Rule) -> bool {
    same_owner(l.description(), &r.description)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CORE_SCHEMA;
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
        wan: watch::Sender<Option<String>>,
        tap: mpsc::UnboundedReceiver<Arc<Event>>,
    }

    fn m(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    fn port(n: u16) -> NonZeroU16 {
        NonZeroU16::new(n).unwrap()
    }

    fn strs(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    /// Строка порта, как её отдаёт роутер.
    fn open(acl: &str, module: &str, n: u16) -> Value {
        json!({"acl": acl, "action": "permit", "protocol": "tcp", "source": "0.0.0.0", "source-mask": "0.0.0.0", "destination": "0.0.0.0",
            "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": n.to_string(), "description": format!("{module}: порт {n} [awgm:{module}/port-tcp-{n}]")})
    }

    fn with(mut line: Value, patch: Value) -> Value {
        line.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        line
    }

    fn ssh() -> Value {
        with(open("USER", "x", 22), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255", "description": "home-ssh"}))
    }

    /// Роутер с двумя WAN; текущий — PPPoE0, списков нет, порты никто не слушает.
    async fn px() -> P {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface(LTE, json!({}));
        let d = TmpDir::new("ports");
        let (w, ..) = test_world(&f, &d).await;
        empty(&w.proc);
        let (wan, rx) = watch::channel(Some(PPP.to_owned()));
        let tap = w.bus.tap();
        let p = ports(&w, w.store.clone(), rx);
        crate::log::take_lines();
        P { f, d, w, p, wan, tap }
    }

    fn ports(w: &World, store: StoreHandle<CoreData>, wan: watch::Receiver<Option<String>>) -> Ports {
        let mods = ["hello", "other"].map(|n| {
            let mut man = crate::grant::manifest(&[]);
            man.name = m(n);
            let i = crate::module::Installed { manifest: Arc::new(man), dir: PathBuf::new(), source: crate::module::Source::Disk, bare: false };
            (i, (n == "hello").then_some(GROUP))
        });
        Ports::new(store, w.bus.clone(), w.ndms.clone(), Modules::fixed(mods.into()), w.proc.clone(), wan)
    }

    impl P {
        async fn put(&self, module: &str, n: u16) -> Result<(PortState, Option<String>), Refusal> {
            self.p.claim(&m(module), Proto::Tcp, port(n)).await.map(|v| {
                assert_eq!((v.proto, v.port), (Proto::Tcp, port(n)));
                (v.state, v.reason)
            })
        }

        async fn delete(&self, module: &str, n: u16) -> Result<(), Refusal> {
            self.p.release(&m(module), Proto::Tcp, port(n)).await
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

        fn go(&self, wan: Option<&str>) {
            self.wan.send_replace(wan.map(str::to_owned));
        }

        /// Роутер принял то, чего ждём.
        async fn until(&self, cond: impl Fn(&[crate::testutil::Req]) -> bool) {
            tokio::time::timeout(std::time::Duration::from_secs(10), self.f.wait_reqs(cond)).await.expect("запроса не было");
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

    /// Предупреждения с прошлого вызова.
    fn warns() -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect()
    }

    // Мутации: ключ без сверки с записью; `default` у полей заявки снят; без `deny_unknown_fields`
    // → красный.
    #[test]
    fn ports_core_json_form() {
        let c: CoreData = serde_json::from_value(json!({"schema": 1, "ports": {"tcp/2053": {"module": "hello"}, "udp/443": {"module": "x-foo", "wan": PPP, "closed": [LTE]}}})).unwrap();
        let k = |proto, n| PortKey { proto, port: port(n) };
        assert_eq!(c.ports[&k(Proto::Tcp, 2053)], PortClaim { module: m("hello"), wan: None, closed: BTreeSet::new() });
        assert_eq!(c.ports[&k(Proto::Udp, 443)], PortClaim { module: m("x-foo"), wan: Some(PPP.into()), closed: [LTE.to_owned()].into() });
        assert_eq!(serde_json::to_value(&c).unwrap()["ports"], json!({"tcp/2053": {"module": "hello"}, "udp/443": {"module": "x-foo", "wan": PPP, "closed": [LTE]}}));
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
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "wan": PPP}}));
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
        assert_eq!(x.p.claim(&m("other"), Proto::Udp, port(443)).await.unwrap().state, PortState::Applied);
        let udp = with(open("_WEBADMIN_PPPoE0", "other", 443), json!({"protocol": "udp", "description": "other: порт 443 [awgm:other/port-udp-443]"}));
        assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 443), udp]);
        assert_eq!(x.f.acl(|_, b| b.clone()), [(PPP.to_owned(), "_WEBADMIN_PPPoE0".to_owned())]);
        let own = x.p.list(Some(&m("other"))).await;
        assert_eq!(own.iter().map(|(n, v)| (n.as_str(), v.proto, v.state)).collect::<Vec<_>>(), [("other", Proto::Udp, PortState::Applied)]);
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
        assert_eq!(x.lines().len(), 1);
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
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "wan": PPP}}));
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
        x.p.converge().await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!((x.posts(), x.file(), x.events()), (vec![], was, vec![]));
    }

    // Review Focus 3. Старт до первого WAN, затем кабель → модем → кабель. Мутации: без ожидания смены; прежняя
    // строка не снята; снята раньше новой; без WAN строка снимается; WAN не запомнен → красный.
    #[tokio::test]
    async fn ports_follow_wan() {
        let mut x = px().await;
        x.go(None);
        let no_wan = Ok((PortState::NotApplied, Some(NO_WAN.to_owned())));
        assert_eq!(x.put("hello", 2053).await, no_wan);
        let task = x.p.start();
        tokio::task::yield_now().await;
        assert_eq!((x.posts(), x.events()), (vec![], vec![]));
        x.go(Some(PPP));
        let bind = |i: &str| json!({"parse": format!("interface {i} ip access-group _WEBADMIN_{i} in")});
        x.until(|r| r.iter().any(|q| q.body == bind(PPP))).await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!(x.events(), [PortState::Applied]);

        x.f.clear();
        x.go(Some(LTE));
        x.until(|r| r.iter().filter(|q| q.method == "POST" && q.body.get("access-list").is_some()).count() == 2).await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!(x.lines(), [open("_WEBADMIN_UsbLte0", "hello", 2053)]);
        let sent = x.posts();
        assert_eq!((&sent[1], &sent[2]["access-list"][0]["no"]), (&bind(LTE), &json!(true)), "{sent:?}");
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "wan": LTE}}));

        // Интернета нет: строка стоит, порт откроется вместе с ним.
        x.f.clear();
        x.go(None);
        x.until(|r| r.iter().any(|q| q.path.ends_with("access-list"))).await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!((x.posts(), x.events()), (vec![], vec![]));
        assert_eq!(warns(), strs(&[]));
        task.abort();
        // Вернулись на прежний: там строку снимали мы, а не человек.
        x.go(Some(PPP));
        x.p.converge().await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 2053)]);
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
            x.p.converge().await;
            assert_eq!(x.state().await, APPLIED);
            assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 2053)]);
            assert_eq!(x.f.acl(|_, b| b.len()), 1);
            assert_eq!(x.events(), [PortState::NotApplied, PortState::Applied]);
        }
    }

    // Мутации: ошибка чтения — `removed`; просмотр при ошибке меняет состояние → красный.
    #[tokio::test]
    async fn ports_read_error_is_not_removal() {
        let mut x = px().await;
        x.opened(2053).await;
        for path in ["/rci/show/rc/access-list", "/rci/show/rc/interface/"] {
            x.events();
            warns();
            x.f.get_rule(path, Reply::Http { status: 500, detail: "0x1" });
            assert_eq!(x.state().await, APPLIED, "просмотр");
            x.p.converge().await;
            x.p.converge().await;
            let (state, why) = x.state().await;
            assert_eq!(state, PortState::NotApplied);
            assert!(why.is_some_and(|w| w.contains("500")), "{path}");
            assert_eq!(x.events(), [PortState::NotApplied]);
            assert_eq!(warns().len(), 1);
            x.f.clear_rules();
            x.p.converge().await;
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
        x.p.converge().await;
        assert_eq!(x.state().await, removed(GONE));
        assert_eq!((x.posts(), x.events()), (vec![], vec![PortState::Removed]));
        let w = warns();
        assert!(w.len() == 1 && w[0].contains("tcp/2053") && w[0].contains(GONE), "{w:?}");
        x.restart();
        x.p.converge().await;
        assert_eq!(x.state().await, removed(GONE));
        assert_eq!((x.posts(), warns()), (vec![], strs(&[])));
        // На другом WAN её никто не удалял; на прежнем — по-прежнему нет.
        x.go(Some(LTE));
        x.p.converge().await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!(x.lines(), [open("_WEBADMIN_UsbLte0", "hello", 2053)]);
        x.go(Some(PPP));
        x.p.converge().await;
        assert_eq!(x.state().await, removed(GONE));
        assert_eq!((x.lines(), warns()), (vec![], strs(&[])));
        x.opened(2053).await;
        assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "hello", 2053)]);
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "wan": PPP}}));
    }

    // Человек попросил вернуть, роутер промолчал — доводит следующий повод. Мутация: отметка снимается только
    // при успехе → `removed`, красный.
    #[tokio::test]
    async fn ports_return_survives_silence() {
        for silent in ["access-list", "interface"] {
            let x = px().await;
            x.opened(2053).await;
            x.f.acl(|l, _| l.clear());
            assert_eq!(x.state().await, removed(GONE));
            x.f.rule("access-list", Reply::Transport);
            if silent == "interface" {
                x.f.get_rule("/rci/show/rc/interface/", Reply::Http { status: 500, detail: "0x1" });
            }
            assert_eq!(x.put("hello", 2053).await.unwrap().0, PortState::NotApplied);
            x.f.clear_rules();
            x.p.converge().await;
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
        x.p.converge().await;
        assert_eq!(x.state().await, removed(EDITED));
        assert_eq!(x.events(), [PortState::Removed]);
        assert_eq!(warns().len(), 1);
        // И по просьбе вернуть: рядом со своей правкой человек увидел бы вторую.
        assert_eq!(x.put("hello", 2053).await, Ok(removed(EDITED)));
        assert_eq!((x.posts(), warns()), (vec![], strs(&[])));
        // На новом WAN — своя, прежняя остаётся человеку.
        x.go(Some(LTE));
        x.p.converge().await;
        assert_eq!(x.state().await, APPLIED);
        assert_eq!(x.lines(), [theirs.clone(), open("_WEBADMIN_UsbLte0", "hello", 2053)]);
        let left = |w: &[String]| w.len() == 1 && w[0].contains("tcp/2053") && w[0].contains("_WEBADMIN_PPPoE0");
        let w = warns();
        assert!(left(&w), "{w:?}");
        x.p.converge().await;
        assert_eq!(warns(), strs(&[]));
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
        x.p.converge().await;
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
        x.opened(2053).await;
        x.opened(2054).await;
        assert_eq!(x.put("other", 2055).await, Ok(APPLIED));
        x.f.rule("access-list", Reply::Status("boom"));
        assert!(matches!(x.p.forget(&m("hello")).await, Err(Refusal::Ndms(e)) if e.contains("boom")));
        x.f.clear_rules();
        x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
        assert!(matches!(x.p.forget(&m("hello")).await, Err(Refusal::Ndms(_))));
        assert_eq!((x.w.store.get().ports.len(), x.lines().len()), (3, 3));
        x.f.clear_rules();
        x.p.forget(&m("hello")).await.unwrap();
        assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "other", 2055)]);
        assert_eq!(x.saved(), json!({"tcp/2055": {"module": "other", "wan": PPP}}));
    }

    // Обрыв соединения посреди `PUT`. Мутация: `claim` без своей задачи → строки нет, красный.
    #[tokio::test]
    async fn ports_put_survives_dropped_request() {
        let x = px().await;
        x.f.rule("access-list", Reply::Delay(std::time::Duration::from_millis(50), Box::new(Reply::Ok)));
        let (p, f) = (x.p.clone(), x.f.clone());
        tokio::select! {
            _ = async { p.claim(&m("hello"), Proto::Tcp, port(2053)).await } => panic!("ответ раньше обрыва"),
            () = f.wait_reqs(|r| r.iter().any(|q| q.method == "POST" && q.body.get("access-list").is_some())) => {}
        }
        drop(x.p.0.st.lock().await);
        assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "wan": PPP}}));
    }

    // Старт ядра: заявка из `core.json` доведена без `PUT`. Мутации: задача не запущена; WAN супервизора не
    // передан → срок, красный.
    #[tokio::test]
    async fn ports_applied_at_core_start() {
        use crate::ndms::hooks::SpoolLock;
        let f = FakeNdms::start(KN1810).await;
        f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        let d = TmpDir::new("ports-serve");
        let root = d.join("root");
        std::fs::create_dir_all(root.join("sys/class/net/ppp0")).unwrap();
        std::fs::write(d.join("core.json"), json!({"schema": 1, "ports": {"tcp/2053": {"module": "hello"}}}).to_string()).unwrap();
        let cfg = crate::ndms_config(&root, Some(f.addr()), None, Arc::new(SpoolLock::take(d.join("spool")).unwrap()));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let core = tokio::spawn(crate::serve_with(l, cfg, crate::test_env(&d), std::future::pending()));
        let bind = json!({"parse": "interface PPPoE0 ip access-group _WEBADMIN_PPPoE0 in"});
        tokio::time::timeout(std::time::Duration::from_secs(20), f.wait_post(&bind)).await.expect("порт не открыт");
        assert_eq!(f.acl(|l, _| l.clone()), [open("_WEBADMIN_PPPoE0", "hello", 2053)]);
        // Обычная остановка ждала бы 10 с конца сохранения: шины ndm у фейка нет.
        core.abort();
    }
}
