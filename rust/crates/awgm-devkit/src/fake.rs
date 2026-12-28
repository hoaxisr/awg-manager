//! Фейк RCI: состояние роутера, правила ответов и ручки теста.

use super::*;

/// Что фейк отвечает на запись. Без правила — `Ok`.
#[derive(Debug, Clone)]
pub enum Reply {
    Ok,
    /// `status: error` с этим сообщением (форма `write::status_errors`).
    Status(&'static str),
    /// Фраза `"<id>" interface created` (rci B6); запись `id` появляется в списке.
    Created(&'static str),
    /// Ответ `interface.wireguard.import` (rci B7); запись `created` появляется в списке.
    Imported { created: &'static str, intersects: &'static str },
    /// Обрыв соединения без ответа; команда не применена.
    Transport,
    /// То же, но команда применена: ответ потерян.
    Lost,
    /// `ip http proxy`: запись заведена без `upstream`, отказ — у этого поля.
    Partial,
    /// Ответ внутреннего правила не раньше чем через срок.
    Delay(Duration, Box<Reply>),
    /// Каждый GET списка интерфейсов → 500; подстрока правила игнорируется; действует, пока
    /// правило не снято `clear_rules`.
    FailList,
    /// Тело ответа дословно; список не меняется.
    Raw(&'static str),
    /// HTTP-статус и заголовок `X-Detail` (код ошибки ndm), тело пустое. У батча — ответ на
    /// весь запрос.
    Http { status: u16, detail: &'static str },
    /// Тело 200 как есть, без разбора JSON (не-JSON, не массив на батч). У батча — ответ на
    /// весь запрос.
    Body(&'static str),
}

/// Запрос, принятый фейком. Путь — в нижнем регистре: так его отдаёт `read_req`.
#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    pub path: String,
    pub body: Value,
    pub at: Instant,
}

#[derive(Default)]
pub(super) struct FakeState {
    pub(super) reqs: Vec<Req>,
    /// Записи списка по ключу фикстуры (ключ ≠ `id`: у портов он «0», «1»).
    pub(super) list: serde_json::Map<String, Value>,
    pub(super) rules: Vec<(String, Reply)>,
    /// Ответы на GET по началу пути (`get_rule`), путь — в нижнем регистре.
    pub(super) get_rules: Vec<(String, Reply)>,
    /// Задержка ответа на GET списка интерфейсов.
    pub(super) list_delay: Duration,
    /// `on_created`: с ним голая форма создания создаёт запись.
    pub(super) on_created: Option<OnCreated>,
    /// Пиры, поставленные командами или `set_peer`.
    peers: Vec<FakePeer>,
    /// `peer_lag` для пиров, которым адрес поставят дальше.
    peer_lag: u32,
    /// Строки всех списков доступа по порядку (`FakeNdms::acl`).
    pub(super) acl: Vec<Value>,
    /// Привязки списков на вход: интерфейс, список.
    acl_in: Vec<(String, String)>,
    /// Остальное в `show/rc/ip/http` (`FakeNdms::ip_http`).
    pub(super) ip_http: serde_json::Map<String, Value>,
    /// Записи `ip http proxy` по имени — как в `show/rc/ip/http` (`FakeNdms::proxies`).
    pub(super) proxies: serde_json::Map<String, Value>,
    /// `booked` и `domain` из `show/ndns` (`FakeNdms::ndns`).
    pub(super) ndns: Option<(String, String)>,
}

struct FakePeer {
    iface: String,
    key: String,
    address: String,
    /// Сколько чтений ещё увидят `0.0.0.0`.
    lag: u32,
}

type OnCreated = Arc<dyn Fn(&str) + Send + Sync>;

/// Фейк RCI роутера (`127.0.0.1:0`). `conf` записи списка — `summary.layer.conf` фикстуры
/// (на живой 5.02.C.2 он есть у каждой записи: `running` у включённой, `disabled` у выключенной);
/// `up` в POST меняет его вместе с `state`.
/// Фейк пишет принятое, отвечает по правилам и ведёт список интерфейсов и их пиров (ключ и
/// адрес) ровно в объёме, описанном у `apply`, строки списков доступа (`acl_cmd`), записи
/// `ip http proxy` (`proxy_cmd`) и имя KeenDNS; остального NDMS не моделирует.
#[derive(Clone)]
pub struct FakeNdms {
    addr: SocketAddr,
    st: Arc<Mutex<FakeState>>,
    /// Будится каждым принятым запросом (`wait_reqs`).
    seen: Arc<Notify>,
}

/// Тип записи по началу id (`OpkgTun3` → `OpkgTun`), как в образцах фикстуры.
fn type_of(id: &str) -> &str {
    id.trim_end_matches(|c: char| c.is_ascii_digit())
}

fn merge(dst: &mut Value, patch: &Value) {
    match (dst, patch) {
        (Value::Object(d), Value::Object(p)) => {
            for (k, v) in p {
                merge(d.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (d, p) => *d = p.clone(),
    }
}

impl FakeState {
    fn key_of(&self, id: &str) -> Option<String> {
        self.list.iter().find(|(_, e)| e["id"] == id).map(|(k, _)| k.clone())
    }

    pub(super) fn set_iface(&mut self, id: &str, patch: &Value) {
        let key = self.key_of(id).unwrap_or_else(|| id.to_owned());
        let e = self.list.entry(key).or_insert_with(|| {
            json!({"id": id, "interface-name": id, "type": type_of(id), "state": "down",
                   "summary": {"layer": {"conf": "disabled"}}})
        });
        merge(e, patch);
    }

    /// `up`, `no`, `description` и пиры — всё, что фейк применяет к списку. Только для принятых команд;
    /// отвергнутая заводит лишь пира (`peer_cmd`). `Some` — ответ NDMS вместо обычного.
    pub(super) fn apply(&mut self, cmd: &Value, reply: &Reply) -> Option<Value> {
        let mut reply = reply;
        while let Reply::Delay(_, r) = reply {
            reply = r;
        }
        match reply {
            Reply::Created(id) => self.set_iface(id, &json!({})),
            Reply::Imported { created, .. } => self.set_iface(created, &json!({})),
            Reply::Ok | Reply::Lost => {}
            Reply::Status(_) => {
                self.peer_cmd(cmd, false);
                return None;
            }
            _ => return None,
        }
        self.proxy_cmd(cmd);
        for (id, v) in cmd.get("interface")?.as_object()? {
            if v["no"] == true {
                self.drop_iface(id);
                continue;
            }
            if let Some(up) = v["up"].as_bool() {
                let conf = if up { "running" } else { "disabled" };
                self.set_iface(id, &json!({"state": if up { "up" } else { "down" }, "summary": {"layer": {"conf": conf}}, "conf-layer": conf}));
            }
            if let Some(d) = v["description"].as_str() {
                self.set_iface(id, &json!({"description": d}));
            }
        }
        self.peer_cmd(cmd, true)
    }

    fn drop_iface(&mut self, id: &str) {
        if let Some(k) = self.key_of(id) {
            self.list.remove(&k);
        }
        self.peers.retain(|p| p.iface != id);
    }

    /// Пиры команды, как у роутера (стенд KN-1810, NDMS 5.2.2, 27.12): снятие отсутствующего — отказ; любое
    /// другое поле заводит пира с этим ключом, и отвергнутое (`ok: false`) тоже — но без адреса.
    fn peer_cmd(&mut self, cmd: &Value, ok: bool) -> Option<Value> {
        let mut said = None;
        for (id, v) in cmd.get("interface")?.as_object()? {
            for p in v["wireguard"]["peer"].as_array().into_iter().flatten() {
                let key = p["key"].as_str().unwrap_or_default();
                let at = self.peers.iter().position(|q| q.iface == *id && q.key == key);
                if p["no"] == true {
                    match at {
                        Some(n) if ok => drop(self.peers.remove(n)),
                        None if ok => {
                            let why = json!({"status": "error", "code": "7471107", "ident": "Command::Root", "message": "no input [http/rci 127.0.0.1]."});
                            said = Some(json!({"interface": {id.as_str(): {"wireguard": {"peer": {"status": [why]}}}}}));
                        }
                        _ => {}
                    }
                    continue;
                }
                let n = at.unwrap_or(self.peers.len());
                if at.is_none() {
                    self.peers.push(FakePeer { iface: id.clone(), key: key.into(), address: "0.0.0.0".into(), lag: 0 });
                }
                let address = p["endpoint"]["address"].as_str().and_then(|a| a.rsplit_once(':'));
                if let Some((ip, _)) = address.filter(|_| ok) {
                    (self.peers[n].address, self.peers[n].lag) = (ip.into(), self.peer_lag);
                }
            }
        }
        said
    }

    /// Команда `ip http proxy`; `None` — команда не о них. Как у роутера (стенд KN-1810, 22.12 и 26.12): поля
    /// вливаются в запись, не названные остаются; новой без `ssl` прошивка ставит `ssl.redirect: true`;
    /// `auth: {no: true}` убирает ключ `auth`; снятие отсутствующей — отказ.
    pub(super) fn proxy_cmd(&mut self, cmd: &Value) -> Option<Value> {
        let names = cmd.pointer("/ip/http/proxy")?.as_object()?;
        let mut said = serde_json::Map::new();
        for (name, v) in names {
            if v["no"] == true {
                if self.proxies.remove(name).is_none() {
                    let why = json!({"status": "error", "code": "18483202", "ident": "Http::Manager", "message": format!("no such proxy: \"{name}\".")});
                    said.insert(name.clone(), json!({"status": [why]}));
                }
                continue;
            }
            let rec = self.proxies.entry(name.clone()).or_insert_with(|| json!({"ssl": {"redirect": true}}));
            merge(rec, v);
            if v["auth"]["no"] == true
                && let Some(o) = rec.as_object_mut()
            {
                o.remove("auth");
            }
        }
        Some(if said.is_empty() { json!({}) } else { json!({"ip": {"http": {"proxy": said}}}) })
    }

    /// `Reply::Partial`: форма ответа и записи — с роутера (26.12).
    pub(super) fn proxy_partial(&mut self, cmd: &Value) -> Option<Value> {
        let mut cmd = cmd.clone();
        let (name, v) = cmd.pointer_mut("/ip/http/proxy")?.as_object_mut()?.iter_mut().next()?;
        let (name, up) = (name.clone(), v.as_object_mut()?.remove("upstream")?);
        self.proxy_cmd(&cmd);
        let said = |status: &str, code: &str, ident: &str, message: String| json!({"status": [{"status": status, "code": code, "ident": ident, "message": message}]});
        let mut of = said("message", "18483152", "Http::Manager", format!("created proxy \"{name}\"."));
        of["upstream"] = said("error", "18546804", "Http::Proxy", format!("\"{name}\": invalid upstream port: {}.", up["port"]));
        of["domain"] = json!({"ndns": said("message", "18547321", "Http::Proxy", format!("\"{name}\": enabled NDNS domain."))});
        Some(json!({"ip": {"http": {"proxy": {name: of}}}}))
    }

    /// Ответ на `show/interface/<id>/wireguard/peer` (путь — в нижнем регистре); `None` — путь не тот.
    pub(super) fn peers_at(&mut self, path: &str) -> Option<Value> {
        let id = path.strip_prefix("/rci/show/interface/")?.strip_suffix("/wireguard/peer")?;
        let mut out = Vec::new();
        for p in self.peers.iter_mut().filter(|p| p.iface.to_lowercase() == id) {
            let address = if p.lag > 0 { "0.0.0.0" } else { &p.address };
            out.push(json!({"public-key": p.key, "remote-endpoint-address": address}));
            p.lag = p.lag.saturating_sub(1);
        }
        Some(Value::Array(out))
    }

    /// `show/rc/interface/`: интерфейсы списка, привязки к ним и ключи пиров.
    pub(super) fn rc_ifaces(&self) -> Value {
        let mut out = serde_json::Map::new();
        for id in self.list.values().filter_map(|e| e["id"].as_str()) {
            let groups: Vec<Value> = self.acl_in.iter().filter(|(i, _)| i == id).map(|(_, a)| json!({"acl": a, "direction": "in"})).collect();
            let peers: Vec<Value> = self.peers.iter().filter(|p| p.iface == id).map(|p| json!({"key": p.key})).collect();
            let mut rc = if groups.is_empty() { json!({}) } else { json!({"ip": {"access-group": groups}}) };
            if !peers.is_empty() {
                rc["wireguard"] = json!({"peer": peers});
            }
            out.insert(id.to_owned(), rc);
        }
        Value::Object(out)
    }

    /// Строка списка доступа или привязка списка на вход; `None` — команда не о них. Формы ответов —
    /// стенд KN-1810, 5.02.C.2; снятие с `index` сносит весь список, как у роутера.
    pub(super) fn acl_cmd(&mut self, cmd: &Value) -> Option<Value> {
        if let Some(p) = cmd["parse"].as_str() {
            let ["interface", id, "ip", "access-group", acl, "in"] = p.split(' ').collect::<Vec<_>>()[..] else { return None };
            let b = (id.to_owned(), acl.to_owned());
            if !self.acl_in.contains(&b) {
                self.acl_in.push(b);
            }
            return Some(json!({}));
        }
        let rule = |v: &Value| {
            let mut o = v.as_object().cloned().unwrap_or_default();
            o.retain(|k, _| !["no", "index", "description"].contains(&k.as_str()));
            o
        };
        let mut said = Vec::new();
        for l in cmd["access-list"].as_array()? {
            let at = self.acl.iter().position(|x| rule(x) == rule(l));
            let (status, message) = match at {
                _ if l["no"] == true && l.get("index").is_some() => {
                    self.acl.retain(|x| x["acl"] != l["acl"]);
                    ("message", "rule deleted.")
                }
                Some(i) if l["no"] == true => {
                    self.acl.remove(i);
                    ("message", "rule deleted.")
                }
                None if l["no"] == true => ("error", "no rule found to delete."),
                Some(_) => ("error", "a duplicate was found for the rule being set."),
                None => {
                    self.acl.push(l.clone());
                    ("message", "rule accepted.")
                }
            };
            said.push(json!({"status": status, "message": message}));
        }
        Some(json!({"access-list": {"status": said}}))
    }

    /// Id голой формы создания (`{"interface":{"<id>":{}}}`, `forms::create` ядра), которого
    /// нет в списке.
    pub(super) fn bare_create(&self, cmd: &Value) -> Option<String> {
        let ifs = cmd.as_object().filter(|o| o.len() == 1)?.get("interface")?.as_object().filter(|o| o.len() == 1)?;
        let (id, v) = ifs.iter().next()?;
        (v.as_object().is_some_and(|o| o.is_empty()) && self.key_of(id).is_none()).then(|| id.clone())
    }

    pub(super) fn posts(&self) -> Vec<Value> {
        self.reqs.iter().filter(|r| r.method == "POST").map(|r| r.body.clone()).collect()
    }

    pub(super) fn rule_for(&self, cmd: &Value) -> Reply {
        let text = cmd.to_string();
        self.rules.iter().find(|(s, r)| !matches!(r, Reply::FailList) && text.contains(s.as_str())).map_or(Reply::Ok, |(_, r)| r.clone())
    }
}

pub(super) fn reply_json(r: &Reply) -> Option<Value> {
    Some(match r {
        Reply::Ok | Reply::Partial | Reply::FailList => json!({}),
        Reply::Status(m) => json!({"interface": {"status": [{"status": "error", "message": m}]}}),
        Reply::Created(id) => {
            json!({"interface": {"status": [{"status": "message", "message": format!("\"{id}\" interface created.")}]}})
        }
        Reply::Imported { created, intersects } => {
            json!({"interface": {"wireguard": {"import": {"created": created, "intersects": intersects}}}})
        }
        Reply::Raw(t) => serde_json::from_str(t).unwrap(),
        Reply::Transport | Reply::Lost | Reply::Http { .. } | Reply::Body(_) => return None,
        Reply::Delay(_, r) => return reply_json(r),
    })
}

pub(super) fn delay_of(r: &Reply) -> Duration {
    match r {
        Reply::Delay(d, r) => *d + delay_of(r),
        _ => Duration::ZERO,
    }
}

impl FakeNdms {
    /// `list_fixture` — JSON `show/interface/` (`ndms/testdata/show_interface_kn1810.json`).
    pub async fn start(list_fixture: &str) -> FakeNdms {
        let Value::Object(list) = serde_json::from_str(list_fixture).unwrap() else { panic!("список — не объект") };
        let st = Arc::new(Mutex::new(FakeState { list, ..FakeState::default() }));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (shared, seen) = (st.clone(), Arc::new(Notify::new()));
        let notify = seen.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                tokio::spawn(serve_conn(s, shared.clone(), notify.clone()));
            }
        });
        FakeNdms { addr, st, seen }
    }

    /// Ждать, пока принятые запросы удовлетворят `cond`: проверка — на каждом новом запросе,
    /// без опроса. Срок — у вызывающего.
    pub async fn wait_reqs(&self, cond: impl Fn(&[Req]) -> bool) {
        loop {
            let mut n = std::pin::pin!(self.seen.notified());
            // До проверки: запрос между проверкой и ожиданием не потеряется.
            n.as_mut().enable();
            if cond(&self.st.lock().unwrap().reqs) {
                return;
            }
            n.await;
        }
    }

    /// Ждать POST с этим телом.
    pub async fn wait_post(&self, body: &Value) {
        self.wait_reqs(|r| r.iter().any(|q| q.method == "POST" && q.body == *body)).await;
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn requests(&self) -> Vec<Req> {
        self.st.lock().unwrap().reqs.clone()
    }

    /// Тела POST по порядку; батч — одним элементом-массивом, как пришёл.
    pub fn posts(&self) -> Vec<Value> {
        self.st.lock().unwrap().posts()
    }

    pub fn gets(&self, path_prefix: &str) -> usize {
        self.st.lock().unwrap().reqs.iter().filter(|r| r.method == "GET" && r.path.starts_with(path_prefix)).count()
    }

    /// Забыть принятые запросы; список и правила остаются.
    pub fn clear(&self) {
        self.st.lock().unwrap().reqs.clear();
    }

    /// Первое совпавшее правило — по подстроке сериализованной команды (у батча — каждого
    /// элемента отдельно). `FailList` подстроку не смотрит.
    pub fn rule(&self, body_contains: &str, reply: Reply) {
        self.st.lock().unwrap().rules.push((body_contains.to_owned(), reply));
    }

    /// Ответ на каждый GET списка — не раньше чем через `d`.
    pub fn list_delay(&self, d: Duration) {
        self.st.lock().unwrap().list_delay = d;
    }

    /// Ответ на GET, чей путь начинается с `path_prefix` (без учёта регистра: фейк пишет
    /// путь в нижнем регистре); первое совпавшее правило. Без правила GET отдаёт список
    /// интерфейсов. `Raw` и `Body` — тело дословно.
    pub fn get_rule(&self, path_prefix: &str, reply: Reply) {
        self.st.lock().unwrap().get_rules.push((path_prefix.to_lowercase(), reply));
    }

    /// Списки доступа: строки в форме `show/rc/access-list` и привязки на вход (интерфейс, список) —
    /// посмотреть или поправить, как человек в веб-интерфейсе.
    pub fn acl<T>(&self, f: impl FnOnce(&mut Vec<Value>, &mut Vec<(String, String)>) -> T) -> T {
        let mut st = self.st.lock().unwrap();
        let st = &mut *st;
        f(&mut st.acl, &mut st.acl_in)
    }

    /// Записи `ip http proxy` — посмотреть или поправить, как человек в веб-интерфейсе.
    pub fn proxies<T>(&self, f: impl FnOnce(&mut serde_json::Map<String, Value>) -> T) -> T {
        f(&mut self.st.lock().unwrap().proxies)
    }

    /// Поля `show/rc/ip/http`, кроме `proxy`: порт веб-интерфейса, доступ, блокировка.
    pub fn ip_http(&self, fields: serde_json::Map<String, Value>) {
        self.st.lock().unwrap().ip_http = fields;
    }

    /// Имя KeenDNS: `booked` и `domain`; `None` (так с начала) — не настроен.
    pub fn ndns(&self, name: Option<(&str, &str)>) {
        self.st.lock().unwrap().ndns = name.map(|(b, d)| (b.to_owned(), d.to_owned()));
    }

    pub fn clear_rules(&self) {
        let mut st = self.st.lock().unwrap();
        st.rules.clear();
        st.get_rules.clear();
    }

    /// Правка записи списка (создаёт, если id нет): `patch` вливается в JSON записи.
    pub fn set_iface(&self, id: &str, patch: Value) {
        self.st.lock().unwrap().set_iface(id, &patch);
    }

    /// Голая форма создания записи, которой нет в списке, без совпавшего правила — как у NDMS:
    /// фраза `"<id>" interface created`, запись в списке, затем `f(id)` — до ответа, так что
    /// ответ клиент получает уже после действий `f`. Без `on_created` такая форма — `Ok`.
    pub fn on_created(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        self.st.lock().unwrap().on_created = Some(Arc::new(f));
    }

    /// Пиры записи по порядку: ключ и адрес сервера.
    pub fn peers(&self, iface: &str) -> Vec<(String, String)> {
        self.st.lock().unwrap().peers.iter().filter(|p| p.iface == iface).map(|p| (p.key.clone(), p.address.clone())).collect()
    }

    /// Пиров записи сняли в веб-морде.
    pub fn drop_peers(&self, iface: &str) {
        self.st.lock().unwrap().peers.retain(|p| p.iface != iface);
    }

    /// Пир записи, уже с адресом в ядре.
    pub fn set_peer(&self, iface: &str, key: &str, address: &str) {
        self.st.lock().unwrap().peers.push(FakePeer { iface: iface.into(), key: key.into(), address: address.into(), lag: 0 });
    }

    /// Адрес, поставленный командой дальше, первые `n` чтений ещё `0.0.0.0`: NDMS отвечает на
    /// команду раньше, чем отдаёт адрес ядру.
    pub fn peer_lag(&self, n: u32) {
        self.st.lock().unwrap().peer_lag = n;
    }

    pub fn drop_iface(&self, id: &str) {
        self.st.lock().unwrap().drop_iface(id);
    }
}
