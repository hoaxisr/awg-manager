//! Публикации KeenDNS (право `publications`): заявка модуля — имя и пути на нём — живёт в `core.json`; ядро
//! ведёт за неё запись `ip http proxy <имя>` и таблицу входа. Свои записи — только имена из `owned`: поля под
//! метку у записи нет, чужая не правится и не снимается (B4). Поводы сверить записи — старт ядра, заявка,
//! отзыв, «Применить» (B7), имя панели и смена её адреса (`panel`); показ состояния роутер читает, но ничего не меняет.

mod types;
mod converge;
mod inner;
mod panel;

use types::*;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::Arc;

use awgm_proto::error::ErrorBody;
use awgm_proto::events::CoreEvent;
use awgm_proto::name::ModuleName;
use awgm_proto::ports::Proto;
use awgm_proto::publications::{Label, PathPrefix, PublicationReason, PublicationState, PublicationView, Route, Target};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use super::Modules;
use super::install::unremoved;
use crate::bus::{Bus, Event, Resource};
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

pub use types::{Cfg, Published, Refusal, Overview};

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
    fixed: Option<SocketAddrV4>,
    /// Почему не вышла правка nginx (B26); пишется под замком `st`.
    unpatched: std::sync::Mutex<Option<String>>,
    /// Итог последнего сведения нужных имён (`Published::wanted`); под замком — чтение роутера, команды и запись `core.json`.
    st: Mutex<States>,
}

type States = BTreeMap<Label, Now>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Now {
    fqdn: Option<String>,
    /// Почему не применено; `None` — применено.
    why: Option<ErrorBody>,
}

impl Now {
    fn new(fqdn: Option<String>, why: impl Into<ErrorBody>) -> Now {
        Now { fqdn, why: Some(why.into()) }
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

    fn stands(&self, name: &Label, to: SocketAddrV4) -> bool {
        self.record(name).is_some_and(|r| httpproxy::matches(r, to))
    }

    /// Каким имя станет, когда его запись будет на месте.
    fn aim(&self, name: &Label, owned: bool) -> Now {
        let Some(dns) = &self.dns else { return Now::new(None, NO_KEENDNS) };
        let fqdn = Some(format!("{name}.{}", dns.name));
        if !owned && self.record(name).is_some() { Now::new(fqdn, FOREIGN) } else { Now { fqdn, why: None } }
    }
}

impl Publications {
    pub fn new(store: StoreHandle<CoreData>, bus: Bus, ndms: Ndms, modules: Modules, cfg: Cfg) -> Publications {
        let Cfg { proc, ingress, nginx, fixed } = cfg;
        Publications(Arc::new(Inner { store, bus, ndms, modules, proc, ingress, nginx, fixed, unpatched: Default::default(), st: Mutex::default() }))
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

    /// «Снять» в панели: заявки всех владельцев имени, самой панели тоже. `false` — имени в реестре нет.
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
        let panel = p.panel.as_ref().map(|name| {
            let now = self.0.look(name, &st, &seen);
            Item { name: name.clone(), state: now.state(), fqdn: now.fqdn, reason: now.why, claims: BTreeMap::new() }
        });
        let items = p.claims.keys().chain(p.owned.iter().filter(|n| !p.is_panel(n))).collect::<BTreeSet<_>>().into_iter().map(|name| {
            let claims = p.claims.get(name).cloned().unwrap_or_default();
            let now = if claims.is_empty() { Now::new(None, OWNERLESS) } else { self.0.look(name, &st, &seen) };
            let (state, reason) = (now.state(), now.why.or_else(|| self.0.unpatched(claims.values().flatten())));
            Item { name: name.clone(), state, fqdn: now.fqdn, reason, claims }
        });
        let items = items.collect();
        match seen {
            Ok(r) => {
                let foreign = r.records.iter().filter(|x| !p.owned.iter().any(|o| o.as_str() == x.name));
                let foreign = foreign.map(|x| Foreign { name: x.name.clone(), upstream: upstream(x), public: x.public() }).collect();
                Overview { keendns: r.dns, ssl: r.ssl, panel, items, foreign, error: None }
            }
            Err(e) => {
                let error = Some(ErrorBody::new(PublicationReason::Router, e));
                Overview { keendns: None, ssl: false, panel, items, foreign: Vec::new(), error }
            }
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

pub(super) fn view(name: &Label, now: &Now, routes: Vec<Route>) -> PublicationView {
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
    /// Модуля нет или он без права `publications`. Манифест не прочитан — право могло быть.
    fn barred(&self, m: &ModuleName) -> bool {
        let man = self.modules.manifest(m.as_str());
        !self.modules.has(m) || man.is_some_and(|x| Granted::<grant::Publications>::from_manifest(&x).is_none())
    }
}

#[cfg(test)]
mod tests {
    mod claim;
    mod release;
    mod durability;
    mod uploads;
    mod panel;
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
    use crate::testutil::{FakeNdms, Reply, TmpDir, warns};
    use crate::tunnel::world::{World, test_world};

    /// Группа процесса модуля `hello`; у прочих процесса нет.
    const GROUP: i32 = 41;
    const HTTP: &str = "/rci/show/rc/ip/http";
    const APPLIED: (PublicationState, Option<ErrorBody>) = (PublicationState::Applied, None);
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
        httpproxy::publish(&l(name), SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9009))
    }

    /// Запись после `publish`: `auth` в ней нет.
    fn record(name: &str) -> Value {
        let mut v = publish(name)["ip"]["http"]["proxy"][name].take();
        v.as_object_mut().unwrap().remove("auth");
        v
    }

    // Мутация: у любой из причин другой код → красный.
    #[test]
    fn publications_reason_codes() {
        for (why, code) in [(NO_KEENDNS, "no_keendns"), (FOREIGN, "foreign"), (DRIFTED, "drifted"), (UNCHECKED, "unchecked"), (OWNERLESS, "ownerless"), (NO_RIGHT, "no_right")] {
            assert_eq!(ErrorBody::from(why).code, code);
        }
    }

    fn not(why: impl Into<ErrorBody>) -> (PublicationState, Option<ErrorBody>) {
        (PublicationState::NotApplied, Some(why.into()))
    }

    pub(super) fn boom() -> GuestError {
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
        pub(super) async fn put(&self, by: &str, name: &str, routes: Vec<Route>) -> Result<(PublicationState, Option<ErrorBody>), Refusal> {
            self.p.claim(&granted(), &m(by), l(name), routes.clone()).await.map(|v| {
                assert_eq!((&v.name, v.routes), (&l(name), routes));
                (v.state, v.reason)
            })
        }

        pub(super) async fn delete(&self, by: &str, name: &str) -> Result<(), Refusal> {
            self.p.release(&granted(), &m(by), &l(name)).await
        }

        /// Имя `cloud` модуля `hello` действует.
        async fn cloud(&self, a: &[&str]) {
            assert_eq!(self.put("hello", "cloud", paths(a)).await, Ok(APPLIED));
        }

        async fn state(&self, name: &str) -> (PublicationState, Option<ErrorBody>) {
            let i = self.p.overview().await.items.into_iter().find(|i| i.name == l(name)).expect("имени нет");
            (i.state, i.reason)
        }

        /// «Применить»: имя действует.
        async fn applied(&self, name: &str) {
            let i = self.p.apply().await.items.into_iter().find(|i| i.name == l(name)).expect("имени нет");
            assert_eq!(i.reason, None);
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

        pub(super) async fn seed(&self, p: Published) {
            self.w.store.update(move |c| { c.publications = p; Ok::<(), ()>(()) }).await.unwrap();
        }

        /// События публикаций модулям с прошлого вызова и число инвалидаций панели.
        pub(super) fn events(&mut self) -> (Vec<(String, String, PublicationState)>, usize) {
            let (mut out, mut told) = (Vec::new(), 0);
            while let Ok(e) = self.tap.try_recv() {
                match &*e {
                    Event::Module { to, event: CoreEvent::PublicationChanged { name, state } } => out.push((to.to_string(), name.to_string(), *state)),
                    Event::Core(CoreEvent::PublicationChanged { .. }) => panic!("событие всем модулям"),
                    Event::Invalidated { resource, .. } if *resource == Resource::Publications.into() => told += 1,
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

    const CLOUD: &str = "cloud.h.keenetic.pro";
}
