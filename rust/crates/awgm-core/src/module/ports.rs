//! Порты модулей на WAN (право `ports`): заявка живёт в `core.json`, порт открывают строки списков
//! доступа роутера — на каждом выходе в интернет своя. Потеря связи и смена текущего WAN их не трогают.
//! Поводы сверить строки — старт ядра, новый WAN, запуск модуля и `PUT`; событий о правке списков у
//! прошивки нет, поэтому показ состояния тоже читает роутер, но ничего в нём не меняет.

mod types;
mod converge;

use types::*;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use awgm_proto::error::ErrorBody;
use awgm_proto::events::{CoreEvent, ModuleState};
use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::{labeled, owner_of};
use awgm_proto::ports::{PortReason, PortState, PortView, Proto};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use super::Modules;
use super::install::unremoved;
use crate::bus::{Bus, Event, Resource};
use crate::data::CoreData;
use crate::grant::{self, Granted};
use crate::log;
use crate::ndms::acl::{Added, EDITED, Ipv4Net, Line, Lists, Rule, RuleProto, Taken, acl_edited, same_owner};
use crate::ndms::facade::{GuestError, Ndms, Unremoved, guest_rci, guest_write};
use crate::ndms::write::{WriteError, escape};
use crate::store::{Changed, StoreHandle};
use crate::sys::listen;
use crate::tunnel::wan::Wans;

pub use types::{PortKey, PortClaim, Refusal};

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
pub(super) struct Now {
    state: PortState,
    reason: Option<ErrorBody>,
}

impl Now {
    fn new(state: PortState, reason: impl Into<ErrorBody>) -> Now {
        Now { state, reason: Some(reason.into()) }
    }

    /// Заявка, до которой ещё не дошли.
    pub(super) fn unknown() -> Now {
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

pub(super) fn view(k: PortKey, now: Option<&Now>) -> PortView {
    let now = now.cloned().unwrap_or_else(|| Now::new(PortState::NotApplied, UNCHECKED));
    PortView { proto: k.proto, port: k.port, state: now.state, reason: now.reason }
}

type States = BTreeMap<PortKey, Now>;

/// Отказ самой NDMS: канал уже написал о нём в журнал.
pub(super) fn refused(e: &WriteError) -> bool {
    matches!(e, WriteError::Status { .. } | WriteError::Batch { .. })
}

/// На строке метка заявки, чьё правило `r`.
fn owned(l: &Line, r: &Rule) -> bool {
    same_owner(l.description(), &r.description)
}

#[cfg(test)]
mod tests {
    mod claim;
    mod router;
    mod close;
    mod lifecycle;
    use close::*;
    use super::*;
    use crate::data::CORE_SCHEMA;
    use crate::grant::granted;
    use crate::sys::listen::tests::{empty, process, socket};
    use crate::testutil::{FakeNdms, Reply, TmpDir, warns};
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
        pub(super) async fn put(&self, module: &str, n: u16) -> Result<(PortState, Option<ErrorBody>), Refusal> {
            self.p.claim(&granted(), &m(module), tcp(n)).await.map(|v| {
                assert_eq!((v.proto, v.port), (Proto::Tcp, port(n)));
                (v.state, v.reason)
            })
        }

        pub(super) async fn delete(&self, module: &str, n: u16) -> Result<(), Refusal> {
            self.p.release(&granted(), &m(module), tcp(n)).await
        }

        pub(super) async fn opened(&self, n: u16) {
            assert_eq!(self.put("hello", n).await, Ok((PortState::Applied, None)));
        }

        /// Состояние единственной заявки.
        async fn state(&self) -> (PortState, Option<ErrorBody>) {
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
        pub(super) fn events(&mut self) -> Vec<PortState> {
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
            awgm_devkit::within("запроса не было", self.f.wait_reqs(cond)).await;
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

    fn removed(why: Why) -> (PortState, Option<ErrorBody>) {
        (PortState::Removed, Some(why.into()))
    }

    /// Причина, названная с подключением: правила нет не на всех.
    fn at(wan: &str, (code, why): Why) -> ErrorBody {
        ErrorBody::new(code, format!("{wan}: {why}")).with_details(json!({ "wan": wan }))
    }

    // Мутация: у любой из причин другой код → красный.
    #[test]
    fn ports_reason_codes() {
        for (why, code) in [(NO_WAN, "no_wan"), (UNCHECKED, "unchecked"), (LISTENING, "listening"), (GONE, "gone"), (REWRITTEN, "edited"), (CLOSED, "closed")] {
            assert_eq!(ErrorBody::from(why).code, code);
        }
    }

    const APPLIED: (PortState, Option<ErrorBody>) = (PortState::Applied, None);

    /// Списки прочитаны не меньше `n` раз.
    fn reads(n: usize) -> impl Fn(&[crate::testutil::Req]) -> bool {
        move |r| r.iter().filter(|q| q.path == "/rci/show/rc/access-list").count() >= n
    }
}
