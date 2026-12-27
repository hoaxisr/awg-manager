//! Карта интерфейсов NDMS (rci B12, B14, B17): только в памяти (наблюдаемое состояние на
//! диск не пишется), ведётся хуками, читается только полным списком. Имена интерфейсов не
//! разбираются (ADR-0010): имя ядра — только ответ резолвера NDMS.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

#[cfg(test)]
mod address_tests;
mod fetch;
mod parse;

use fetch::fetch;
pub(crate) use fetch::valid_kernel_name;
#[cfg(test)]
pub(crate) use parse::map_from_fixture;

use super::hooks::{Hook, HookKind};
use super::transport::{Rci, RciError};

#[derive(Debug, Clone, PartialEq)]
pub struct Iface {
    pub id: String,
    /// Поле `type` ответа списка (`PPPoE`, `Wireguard`, `OpkgTun`).
    pub kind: String,
    pub description: String,
    pub state: String,
    pub link_up: bool,
    pub conf: String,
    pub ipv4: String,
    pub address: String,
    pub security_level: String,
    /// `ip global`: выход в интернет.
    pub global: bool,
    pub priority: i64,
    /// Датчик радио (`WifiMaster*`), °C; нет поля, ноль или не число — `None`.
    pub temperature: Option<i16>,
    /// Момент списка, из которого взята запись; хуки его не двигают — это возраст полей,
    /// которых хуки не несут (F532).
    pub fetched_at: Instant,
    /// Ответ резолвера; наружу — только через `Ifaces::kernel_name` с проверкой sysfs.
    resolved: Option<String>,
}

impl Iface {
    /// Запись, создание которой подтвердил фасад (`Created`), без свежего списка (П4,
    /// решение владельца 21.12): только что созданная NDMS-запись пуста и выключена до
    /// нашего `up` (стенд 21.12: `conf` disabled после `ifcreated`).
    pub(crate) fn created(id: &str, kind: &str, kernel: &str) -> Self {
        Self {
            id: id.to_owned(),
            kind: kind.to_owned(),
            description: String::new(),
            state: String::new(),
            link_up: false,
            conf: "disabled".to_owned(),
            ipv4: String::new(),
            address: String::new(),
            security_level: String::new(),
            global: false,
            priority: 0,
            temperature: None,
            fetched_at: Instant::now(),
            resolved: Some(kernel.to_owned()),
        }
    }
}

pub type Map = Arc<BTreeMap<String, Iface>>;
/// id, снятые хуком `ifdestroyed` во время полёта: полёт их резолвер не спрашивает.
type Gone = Arc<Mutex<HashSet<String>>>;
type Reply = oneshot::Sender<Result<Map, RciError>>;

enum Cmd {
    Hook(Hook),
    Imported(Hook),
    /// Только тесты: своя запись карту не грязнит (П1), снаружи «грязно» дают хуки.
    #[cfg(test)]
    Dirty,
    Snapshot(Duration, Reply),
    Current(oneshot::Sender<Map>),
    Confirm(Reply),
    Listed(u64, Result<Listed, RciError>),
    Hold(oneshot::Sender<()>),
    Release,
}

/// Итог полёта: карта списка и ответы резолвера (`None` — ответа нет или он негоден:
/// не запоминается ничего, спросит следующий список).
struct Listed {
    at: Instant,
    map: BTreeMap<String, Iface>,
    names: Option<Vec<(String, Option<String>)>>,
}

#[derive(Clone)]
pub struct Ifaces {
    cmds: mpsc::UnboundedSender<Cmd>,
    lists: watch::Receiver<()>,
    sysfs: Arc<PathBuf>,
}

/// Запускает задачу-владельца карты. Первый список — по первому `snapshot`.
/// `sysfs` на роутере — `/sys/class/net`.
pub fn spawn(rci: Rci, sysfs: PathBuf) -> Ifaces {
    let (cmds, mut rx) = mpsc::unbounded_channel();
    // Полёты шлют итог по слабой ссылке: владелец живёт, пока жив хоть один `Ifaces`.
    let back = cmds.downgrade();
    let mut st = State::default();
    let lists = st.lists.subscribe();
    tokio::spawn(async move {
        while let Some(cmd) = rx.recv().await {
            match cmd {
                Cmd::Hook(h) => st.hook(h),
                Cmd::Imported(h) => st.imported(h),
                #[cfg(test)]
                Cmd::Dirty => st.mark_dirty(),
                Cmd::Snapshot(max_age, reply) => st.snapshot(max_age, reply),
                Cmd::Current(reply) => drop(reply.send(st.map.clone())),
                Cmd::Confirm(reply) => st.confirm(reply),
                Cmd::Listed(seq, res) => st.listed(seq, res),
                Cmd::Hold(reply) => st.hold(reply),
                Cmd::Release => st.holds -= 1,
            }
            if let Some((seq, known, gone)) = st.start() {
                let (rci, back) = (rci.clone(), back.clone());
                // Владелец не ждёт RCI сам: хуки и вызовы обслуживаются и во время списка.
                tokio::spawn(async move {
                    let res = fetch(&rci, known, &gone).await;
                    if let Some(tx) = back.upgrade() {
                        let _ = tx.send(Cmd::Listed(seq, res));
                    }
                });
            }
        }
    });
    Ifaces { cmds, lists, sysfs: Arc::new(sysfs) }
}

impl Ifaces {
    pub fn apply(&self, h: Hook) {
        // Владелец завершается только вместе с последним `Ifaces` — отказа отправки нет.
        let _ = self.cmds.send(Cmd::Hook(h));
    }

    /// `ifcreated` своего импорта nativewg (П5): см. `State::imported`.
    pub fn apply_imported(&self, h: Hook) {
        let _ = self.cmds.send(Cmd::Imported(h));
    }

    #[cfg(test)]
    pub fn mark_dirty(&self) {
        let _ = self.cmds.send(Cmd::Dirty);
    }

    /// Карта «грязная» или старше `max_age` — один полный список, иначе текущая карта.
    pub async fn snapshot(&self, max_age: Duration) -> Result<Map, RciError> {
        self.ask(|r| Cmd::Snapshot(max_age, r)).await
    }

    /// Карта как есть, без списка, даже «грязная» (финальное ревью I2): модели WAN
    /// супервизора хватает хуков — список на каждую пачку хуков при грязной карте (своя
    /// запись, хук в полёте) давал бы GET на пачку во время шторма (B14).
    pub async fn current(&self) -> Result<Map, RciError> {
        let (tx, rx) = oneshot::channel();
        self.cmds.send(Cmd::Current(tx)).map_err(|_| RciError::Closed)?;
        rx.await.map_err(|_| RciError::Closed)
    }

    /// Меняется с каждым применённым списком, кто бы его ни запросил; к этому времени он уже в `current`. Прошлые
    /// списки — не в счёт.
    pub fn lists(&self) -> watch::Receiver<()> {
        let mut rx = self.lists.clone();
        rx.mark_unchanged();
        rx
    }

    /// Всегда свежий полный список (rci B12): перед решением о записи.
    pub async fn confirm(&self, id: &str) -> Result<Option<Iface>, RciError> {
        Ok(self.confirm_all().await?.get(id).cloned())
    }

    /// То же — вся карта: выбор свободного `OpkgTun` смотрит весь свежий список (tunnels B8).
    pub async fn confirm_all(&self) -> Result<Map, RciError> {
        self.ask(Cmd::Confirm).await
    }

    /// Имя ядра — ответ резолвера, если устройство есть в sysfs в момент вызова: после
    /// списка оно могло исчезнуть (hotplug, снос). `stat` по sysfs — не флеш.
    pub fn kernel_name(&self, iface: &Iface) -> Option<String> {
        let name = iface.resolved.as_ref()?;
        std::fs::symlink_metadata(self.sysfs.join(name)).is_ok().then(|| name.clone())
    }

    /// Барьер списков (D-N1, tunnels B9): ждёт конца списка в полёте; пока жив `ListHold`,
    /// новый список не стартует, `snapshot`/`confirm` ждут. Нужен на время подмены
    /// устройства: список посреди неё увидел бы запись без устройства.
    ///
    /// Пока держишь `ListHold`, не звать `snapshot`/`confirm` (и `create` фасада): они ждут
    /// список, который удержание не даёт начать, — взаимоблокировка.
    pub async fn hold_lists(&self) -> ListHold {
        let (reply, done) = oneshot::channel();
        let _ = self.cmds.send(Cmd::Hold(reply));
        // Удержание создано до ожидания: отменённый вызов снимает его своим `drop`.
        let hold = ListHold { cmds: self.cmds.clone() };
        let _ = done.await;
        hold
    }

    async fn ask(&self, cmd: impl FnOnce(Reply) -> Cmd) -> Result<Map, RciError> {
        let (tx, rx) = oneshot::channel();
        self.cmds.send(cmd(tx)).map_err(|_| RciError::Closed)?;
        rx.await.map_err(|_| RciError::Closed)?
    }
}

/// Удержание списков; `drop` отпускает. Вложенные удержания считаются.
pub struct ListHold {
    cmds: mpsc::UnboundedSender<Cmd>,
}

impl Drop for ListHold {
    fn drop(&mut self) {
        // Владелец живёт, пока жив хоть один отправитель, — включая этот.
        let _ = self.cmds.send(Cmd::Release);
    }
}

/// Состояние владельца. Полёты (списки) нумеруются с 1 и идут по одному.
struct State {
    map: Map,
    listed_at: Option<Instant>,
    /// id → имя ядра: ответ резолвера (`None` — спрашивали, годного имени нет) или имя из
    /// хука. Только id из последнего списка и id, чьё имя хук принёс во время полёта.
    names: HashMap<String, Option<String>>,
    /// id, чьё имя принёс хук во время текущего полёта: список, снятый до хука, их ещё не
    /// видит — `listed` их имена не выбрасывает. Новый набор на каждый полёт.
    hooked: HashSet<String>,
    /// Хуки слоёв и адреса, пришедшие во время текущего полёта: `listed` накладывает их на
    /// карту списка по порядку (финальное ревью I2) — список, снятый до хука, иначе затёр
    /// бы правку, а «грязно» на каждый такой хук давало бы новый список на каждую пачку.
    replay: Vec<Hook>,
    /// Номер следующего полёта.
    next: u64,
    /// Номер последнего применённого списка (0 — ещё не было).
    applied: u64,
    lists: watch::Sender<()>,
    /// Метка «грязно»: годится список с номером не меньше. Карта чистая, пока `applied >= need`.
    need: u64,
    flying: Option<u64>,
    /// Снятые во время текущего полёта; новый набор на каждый полёт.
    gone: Gone,
    /// Ждущие и минимальный номер списка, который им годится.
    waiters: Vec<(u64, Reply)>,
    /// Живые `ListHold`: счёт растёт сразу при запросе — запрошенное удержание уже не даёт
    /// начать следующий список, — а ответ ждёт конца списка в полёте.
    holds: usize,
    held: Vec<oneshot::Sender<()>>,
}

impl Default for State {
    fn default() -> Self {
        // Списка ещё не было — карта «грязная».
        State {
            map: Map::default(),
            listed_at: None,
            names: HashMap::new(),
            next: 1,
            applied: 0,
            lists: watch::Sender::new(()),
            need: 1,
            flying: None,
            gone: Gone::default(),
            waiters: Vec::new(),
            holds: 0,
            held: Vec::new(),
            hooked: HashSet::new(),
            replay: Vec::new(),
        }
    }
}

impl State {
    fn dirty(&self) -> bool {
        self.applied < self.need
    }

    /// К полёту, начатому до этой метки, присоединиться нельзя (B14).
    fn mark_dirty(&mut self) {
        self.need = self.next;
    }

    fn hook(&mut self, h: Hook) {
        // Список в воздухе мог быть снят до события хука: правка слоя или адреса
        // накладывается на него заново (`replay`), существование — «грязно» ниже.
        if self.flying.is_some() {
            match h.kind {
                // Мьютекс не держится через await ни здесь, ни в полёте — паники под ним нет.
                HookKind::IfDestroyed => drop(self.gone.lock().unwrap_or_else(PoisonError::into_inner).insert(h.id.clone())),
                HookKind::IfLayerChanged | HookKind::IfIpChanged => self.replay.push(h.clone()),
                HookKind::IfCreated | HookKind::Time => {}
            }
        }
        // Имя ядра из хука (B17): годное по той же проверке, что ответ резолвера, —
        // запоминается, резолвер о нём не спрашивают. У `ifdestroyed` имя — о снятой записи.
        if h.kind != HookKind::IfDestroyed
            && let Some(name) = valid_kernel_name(&h.id, &h.system_name)
        {
            self.names.insert(h.id.clone(), Some(name.to_owned()));
            if self.flying.is_some() {
                self.hooked.insert(h.id.clone());
            }
            self.edit(&h.id, |i| i.resolved = Some(name.to_owned()));
        }
        match h.kind {
            // Существование правит только список: запись кладёт только он.
            HookKind::IfCreated => self.mark_dirty(),
            // Ответ резолвера — о снятой записи: id, созданный заново, спрашивается снова.
            // Вне полёта запись просто убирается — список ради сноса не нужен (решение
            // владельца 21.12: списки — на чужое появление); в полёте его ответ мог быть снят
            // до сноса — «грязно».
            HookKind::IfDestroyed => {
                self.names.remove(&h.id);
                if self.flying.is_some() {
                    self.mark_dirty();
                } else if self.map.contains_key(&h.id) {
                    Arc::make_mut(&mut self.map).remove(&h.id);
                }
            }
            HookKind::IfLayerChanged | HookKind::IfIpChanged => {
                if self.map.contains_key(&h.id) {
                    fields(&mut self.map, &h);
                    // Адрес снят или сменён у выключенного (KN-1810, 5.2.2: приходит новый) — какой он, знает список.
                    if h.kind == HookKind::IfIpChanged && self.map[&h.id].ipv4 == "disabled" {
                        self.mark_dirty();
                    }
                }
            }
            HookKind::Time => {}
        }
    }

    /// Своя запись импорта (П5): id и имя ядра из хука, тип — Wireguard; запись кладётся
    /// сама, без «грязно» — список ради своей записи не нужен. Остальное (описание, уровень)
    /// дописывают хуки и следующий список. В полёте или без годного имени — как чужая:
    /// полёт мог снять список до появления записи (B14), имя без хука спросит резолвер (B17).
    fn imported(&mut self, h: Hook) {
        match valid_kernel_name(&h.id, &h.system_name) {
            Some(k) if self.flying.is_none() => {
                self.names.insert(h.id.clone(), Some(k.to_owned()));
                let i = Iface::created(&h.id, "Wireguard", k);
                Arc::make_mut(&mut self.map).entry(h.id.clone()).or_insert(i);
            }
            _ => self.hook(h),
        }
    }

    pub(super) fn hold(&mut self, reply: oneshot::Sender<()>) {
        self.holds += 1;
        if self.flying.is_some() {
            self.held.push(reply);
        } else {
            let _ = reply.send(());
        }
    }

    /// Правка известного id; неизвестный — игнор (запись кладёт только список).
    pub(super) fn edit(&mut self, id: &str, f: impl FnOnce(&mut Iface)) {
        if self.map.contains_key(id) {
            // Ключ есть (проверено строкой выше).
            f(Arc::make_mut(&mut self.map).get_mut(id).expect("known id"));
        }
    }

    fn snapshot(&mut self, max_age: Duration, reply: Reply) {
        let fresh = self.listed_at.is_some_and(|t| t.elapsed() <= max_age);
        if !self.dirty() && fresh {
            let _ = reply.send(Ok(self.map.clone()));
            return;
        }
        // Чистая, но старая: годится и список в полёте — он начат после применённого.
        let want = if self.dirty() { self.need } else { self.flying.unwrap_or(self.next) };
        self.waiters.push((want, reply));
    }

    /// Только список, начатый после вызова.
    pub(super) fn confirm(&mut self, reply: Reply) {
        self.waiters.push((self.next, reply));
    }

    /// Следующий полёт, если кто-то ждёт и ни один не летит. Повтора по таймеру нет:
    /// полёт начинается только по ждущему вызову. `known` — id, о которых резолвер уже спрашивали.
    pub(super) fn start(&mut self) -> Option<(u64, HashSet<String>, Gone)> {
        // Вызывающий бросил ожидание — список ради него не нужен.
        self.waiters.retain(|(_, r)| !r.is_closed());
        if self.flying.is_some() || self.holds > 0 || self.waiters.is_empty() {
            return None;
        }
        let seq = self.next;
        self.next += 1;
        self.flying = Some(seq);
        self.gone = Gone::default();
        self.hooked.clear();
        self.replay.clear();
        Some((seq, self.names.keys().cloned().collect(), self.gone.clone()))
    }

    fn listed(&mut self, seq: u64, res: Result<Listed, RciError>) {
        if self.flying == Some(seq) {
            self.flying = None;
            for h in self.held.drain(..) {
                let _ = h.send(());
            }
        }
        // Ответ списка, начатого раньше применённого, устарел (B14).
        if seq <= self.applied {
            return;
        }
        let res = res.map(|Listed { at, mut map, names }| {
            // Ушедший из списка id уходит и из памяти резолвера — кроме имён, принесённых хуком
            // во время этого полёта: список снят до хука и записи ещё не видит.
            let hooked = std::mem::take(&mut self.hooked);
            self.names.retain(|id, _| map.contains_key(id) || hooked.contains(id));
            // Имя из хука, пришедшего во время полёта, ответ резолвера не затирает.
            for (id, n) in names.into_iter().flatten() {
                self.names.entry(id).or_insert(n);
            }
            for (id, i) in &mut map {
                i.resolved = self.names.get(id).cloned().flatten();
            }
            let mut map = Arc::new(map);
            for h in std::mem::take(&mut self.replay) {
                if map.contains_key(&h.id) {
                    fields(&mut map, &h);
                }
            }
            self.applied = seq;
            self.listed_at = Some(at);
            self.map = map;
            self.lists.send_replace(());
            self.map.clone()
        });
        // Сбой: `applied` не сдвинут — карта остаётся «грязной»; ждущие этого полёта
        // получают ошибку, повтор — следующим вызовом.
        let (done, rest): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.waiters).into_iter().partition(|(w, _)| *w <= seq);
        self.waiters = rest;
        for (_, reply) in done {
            let _ = reply.send(match &res {
                Ok(m) => Ok(m.clone()),
                Err(e) => Err(dup(e)),
            });
        }
    }
}

/// Поля записи из хука слоя или адреса; id обязан быть в карте (проверяет вызывающий —
/// неизвестный id карта игнорирует: запись кладёт только список).
fn fields(map: &mut Map, h: &Hook) {
    // Ключ есть (проверено вызывающим).
    let i = Arc::make_mut(map).get_mut(&h.id).expect("known id");
    match h.kind {
        HookKind::IfLayerChanged => match h.layer.as_str() {
            "conf" => i.conf = h.level.clone(),
            "link" => i.link_up = h.level == "running",
            "ctrl" => i.state = if h.level == "running" { "up" } else { "down" }.into(),
            "ipv4" => i.ipv4 = h.level.clone(),
            _ => {}
        },
        // Адрес снят: сначала `ipv4=disabled`, затем этот хук — со старым адресом (KN-1810, 5.2.2).
        HookKind::IfIpChanged if i.ipv4 == "disabled" => i.address.clear(),
        // Не IPv4 — не наш: в списке `address` — всегда IPv4.
        HookKind::IfIpChanged if h.address.parse::<std::net::Ipv4Addr>().is_ok() => i.address = h.address.clone(),
        HookKind::IfIpChanged | HookKind::IfCreated | HookKind::IfDestroyed | HookKind::Time => {}
    }
}

/// Копия ошибки для каждого ждущего: `RciError` не `Clone` из-за `io::Error`.
fn dup(e: &RciError) -> RciError {
    match e {
        RciError::Connect { addr, source } => {
            RciError::Connect { addr: addr.clone(), source: io::Error::new(source.kind(), source.to_string()) }
        }
        RciError::Lost { op } => RciError::Lost { op: op.clone() },
        RciError::Timeout { op, stage } => RciError::Timeout { op: op.clone(), stage: *stage },
        RciError::Http { op, status, detail } => {
            RciError::Http { op: op.clone(), status: *status, detail: detail.clone() }
        }
        RciError::Body { op, msg } => RciError::Body { op: op.clone(), msg: msg.clone() },
        RciError::BadPath { op, msg } => RciError::BadPath { op: op.clone(), msg: msg.clone() },
        RciError::Closed => RciError::Closed,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    mod snapshot;
    mod names;
    use names::*;
    use super::*;
    use crate::ndms::ifaces::parse::parse_list;
    use crate::testutil::prod_sources;
    use crate::ndms::transport::tests::{read_req, resp};
    use crate::ndms::transport::{self, RciConfig};
    use crate::testutil::TmpDir;
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio::sync::{oneshot, watch};

    const KN1810: &str = include_str!("testdata/show_interface_kn1810.json");

    /// Фейк ndm: GET полного списка (счётчик, задержка, отказ) и POST резолвера имён.
    struct Fake {
        rci: Rci,
        gets: watch::Receiver<usize>,
        /// Первые строки голов запросов (нижний регистр — так их отдаёт `read_req`).
        lines: Arc<Mutex<Vec<String>>>,
        posts: Arc<Mutex<Vec<Value>>>,
        /// Тело списка снимается в момент приёма GET — до задержки.
        list: Arc<Mutex<Value>>,
        hold: watch::Sender<bool>,
        fail: Arc<AtomicBool>,
        /// Ответ резолвера короче запроса на один элемент.
        short: Arc<AtomicBool>,
        /// id → ответ резолвера; нет в карте — пустая строка.
        kernel: Arc<Mutex<HashMap<String, String>>>,
    }

    async fn fake(list: Value) -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (gets_tx, gets) = watch::channel(0usize);
        let gets_tx = Arc::new(gets_tx);
        let (hold, hold_rx) = watch::channel(false);
        let f = Fake {
            rci: transport::spawn(RciConfig { addr, ..RciConfig::router() }),
            gets,
            lines: Arc::default(),
            posts: Arc::default(),
            list: Arc::new(Mutex::new(list)),
            hold,
            fail: Arc::default(),
            short: Arc::default(),
            kernel: Arc::default(),
        };
        let (lines, posts, list, fail, short, kernel) =
            (f.lines.clone(), f.posts.clone(), f.list.clone(), f.fail.clone(), f.short.clone(), f.kernel.clone());
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let (lines, posts, list, fail, short, kernel, gets_tx, mut hold_rx) = (
                    lines.clone(),
                    posts.clone(),
                    list.clone(),
                    fail.clone(),
                    short.clone(),
                    kernel.clone(),
                    gets_tx.clone(),
                    hold_rx.clone(),
                );
                tokio::spawn(async move {
                    while let Some((head, body)) = read_req(&mut s).await {
                        let line = head.lines().next().unwrap().to_owned();
                        lines.lock().unwrap().push(line.clone());
                        let text = if line == "get /rci/show/interface/ http/1.1" {
                            let body = list.lock().unwrap().to_string();
                            gets_tx.send_modify(|n| *n += 1);
                            hold_rx.wait_for(|h| !*h).await.unwrap();
                            if fail.load(Ordering::SeqCst) {
                                s.write_all(resp("500 Internal Server Error", "", "").as_bytes()).await.unwrap();
                                continue;
                            }
                            body
                        } else {
                            assert_eq!(line, "post /rci/ http/1.1");
                            let req: Value = serde_json::from_slice(&body).unwrap();
                            posts.lock().unwrap().push(req.clone());
                            let k = kernel.lock().unwrap();
                            let one = |c: &Value| {
                                let id = c["show"]["interface"]["system-name"]["name"].as_str().unwrap();
                                json!({"show":{"interface":{"system-name": k.get(id).cloned().unwrap_or_default()}}})
                            };
                            match &req {
                                Value::Array(cmds) => {
                                    let mut out: Vec<Value> = cmds.iter().map(one).collect();
                                    if short.load(Ordering::SeqCst) {
                                        out.pop();
                                    }
                                    Value::Array(out).to_string()
                                }
                                c => one(c).to_string(),
                            }
                        };
                        s.write_all(resp("200 OK", "", &text).as_bytes()).await.unwrap();
                    }
                });
            }
        });
        f
    }

    impl Fake {
        fn ifaces(&self, sysfs: &Path) -> Ifaces {
            spawn(self.rci.clone(), sysfs.to_owned())
        }
        /// Первый список: начат и стоит, пока держит `hold`.
        async fn held_list(&self, ifs: &Ifaces) -> tokio::task::JoinHandle<Result<Map, RciError>> {
            self.hold.send_replace(true);
            let ifs = ifs.clone();
            let first = tokio::spawn(async move { ifs.snapshot(Duration::MAX).await });
            let mut gets = self.gets.clone();
            awgm_devkit::within("список не начат", gets.wait_for(|n| *n == 1)).await.unwrap();
            first
        }
        fn gets(&self) -> usize {
            *self.gets.borrow()
        }
        fn posts(&self) -> Vec<Value> {
            self.posts.lock().unwrap().clone()
        }
        fn set_list(&self, v: Value) {
            *self.list.lock().unwrap() = v;
        }
    }

    fn kn1810() -> Value {
        serde_json::from_str(KN1810).unwrap()
    }

    fn with(mut v: Value, key: &str, entry: Value) -> Value {
        v.as_object_mut().unwrap().insert(key.into(), entry);
        v
    }

    fn without(mut v: Value, key: &str) -> Value {
        v.as_object_mut().unwrap().remove(key).unwrap();
        v
    }

    pub(crate) fn hook(kind: HookKind, id: &str, layer: &str, level: &str, address: &str) -> Hook {
        Hook {
            kind,
            id: id.into(),
            system_name: String::new(),
            layer: layer.into(),
            level: level.into(),
            address: address.into(),
        }
    }

    fn created(id: &str) -> Hook {
        hook(HookKind::IfCreated, id, "", "", "")
    }

    pub(super) fn layer(id: &str, layer_: &str, level: &str) -> Hook {
        hook(HookKind::IfLayerChanged, id, layer_, level, "")
    }

    fn ids(m: &BTreeMap<String, Iface>) -> Vec<&str> {
        m.keys().map(String::as_str).collect()
    }

    /// Резолвер-запрос одного id (форма Go `query/interfaces.go:832-857`).
    fn sys_name_cmd(id: &str) -> Value {
        json!({"show":{"interface":{"system-name":{"name": id}}}})
    }

    // --- Состояние без транспорта: то, что нельзя увидеть снаружи без запроса. ---

    /// Состояние после применённого списка `v`.
    pub(super) fn listed_state(v: &Value) -> State {
        let mut st = State::default();
        let (tx, _rx) = oneshot::channel();
        st.snapshot(Duration::MAX, tx);
        let (seq, ..) = st.start().unwrap();
        st.listed(seq, Ok(Listed { at: Instant::now(), map: parse_list(v, Instant::now()).unwrap(), names: None }));
        assert!(!st.dirty());
        st
    }

    fn one_iface() -> Value {
        json!({"Wg": {"id": "Wireguard3", "description": "d", "state": "up", "link": "down",
            "conf-layer": "running", "address": "10.0.0.1", "security-level": "public", "priority": 7,
            "summary": {"layer": {"ipv4": "pending"}}}})
    }

    // --- P3, задача 5: тип записи, имя ядра из хука, барьер списков (FakeNdms).
}
