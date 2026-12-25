//! Карта интерфейсов NDMS (rci B12, B14, B17): только в памяти (наблюдаемое состояние на
//! диск не пишется), ведётся хуками, читается только полным списком. Имена интерфейсов не
//! разбираются (ADR-0010): имя ядра — только ответ резолвера NDMS.

use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::hooks::{Hook, HookKind};
use super::transport::{Rci, RciError};

/// Полный список. Чтения по имени нет (F546: `show/interface/X` стоит как весь список).
const LIST: &str = "show/interface/";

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
    sysfs: Arc<PathBuf>,
}

/// Запускает задачу-владельца карты. Первый список — по первому `snapshot`.
/// `sysfs` на роутере — `/sys/class/net`.
pub fn spawn(rci: Rci, sysfs: PathBuf) -> Ifaces {
    let (cmds, mut rx) = mpsc::unbounded_channel();
    // Полёты шлют итог по слабой ссылке: владелец живёт, пока жив хоть один `Ifaces`.
    let back = cmds.downgrade();
    tokio::spawn(async move {
        let mut st = State::default();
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
    Ifaces { cmds, sysfs: Arc::new(sysfs) }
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

    fn hold(&mut self, reply: oneshot::Sender<()>) {
        self.holds += 1;
        if self.flying.is_some() {
            self.held.push(reply);
        } else {
            let _ = reply.send(());
        }
    }

    /// Правка известного id; неизвестный — игнор (запись кладёт только список).
    fn edit(&mut self, id: &str, f: impl FnOnce(&mut Iface)) {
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
    fn confirm(&mut self, reply: Reply) {
        self.waiters.push((self.next, reply));
    }

    /// Следующий полёт, если кто-то ждёт и ни один не летит. Повтора по таймеру нет:
    /// полёт начинается только по ждущему вызову. `known` — id, о которых резолвер уже спрашивали.
    fn start(&mut self) -> Option<(u64, HashSet<String>, Gone)> {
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
        HookKind::IfIpChanged if !h.address.is_empty() => i.address = h.address.clone(),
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

/// Полный список и имена ядра для id, о которых резолвер ещё не спрашивали (B17). id,
/// снятый хуком, пока шёл список, не спрашивается: записи уже нет, вопрос — E в журнале
/// роутера. Хук, пришедший после POST резолвера, не ловится — окно сужено, не закрыто.
async fn fetch(rci: &Rci, known: HashSet<String>, gone: &Mutex<HashSet<String>>) -> Result<Listed, RciError> {
    let at = Instant::now();
    let map = parse_list(&rci.get(LIST).await?, at)?;
    let gone = gone.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let todo: Vec<&String> = map.keys().filter(|id| !known.contains(*id) && !gone.contains(*id)).collect();
    let names = resolve(rci, &todo).await;
    Ok(Listed { at, map, names })
}

/// Ключ записи — `id` тела, не ключ ответа: порты приходят под `"0".."4"` (F473). Запись
/// без `id` пропускается — положить её не под чем. Поле чужого типа читается как пустое,
/// а не роняет запись.
fn parse_list(v: &Value, at: Instant) -> Result<BTreeMap<String, Iface>, RciError> {
    let Value::Object(entries) = v else {
        return Err(RciError::Body { op: format!("GET /rci/{LIST}"), msg: "список интерфейсов — не объект".into() });
    };
    let s = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let layer = |e: &Value, k: &str| s(&e["summary"]["layer"], k);
    let mut map = BTreeMap::new();
    for e in entries.values() {
        let id = s(e, "id");
        if id.is_empty() {
            continue;
        }
        // `conf-layer` на старых прошивках; иначе — `summary.layer.conf` (как Go `wireToInterface`).
        let conf = Some(s(e, "conf-layer")).filter(|c| !c.is_empty()).unwrap_or_else(|| layer(e, "conf"));
        let i = Iface {
            id: id.clone(),
            kind: s(e, "type"),
            description: s(e, "description"),
            state: s(e, "state"),
            link_up: s(e, "link") == "up",
            conf,
            ipv4: layer(e, "ipv4"),
            address: s(e, "address"),
            security_level: s(e, "security-level"),
            global: e.get("global").and_then(Value::as_bool).unwrap_or_default(),
            priority: e.get("priority").and_then(Value::as_i64).unwrap_or_default(),
            fetched_at: at,
            resolved: None,
        };
        map.insert(id, i);
    }
    Ok(map)
}

/// Тот же разбор, что у списка, — для фейка и тестов вне модуля (`resolved` приватно).
#[cfg(test)]
pub(crate) fn map_from_fixture(json: &str) -> BTreeMap<String, Iface> {
    parse_list(&serde_json::from_str(json).unwrap(), Instant::now()).unwrap()
}

/// Резолвер имён ядра (форма Go `query/interfaces.go:832-857`): один id — одиночная команда,
/// больше — один POST массивом (по одному — 22 запроса, ~0,6 с на стенде). Имя в теле POST,
/// не в URI: `/` в id NDMS принял бы за разделитель пути (B4). Сбой транспорта или ответ
/// не той формы — `None`, не запоминается ничего.
async fn resolve(rci: &Rci, todo: &[&String]) -> Option<Vec<(String, Option<String>)>> {
    let cmd = |id: &str| json!({"show": {"interface": {"system-name": {"name": id}}}});
    let post = |body: Value| async move {
        rci.post(&body).await.map_err(|e| crate::log::warn(format_args!("резолвер имён ядра: {e} — спросит следующий список"))).ok()
    };
    let replies = match todo {
        [] => return Some(Vec::new()),
        [id] => vec![post(cmd(id)).await?],
        _ => {
            let body = Value::Array(todo.iter().map(|id| cmd(id)).collect());
            match post(body).await? {
                Value::Array(a) if a.len() == todo.len() => a,
                _ => return None,
            }
        }
    };
    Some(todo.iter().zip(replies).map(|(id, r)| ((*id).clone(), candidate(id, &r))).collect())
}

/// Ответ резолвера: `.show.interface."system-name"` строкой или `{"result": ...}`.
fn candidate(id: &str, reply: &Value) -> Option<String> {
    let v = &reply["show"]["interface"]["system-name"];
    let name = v.as_str().or_else(|| v.get("result").and_then(Value::as_str))?;
    valid_kernel_name(id, name).map(str::to_owned)
}

/// Имя ядра годно, если непусто, не равно id, ≤ 15 символов (IFNAMSIZ-1) и из
/// `[a-z0-9._-]` с буквой первой. Одна проверка для резолвера и для хука (B17).
pub(crate) fn valid_kernel_name<'a>(id: &str, name: &'a str) -> Option<&'a str> {
    let b = name.as_bytes();
    let ok = name != id
        && (1..=15).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c));
    ok.then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::hooks::HookKind;
    use crate::testutil::prod_sources;
    use crate::ndms::transport::tests::{read_req, resp};
    use crate::ndms::transport::{self, RciConfig};
    use crate::testutil::TmpDir;
    use serde_json::json;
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

    fn hook(kind: HookKind, id: &str, layer: &str, level: &str, address: &str) -> Hook {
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

    fn layer(id: &str, layer_: &str, level: &str) -> Hook {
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
    fn listed_state(v: &Value) -> State {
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

    #[tokio::test]
    async fn rci_b12_key_is_body_id_not_reply_key() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let m = f.ifaces(&d).snapshot(Duration::MAX).await.unwrap();
        assert_eq!(m.len(), 11);
        assert!(m.contains_key("GigabitEthernet1/0") && m.contains_key("GigabitEthernet0/0"), "{:?}", ids(&m));
        assert!(!m.contains_key("0") && !m.contains_key("1"));
        let g = &m["GigabitEthernet1"];
        assert_eq!(
            (g.id.as_str(), g.description.as_str(), g.state.as_str(), g.security_level.as_str(), g.ipv4.as_str()),
            ("GigabitEthernet1", "Broadband connection", "up", "public", "pending")
        );
        let w = parse_list(&one_iface(), Instant::now()).unwrap();
        let w = &w["Wireguard3"];
        assert_eq!((w.link_up, w.conf.as_str(), w.address.as_str(), w.priority), (false, "running", "10.0.0.1", 7));
    }

    #[tokio::test]
    async fn rci_b12_snapshot_respects_max_age() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        ifs.snapshot(Duration::from_secs(60)).await.unwrap();
        ifs.snapshot(Duration::from_secs(60)).await.unwrap();
        assert_eq!(f.gets(), 1, "свежая чистая карта — без списка");
        tokio::time::sleep(Duration::from_millis(30)).await;
        ifs.snapshot(Duration::from_millis(10)).await.unwrap();
        assert_eq!(f.gets(), 2, "старше max_age — один список");
    }

    #[tokio::test]
    async fn rci_b12_confirm_always_lists() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(ifs.confirm("PPPoE0").await.unwrap().unwrap().id, "PPPoE0");
        assert_eq!(f.gets(), 2);
        assert!(ifs.confirm("Nope0").await.unwrap().is_none());
        assert_eq!(f.gets(), 3);
    }

    #[tokio::test]
    async fn rci_b14_exist_hooks_mark_dirty_only() {
        // Появление карту не правит: только «грязно». Снос вне полёта — запись убрана,
        // списка не нужно (решение владельца 21.12). Мутация: снос → «грязно» → красный.
        let mut st = listed_state(&kn1810());
        let before = st.map.clone();
        st.hook(created("New0"));
        assert!(Arc::ptr_eq(&before, &st.map) && st.dirty());
        let mut st = listed_state(&kn1810());
        st.hook(hook(HookKind::IfDestroyed, "PPPoE0", "", "", ""));
        assert!(!st.map.contains_key("PPPoE0") && !st.dirty());

        // Снаружи: следующий snapshot — второй список.
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        ifs.snapshot(Duration::MAX).await.unwrap();
        f.set_list(with(kn1810(), "New0", json!({"id": "New0"})));
        ifs.apply(created("New0"));
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(f.gets(), 2);
        assert!(m.contains_key("New0"));
        f.set_list(without(kn1810(), "PPPoE0"));
        ifs.apply(hook(HookKind::IfDestroyed, "PPPoE0", "", "", ""));
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(f.gets(), 2);
        assert!(!m.contains_key("PPPoE0"));
    }

    #[tokio::test]
    async fn rci_b14_burst_gives_at_most_two_lists() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        f.hold.send_replace(true);
        let first = tokio::spawn({
            let ifs = ifs.clone();
            async move { ifs.snapshot(Duration::MAX).await }
        });
        let mut gets = f.gets.clone();
        tokio::time::timeout(Duration::from_secs(10), gets.wait_for(|n| *n == 1)).await.expect("список не начат").unwrap();
        for i in 0..20 {
            ifs.apply(created(&format!("New{i}")));
        }
        let rest: Vec<_> = (0..10)
            .map(|_| {
                let ifs = ifs.clone();
                tokio::spawn(async move { ifs.snapshot(Duration::MAX).await })
            })
            .collect();
        tokio::task::yield_now().await;
        f.set_list(with(kn1810(), "New0", json!({"id": "New0"})));
        f.hold.send_replace(false);
        assert!(!first.await.unwrap().unwrap().contains_key("New0"), "первый получил свой список");
        for r in rest {
            assert!(r.await.unwrap().unwrap().contains_key("New0"), "карта второго списка");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(f.gets(), 2);
    }

    #[test]
    fn rci_b14_out_of_order_list_dropped() {
        let mut st = listed_state(&kn1810());
        st.mark_dirty();
        let (tx, _rx) = oneshot::channel();
        st.snapshot(Duration::MAX, tx);
        let (seq, ..) = st.start().unwrap();
        assert_eq!(seq, 2);
        let two = with(kn1810(), "New0", json!({"id": "New0"}));
        st.listed(2, Ok(Listed { at: Instant::now(), map: parse_list(&two, Instant::now()).unwrap(), names: None }));
        // Запоздалый ответ полёта №1 после применённого №2.
        st.listed(1, Ok(Listed { at: Instant::now(), map: parse_list(&kn1810(), Instant::now()).unwrap(), names: None }));
        assert!(st.map.contains_key("New0"));
    }

    #[tokio::test]
    async fn rci_b14_layer_link_and_ctrl_are_independent() {
        let mut st = listed_state(&one_iface());
        let base = st.map["Wireguard3"].clone();
        let step = |st: &mut State, h: Hook, f: &dyn Fn(&mut Iface)| {
            let mut want = st.map["Wireguard3"].clone();
            f(&mut want);
            st.hook(h);
            assert_eq!(st.map["Wireguard3"], want);
            assert!(!st.dirty());
        };
        step(&mut st, layer("Wireguard3", "link", "running"), &|i| i.link_up = true);
        step(&mut st, layer("Wireguard3", "ctrl", "disabled"), &|i| i.state = "down".into());
        step(&mut st, layer("Wireguard3", "ctrl", "running"), &|i| i.state = "up".into());
        step(&mut st, layer("Wireguard3", "link", "pending"), &|i| i.link_up = false);
        step(&mut st, layer("Wireguard3", "conf", "disabled"), &|i| i.conf = "disabled".into());
        step(&mut st, layer("Wireguard3", "ipv4", "running"), &|i| i.ipv4 = "running".into());
        step(&mut st, layer("Wireguard3", "ipv6", "running"), &|_| {});
        assert_eq!(st.map["Wireguard3"].fetched_at, base.fetched_at);

        // Через задачу-владельца: хук виден в карте без нового списка.
        let f = fake(one_iface()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        ifs.snapshot(Duration::MAX).await.unwrap();
        ifs.apply(layer("Wireguard3", "link", "running"));
        assert!(ifs.snapshot(Duration::MAX).await.unwrap()["Wireguard3"].link_up);
        assert_eq!(f.gets(), 1);
    }

    // Финальное ревью I2: хук слоя во время списка накладывается на его карту, а не делает
    // её «грязной». Мутации: без наложения → `link_up` из списка (false), красный; «грязно»
    // как прежде → второй список, красный.
    #[tokio::test]
    async fn rci_b14_hook_during_list_replayed_no_second_list() {
        let f = fake(one_iface()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        f.hold.send_replace(true);
        let first = tokio::spawn({
            let ifs = ifs.clone();
            async move { ifs.snapshot(Duration::MAX).await }
        });
        let mut gets = f.gets.clone();
        tokio::time::timeout(Duration::from_secs(10), gets.wait_for(|n| *n == 1)).await.expect("список не начат").unwrap();
        ifs.apply(layer("Wireguard3", "link", "running"));
        ifs.apply(hook(HookKind::IfIpChanged, "Wireguard3", "", "", "10.9.9.9"));
        f.hold.send_replace(false);
        let m = first.await.unwrap().unwrap();
        assert!(m["Wireguard3"].link_up && m["Wireguard3"].address == "10.9.9.9", "{:?}", m["Wireguard3"]);
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        assert!(m["Wireguard3"].link_up);
        assert_eq!(f.gets(), 1, "хук слоя во время списка — без второго списка");
        // `current` — карта как есть, без списка и при «грязной».
        ifs.mark_dirty();
        assert!(ifs.current().await.unwrap()["Wireguard3"].link_up);
        assert_eq!(f.gets(), 1);
    }

    // Go Snapshot_JoinerSurvivesLeaderCancel / JoinersAfterLeaderCancel_OneList: первый
    // вызывающий бросил ожидание посреди списка — остальные получают тот же список без
    // нового GET и без ошибки.
    #[tokio::test]
    async fn rci_b14_joiners_survive_first_caller_drop() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        f.hold.send_replace(true);
        let snap = |ifs: &Ifaces| {
            let ifs = ifs.clone();
            tokio::spawn(async move { ifs.snapshot(Duration::MAX).await })
        };
        let first = snap(&ifs);
        let mut gets = f.gets.clone();
        tokio::time::timeout(Duration::from_secs(10), gets.wait_for(|n| *n == 1)).await.expect("список не начат").unwrap();
        let rest: Vec<_> = (0..5).map(|_| snap(&ifs)).collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        f.hold.send_replace(false);
        let mut maps = Vec::new();
        for r in rest {
            maps.push(r.await.unwrap().expect("присоединившийся получил ошибку"));
        }
        assert_eq!(maps[0].len(), 11);
        assert!(maps.iter().all(|m| Arc::ptr_eq(m, &maps[0])), "не один и тот же список");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(f.gets(), 1, "новый GET после ухода первого");
    }

    // Go RefreshList_SkipsIDDestroyedInFlight: id, снятый хуком, пока список в полёте,
    // резолвер не спрашивает — запись уже снята, вопрос по имени даёт E в журнале роутера.
    #[tokio::test]
    async fn rci_b17_id_destroyed_in_flight_not_resolved() {
        let f = fake(with(kn1810(), "Gone", json!({"id": "UsbQmi1"}))).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        f.hold.send_replace(true);
        let first = tokio::spawn({
            let ifs = ifs.clone();
            async move { ifs.snapshot(Duration::MAX).await }
        });
        let mut gets = f.gets.clone();
        tokio::time::timeout(Duration::from_secs(10), gets.wait_for(|n| *n == 1)).await.expect("список не начат").unwrap();
        ifs.apply(hook(HookKind::IfDestroyed, "UsbQmi1", "", "", ""));
        tokio::time::sleep(Duration::from_millis(50)).await;
        f.hold.send_replace(false);
        first.await.unwrap().unwrap();
        let posts = f.posts();
        assert_eq!(posts.len(), 1, "контроль: резолвер спрошен об остальных");
        assert!(!posts[0].to_string().contains("UsbQmi1"), "снятый в полёте id спрошен: {}", posts[0]);
        assert_eq!(posts[0].as_array().unwrap().len(), 11);
    }

    #[tokio::test]
    async fn rci_b12_abandoned_snapshot_starts_no_list() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        // Один опрос отправляет запрос владельцу; ожидание брошено до его обработки.
        let mut fut = Box::pin(ifs.snapshot(Duration::MAX));
        let polled = std::future::poll_fn(|cx| std::task::Poll::Ready(fut.as_mut().poll(cx).is_pending())).await;
        assert!(polled);
        drop(fut);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(f.gets(), 0);
        ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(f.gets(), 1, "контроль: живой вызов списка дождался");
    }

    #[test]
    fn rci_b14_layer_hook_for_unknown_id_ignored() {
        let mut st = listed_state(&one_iface());
        let before = st.map.clone();
        st.hook(layer("Ghost0", "link", "running"));
        st.hook(hook(HookKind::IfIpChanged, "Ghost0", "", "", "10.9.9.9"));
        assert!(Arc::ptr_eq(&before, &st.map));
        assert!(!st.dirty());
    }

    #[test]
    fn rci_b14_ip_hook_sets_address_only() {
        let mut st = listed_state(&one_iface());
        let mut want = st.map["Wireguard3"].clone();
        st.hook(hook(HookKind::IfIpChanged, "Wireguard3", "ipv4", "running", "10.2.2.2"));
        want.address = "10.2.2.2".into();
        assert_eq!(st.map["Wireguard3"], want);
        st.hook(hook(HookKind::IfIpChanged, "Wireguard3", "", "", ""));
        assert_eq!(st.map["Wireguard3"], want, "пустой адрес не затирает");
    }

    #[test]
    fn rci_b14_fetched_at_not_moved_by_hooks() {
        let mut st = listed_state(&one_iface());
        let at = st.map["Wireguard3"].fetched_at;
        std::thread::sleep(Duration::from_millis(5));
        st.hook(layer("Wireguard3", "link", "running"));
        st.hook(hook(HookKind::IfIpChanged, "Wireguard3", "", "", "10.2.2.2"));
        assert_eq!(st.map["Wireguard3"].fetched_at, at);
    }

    #[tokio::test]
    async fn rci_b12_failed_list_keeps_dirty() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        f.fail.store(true, Ordering::SeqCst);
        let e = ifs.snapshot(Duration::MAX).await.unwrap_err();
        assert!(matches!(e, RciError::Http { status: 500, .. }), "{e:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(f.gets(), 1, "повтора по таймеру нет");
        f.fail.store(false, Ordering::SeqCst);
        assert_eq!(ifs.snapshot(Duration::MAX).await.unwrap().len(), 11);
        assert_eq!(f.gets(), 2);
    }

    #[tokio::test]
    async fn rci_b17_kernel_name_batch_only_for_new_ids() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        let posts = f.posts();
        assert_eq!(posts.len(), 1);
        let want: Vec<Value> = m.keys().map(|id| sys_name_cmd(id)).collect();
        assert_eq!(posts[0], Value::Array(want), "один POST массивом на все id");

        f.set_list(with(kn1810(), "New0", json!({"id": "New0"})));
        ifs.mark_dirty();
        ifs.snapshot(Duration::MAX).await.unwrap();
        let posts = f.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1], sys_name_cmd("New0"), "один новый id — одиночная форма");

        ifs.mark_dirty();
        ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(f.gets(), 3);
        assert_eq!(f.posts().len(), 2, "новых id нет — резолвер молчит");
    }

    // Снятый и созданный заново id — новая запись NDMS: прежний ответ резолвера не годен,
    // спрашивается заново.
    #[tokio::test]
    async fn rci_b17_destroyed_id_forgets_kernel_name() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        f.kernel.lock().unwrap().insert("PPPoE0".into(), "ppp0".into());
        for k in ["ppp0", "ppp1"] {
            std::fs::write(d.join(k), "").unwrap();
        }
        let ifs = f.ifaces(&d);
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(ifs.kernel_name(&m["PPPoE0"]).as_deref(), Some("ppp0"));
        f.kernel.lock().unwrap().insert("PPPoE0".into(), "ppp1".into());
        ifs.apply(hook(HookKind::IfDestroyed, "PPPoE0", "", "", ""));
        ifs.apply(created("PPPoE0"));
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(f.posts().last(), Some(&sys_name_cmd("PPPoE0")));
        assert_eq!(ifs.kernel_name(&m["PPPoE0"]).as_deref(), Some("ppp1"));
    }

    #[tokio::test]
    async fn rci_b17_batch_reply_length_mismatch_remembers_nothing() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        f.kernel.lock().unwrap().insert("PPPoE0".into(), "ppp0".into());
        std::fs::write(d.join("ppp0"), "").unwrap();
        let ifs = f.ifaces(&d);
        f.short.store(true, Ordering::SeqCst);
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        assert!(m.values().all(|i| ifs.kernel_name(i).is_none()));
        f.short.store(false, Ordering::SeqCst);
        ifs.mark_dirty();
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        let posts = f.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1].as_array().unwrap().len(), 11, "спрошены все id заново");
        assert_eq!(ifs.kernel_name(&m["PPPoE0"]).as_deref(), Some("ppp0"));
    }

    #[tokio::test]
    async fn rci_b17_kernel_name_checked_in_sysfs_at_read_time() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        f.kernel.lock().unwrap().insert("OpkgTun10".into(), "opkgtun0".into());
        let ifs = f.ifaces(&d);
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        let tun = &m["OpkgTun10"];
        assert_eq!(ifs.kernel_name(tun), None, "устройства нет");
        std::fs::write(d.join("opkgtun0"), "").unwrap();
        assert_eq!(ifs.kernel_name(tun).as_deref(), Some("opkgtun0"));
        std::fs::remove_file(d.join("opkgtun0")).unwrap();
        assert_eq!(ifs.kernel_name(tun), None, "устройство исчезло после списка");
        assert_eq!(f.gets(), 1);
    }

    #[tokio::test]
    async fn rci_b17_bad_candidate_rejected() {
        let f = fake(kn1810()).await;
        let d = TmpDir::new("ifaces");
        let bad = [("PPPoE0", "PPPoE0"), ("Bridge0", "averyverylongname"), ("Wireguard0", "Nwg0"), ("GigabitEthernet1", "0eth")];
        for (id, k) in bad.iter().chain(&[("OpkgTun10", "opkgtun10")]) {
            f.kernel.lock().unwrap().insert(id.to_string(), k.to_string());
            std::fs::write(d.join(k), "").unwrap();
        }
        let ifs = f.ifaces(&d);
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        for (id, _) in bad {
            assert_eq!(ifs.kernel_name(&m[id]), None, "{id}");
        }
        assert_eq!(ifs.kernel_name(&m["OpkgTun10"]).as_deref(), Some("opkgtun10"), "контроль: годное имя");
    }

    #[tokio::test]
    async fn rci_b4_slash_name_only_in_post_body() {
        let id = "GigabitEthernet0/Vlan2";
        let f = fake(json!({"Vlan2": {"id": id}})).await;
        let d = TmpDir::new("ifaces");
        let ifs = f.ifaces(&d);
        ifs.snapshot(Duration::MAX).await.unwrap();
        assert!(ifs.confirm(id).await.unwrap().is_some());
        let lines = f.lines.lock().unwrap().clone();
        assert!(lines.iter().all(|l| !l.contains("vlan2")), "{lines:?}");
        assert!(lines.contains(&"post /rci/ http/1.1".to_owned()), "{lines:?}");
        assert_eq!(f.posts(), vec![sys_name_cmd(id)]);
    }

    #[test]
    fn rci_b12_no_by_name_interface_reads() {
        let mut found = Vec::new();
        for (rel, code) in prod_sources() {
            // Путь в CLI даёт человек — это не чтение ядра.
            if rel == "cli.rs" {
                continue;
            }
            for (i, _) in code.match_indices("show/interface") {
                let lit = code[..i].ends_with('"') && code[i..].starts_with("show/interface/\"");
                found.push((rel.clone(), if lit { "list literal" } else { "show/interface" }));
            }
            for (i, _) in code.match_indices("show/rc/interface") {
                let tree = code[..i].ends_with('"') && code[i..].starts_with("show/rc/interface/\"");
                found.push((rel.clone(), if tree { "rc tree" } else { "show/rc/interface" }));
            }
            if code.contains("system-name") {
                found.push((rel.clone(), "system-name"));
            }
        }
        let own = |n| ("ndms/ifaces.rs".to_owned(), n);
        found.sort();
        // `peer_remote` — единственное чтение по имени: пиров в карте нет.
        let peers = ("ndms/facade.rs".to_owned(), "show/interface");
        // Привязки списков доступа — только в настройках; читаются всем деревом, не по имени.
        let acl = ("ndms/acl.rs".to_owned(), "rc tree");
        assert_eq!(found, vec![acl, peers, own("list literal"), own("system-name")]);
    }
    // --- P3, задача 5: тип записи, имя ядра из хука, барьер списков (FakeNdms).

    async fn on_fake(f: &crate::testutil::FakeNdms, sysfs: &Path) -> Ifaces {
        spawn(transport::spawn(RciConfig { addr: f.addr(), ..RciConfig::router() }), sysfs.to_owned())
    }

    /// POST резолвера имён для `id` (одиночный или в батче).
    fn resolver_asked(f: &crate::testutil::FakeNdms, id: &str) -> bool {
        let one = |c: &Value| c["show"]["interface"]["system-name"]["name"] == id;
        f.posts().iter().any(|p| match p {
            Value::Array(a) => a.iter().any(one),
            c => one(c),
        })
    }

    #[test]
    fn rci_b12_iface_kind_from_type() {
        let m = map_from_fixture(KN1810);
        assert_eq!(m["PPPoE0"].kind, "PPPoE");
        assert_eq!(m["OpkgTun10"].kind, "OpkgTun");
    }

    fn with_name(id: &str, system_name: &str) -> Hook {
        Hook { system_name: system_name.into(), ..created(id) }
    }

    // Мутация: имя из хука не запоминается → резолвер спрошен о Wireguard2, красный.
    #[tokio::test]
    async fn rci_b17_system_name_from_hook_skips_resolver() {
        let f = crate::testutil::FakeNdms::start(KN1810).await;
        let d = TmpDir::new("ifaces");
        std::fs::create_dir(d.join("nwg2")).unwrap();
        let ifs = on_fake(&f, &d).await;
        ifs.snapshot(Duration::MAX).await.unwrap();
        f.set_iface("Wireguard2", json!({}));
        ifs.apply(with_name("Wireguard2", "nwg2"));
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(f.gets("/rci/show/interface"), 2);
        assert!(!resolver_asked(&f, "Wireguard2"), "{:?}", f.posts());
        assert_eq!(ifs.kernel_name(&m["Wireguard2"]).as_deref(), Some("nwg2"));
        // Контроль фейка: id без имени из хука резолвер спрашивает.
        assert!(resolver_asked(&f, "OpkgTun10"));
    }

    #[tokio::test]
    async fn rci_b17_hook_echo_name_does_not_block_resolver() {
        let f = crate::testutil::FakeNdms::start(KN1810).await;
        let d = TmpDir::new("ifaces");
        let ifs = on_fake(&f, &d).await;
        ifs.snapshot(Duration::MAX).await.unwrap();
        f.set_iface("Wireguard2", json!({}));
        f.set_iface("Wireguard3", json!({}));
        ifs.apply(with_name("Wireguard2", "Wireguard2"));
        ifs.apply(with_name("Wireguard3", "Nwg3"));
        ifs.snapshot(Duration::MAX).await.unwrap();
        assert!(resolver_asked(&f, "Wireguard2"), "эхо id не запомнено");
        assert!(resolver_asked(&f, "Wireguard3"), "не тот набор символов не запомнен");
    }

    // Мутация: `start` без проверки удержаний → GET при живом ListHold, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b9_list_waits_for_device_swap() {
        use crate::testutil::Reply;
        let f = crate::testutil::FakeNdms::start(KN1810).await;
        let d = TmpDir::new("ifaces");
        let ifs = on_fake(&f, &d).await;
        ifs.snapshot(Duration::MAX).await.unwrap();
        let gets = || f.gets("/rci/show/interface");
        assert_eq!(gets(), 1);
        let hold = ifs.hold_lists().await;
        let nested = ifs.hold_lists().await;
        ifs.mark_dirty();
        let snap = tokio::spawn({
            let ifs = ifs.clone();
            async move { ifs.snapshot(Duration::MAX).await.map(|m| m.len()) }
        });
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(gets(), 1, "список при живом удержании");
        drop(nested);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(gets(), 1, "вложенное удержание отпустило барьер");
        drop(hold);
        let n = map_from_fixture(KN1810).len();
        assert_eq!(snap.await.unwrap().unwrap(), n);
        assert_eq!(gets(), 2);
        // Удержание во время списка: ждёт его конца (резолвер нового id отвечает через 10 с).
        f.set_iface("Wireguard2", json!({}));
        f.rule("Wireguard2", Reply::Delay(Duration::from_secs(10), Box::new(Reply::Ok)));
        ifs.mark_dirty();
        let t = tokio::time::Instant::now();
        let list = tokio::spawn({
            let ifs = ifs.clone();
            async move { ifs.snapshot(Duration::MAX).await.map(|m| m.len()) }
        });
        while gets() < 3 {
            tokio::task::yield_now().await;
        }
        let _h = tokio::time::timeout(Duration::from_secs(60), ifs.hold_lists()).await.expect("удержание не дождалось конца списка");
        assert!(t.elapsed() >= Duration::from_secs(10), "удержание до конца списка: {:?}", t.elapsed());
        assert_eq!(list.await.unwrap().unwrap(), n + 1, "список с Wireguard2");
    }
    // Имя из хука, пришедшего во время списка, переживает этот список (он снят до хука и
    // записи ещё не видит). Мутация: `retain` только по карте списка → резолвер спрошен, красный.
    #[tokio::test(start_paused = true)]
    async fn rci_b17_hook_name_during_flight_survives_list() {
        use crate::testutil::Reply;
        let f = crate::testutil::FakeNdms::start(KN1810).await;
        let d = TmpDir::new("ifaces");
        let ifs = on_fake(&f, &d).await;
        ifs.snapshot(Duration::MAX).await.unwrap();
        // Полёт держит резолвер нового Wireguard3.
        f.set_iface("Wireguard3", json!({}));
        f.rule("Wireguard3", Reply::Delay(Duration::from_secs(10), Box::new(Reply::Ok)));
        ifs.mark_dirty();
        let list = tokio::spawn({
            let ifs = ifs.clone();
            async move { ifs.snapshot(Duration::MAX).await.map(|m| m.contains_key("Wireguard2")) }
        });
        while f.gets("/rci/show/interface") < 2 {
            tokio::task::yield_now().await;
        }
        f.set_iface("Wireguard2", json!({}));
        ifs.apply(with_name("Wireguard2", "nwg2"));
        assert!(!list.await.unwrap().unwrap(), "список снят до записи");
        let m = ifs.snapshot(Duration::MAX).await.unwrap();
        assert_eq!(f.gets("/rci/show/interface"), 3);
        assert!(!resolver_asked(&f, "Wireguard2"), "{:?}", f.posts());
        std::fs::create_dir(d.join("nwg2")).unwrap();
        assert_eq!(ifs.kernel_name(&m["Wireguard2"]).as_deref(), Some("nwg2"));
    }
}
