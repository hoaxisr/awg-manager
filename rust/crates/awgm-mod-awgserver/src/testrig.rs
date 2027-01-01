//! Модуль под фейком роутера: интерфейсы заводятся, включаются и снимаются, маскировка читается такой, какой
//! записана.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use awgm_devkit::rig::{Rig, Running, Stop, Vars};
use awgm_devkit::within;
use awgm_net::wgnl::FakeWg;
use awgm_proto::ndms::{IfaceOut, WireguardOut};
use awgm_proto::testkit::Recorded;
use serde_json::{Value, json};

use crate::fixtures::{iface, ours, owned, second, server};
use crate::module::{NAME, run};
use crate::owned::server_of;

/// Первый сервер.
pub const SERVER: &str = "/api/m/awgserver/servers/s-0a1b2c3d";
/// Клиенты первого сервера и клиент, который есть в его записи.
pub const PEERS: &str = "/api/m/awgserver/servers/s-0a1b2c3d/peers";
pub const ONE: &str = "/api/m/awgserver/servers/s-0a1b2c3d/peers/p-1";

/// Интерфейс, на котором стоит `ip global`.
pub fn exit_iface(id: &str) -> IfaceOut {
    IfaceOut { global: true, ..iface(id, "PPPoE", "", "", "") }
}

/// Тело правки, совпадающей с записью сервера.
pub fn settings(record: &Value) -> Value {
    let fields = ["name", "address", "prefix", "port", "mtu", "asc", "dns", "nat", "lanSegments", "clientsAccess"];
    let present = fields.iter().filter(|f| !record[**f].is_null());
    present.map(|f| ((*f).to_owned(), record[f].clone())).collect::<serde_json::Map<_, _>>().into()
}

/// [`run`] для проверок каркаса: клиентов читать неоткуда.
pub async fn bare(get: Vars, stop: Stop) -> u8 {
    run(get, stop, Arc::new(FakeWg::default())).await
}

/// Клиент «Ноутбук» в ответе роутера.
pub fn laptop(key: &str, address: &str) -> Value {
    json!({"key": key, "allow-ips": [{"address": address, "mask": "255.255.255.255"}], "comment": "Ноутбук"})
}

pub struct Keenetic {
    pub rig: Rig,
    /// Чтения netlink.
    pub wg: Arc<FakeWg>,
    stand: Arc<Mutex<Stand>>,
}

pub struct Stand {
    pub ifaces: Vec<IfaceOut>,
    /// Ответ `GET /ndms/wireguard`.
    pub wireguard: Vec<WireguardOut>,
    /// Маскировка по интерфейсу.
    pub asc: BTreeMap<String, Value>,
    /// Пиры интерфейсов: ключ, `allow-ips`, имя, PSK; его настройки не отдают.
    pub peers: BTreeMap<String, Vec<Value>>,
    /// Прошивка маскировку молча не взяла.
    pub deaf_to_asc: bool,
    /// Ответы на чтения `/ndms/rci/…`.
    pub rci: BTreeMap<&'static str, Value>,
    /// Привязки нашего интерфейса, о которых команд ещё не было.
    pub egress: Value,
    /// Привязки после команд, по интерфейсу.
    pub bound: BTreeMap<String, Value>,
    /// Прочие настройки по интерфейсу: ветви `show/rc`, как их прислали.
    pub conf: BTreeMap<String, Value>,
    /// Набор доступа, который держит ядро, по интерфейсу.
    pub acl: BTreeMap<String, Value>,
    /// Выход из `ip static`, который исчез, пока о нём шла команда: снятие роутер отвергает.
    pub gone: Option<&'static str>,
    /// Список, известный ядру: роутер молчит и свежего не отдаёт.
    pub stale: Option<Vec<IfaceOut>>,
    /// Запрос со строкой `.0` (метод, путь и тело) получает отказ `.1`, который цитирует тело, как NDMS. Команды
    /// NDMS исполняет по одной: при 502 не применяется только названная, при 504 применились все, а ответа нет.
    pub refuse: Vec<(&'static str, u16)>,
}

impl Keenetic {
    pub async fn new(name: &str, ifaces: Vec<IfaceOut>) -> Keenetic {
        let rig = Rig::new(name, NAME).await;
        let rci = BTreeMap::from([("show/ip/route", json!([])), ("ip/route", json!([])), ("show/ip/policy", json!({}))]);
        let stand = Arc::new(Mutex::new(Stand {
            ifaces,
            wireguard: Vec::new(),
            asc: BTreeMap::new(),
            peers: BTreeMap::new(),
            deaf_to_asc: false,
            rci,
            egress: json!({"nat": true, "static": []}),
            bound: BTreeMap::new(),
            conf: BTreeMap::new(),
            acl: BTreeMap::new(),
            gone: None,
            stale: None,
            refuse: Vec::new(),
        }));
        let h = Keenetic { rig, wg: Arc::default(), stand };
        h.answers();
        h
    }

    /// Два сервера: `Wireguard2` и `Wireguard3`.
    pub async fn two(name: &str) -> Keenetic {
        let ifaces = vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), ours("Wireguard3", "Офис", "s-00000002", "10.9.0.1")];
        let links = json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3"), "s-00000002": owned("Wireguard3", "nwg4")});
        Keenetic::new(name, ifaces).await.with(json!([server(), second()]), links)
    }

    /// [`Keenetic::two`]: на обоих стоит пир из записи.
    pub async fn with_peers(name: &str) -> Keenetic {
        let h = Keenetic::two(name).await;
        for (id, address) in [("Wireguard2", "10.8.0.2"), ("Wireguard3", "10.9.0.2")] {
            h.stand().peers.insert(id.into(), vec![laptop("PEER-PUBLIC", address)]);
        }
        h
    }

    /// Ответы стенда. Хуки идут по очереди: хук теста, который меняет стенд, ставится раньше — потом ответы
    /// подключаются ещё раз.
    fn answers(&self) {
        for method in ["GET", "POST", "PUT", "DELETE"] {
            let (stand, fake) = (self.stand.clone(), self.rig.fake.clone());
            self.rig.fake.on(method, "/ndms/", move |r| {
                let (status, body) = stand.lock().unwrap().answer(r);
                fake.rule(&r.method, &r.path, status, body);
            });
        }
    }

    /// Модуль после `ready` и первой уборки сирот: её запросы не перемешаны с запросами теста.
    pub async fn started(&self) -> Running {
        let mut sweep = self.rig.hits("GET", "/ndms/interfaces");
        let wg = self.wg.clone();
        let m = self.rig.started(|get, stop| run(get, stop, wg)).await;
        within("уборка сирот", sweep.recv()).await.unwrap();
        self.idle().await;
        m
    }

    /// Роутер оживает сразу после устаревшего списка: привязки ядро отдаёт уже по свежему.
    pub fn wakes_after_the_list(&self) {
        let stand = self.stand.clone();
        self.rig.fake.on("GET", "/ndms/interfaces/", move |_| stand.lock().unwrap().stale = None);
        self.answers();
    }

    /// Начатые операции кончились: удаление несуществующего сервера ждёт ту же очередь.
    pub async fn idle(&self) {
        assert_eq!(self.rig.call("DELETE", "/api/m/awgserver/servers/s-ffffffff", "").await.0, 404);
    }

    pub fn stand(&self) -> MutexGuard<'_, Stand> {
        self.stand.lock().unwrap()
    }

    /// Ответ на запрос — этот отказ, что бы стенд ни ответил.
    pub fn answer_instead(&self, method: &'static str, path: &'static str, status: u16, body: Value) {
        let fake = self.rig.fake.clone();
        self.rig.fake.on(method, path, move |r| fake.rule(&r.method, &r.path, status, body.clone()));
    }

    /// Тот же стенд для хука теста.
    pub fn shared(&self) -> Arc<Mutex<Stand>> {
        self.stand.clone()
    }

    /// Файл данных до старта модуля.
    pub fn with(self, servers: Value, owned: Value) -> Keenetic {
        std::fs::write(self.rig.data(), json!({"schema": 1, "servers": servers, "owned": owned}).to_string()).unwrap();
        self
    }

    /// Файл данных без отметок ([`Keenetic::mark`]); `Null` — файла нет.
    pub fn file(&self) -> Value {
        let mut all = self.whole_file();
        all.as_object_mut().map(|all| all.remove("mismatched"));
        all
    }

    /// Отметка первого сервера в файле; `Null` — её нет.
    pub fn mark(&self) -> Value {
        self.whole_file()["mismatched"]["s-0a1b2c3d"].clone()
    }

    fn whole_file(&self) -> Value {
        std::fs::read(self.rig.data()).map_or(Value::Null, |b| serde_json::from_slice(&b).unwrap())
    }

    /// Список интерфейсов каждый раз читался заново: доказательство своего — только по свежему (B2).
    pub fn lists_are_fresh(&self) -> bool {
        self.rig.fake.requests().iter().filter(|r| r.path == "/ndms/interfaces" && r.method == "GET").all(|r| r.query == "fresh=true")
    }

    /// Команды роутеру: метод, путь и тело.
    pub fn writes(&self) -> Vec<String> {
        let all = self.rig.fake.requests().into_iter();
        all.filter(|r| r.method != "GET" && r.path.starts_with("/ndms/")).map(|r| line(&r)).collect()
    }
}

fn line(r: &Recorded) -> String {
    match &r.body {
        Value::Null => format!("{} {}", r.method, r.path),
        body => format!("{} {} {}", r.method, r.path, body.get("cmds").unwrap_or(body)),
    }
}

/// Интерфейс, чей набор доступа меняет запрос.
fn acl_of(path: &str) -> Option<&str> {
    path.strip_prefix("/ndms/interfaces/")?.strip_suffix("/acl")
}

impl Stand {
    fn answer(&mut self, r: &Recorded) -> (u16, Value) {
        let line = line(r);
        if let Some((part, status)) = self.refuse.iter().find(|(part, _)| line.contains(part)).copied() {
            for cmd in r.body["cmds"].as_array().into_iter().flatten() {
                if status == 504 || status == 502 && !cmd.to_string().contains(part) {
                    self.apply(cmd);
                }
            }
            if let ("PUT", 504, Some(id)) = (r.method.as_str(), status, acl_of(&r.path)) {
                self.acl.insert(id.to_owned(), r.body.clone());
            }
            let text = format!("отказ: {line}");
            return (status, json!({"code": "ndms_rejected", "message": text, "details": {"cmds": text}}));
        }
        let path = r.path.strip_prefix("/ndms/").unwrap();
        match r.method.as_str() {
            "GET" if path == "interfaces" => (200, json!(self.stale.as_ref().unwrap_or(&self.ifaces))),
            "GET" if path == "wireguard" => {
                let ours = |id: &str| self.ifaces.iter().any(|i| i.id == id && server_of(i).is_some());
                let all = self.wireguard.iter().map(|w| WireguardOut { own: w.own || ours(&w.id), ..w.clone() });
                (200, json!(all.collect::<Vec<_>>()))
            }
            "GET" if path.ends_with("/egress") => self.bound(path.trim_start_matches("interfaces/").trim_end_matches("/egress")),
            _ if path.ends_with("/adopt") => self.adopt(r, path.trim_start_matches("interfaces/").trim_end_matches("/adopt")),
            "GET" => match path.strip_prefix("rci/show/rc/interface/") {
                Some(id) if self.ifaces.iter().any(|i| i.id == id && server_of(i).is_none()) => (403, json!({"code": "not_owned", "message": id})),
                Some(id) => (200, self.settings(id)),
                None => self.rci.get(path.strip_prefix("rci/").unwrap()).map_or((404, json!({"code": "not_found", "message": "нет"})), |v| (200, v.clone())),
            },
            "DELETE" => {
                let id = path.strip_prefix("interfaces/").unwrap();
                self.ifaces.retain(|i| i.id != id);
                self.routes().retain(|r| r["interface"] != id);
                for all in [&mut self.conf, &mut self.acl, &mut self.asc] {
                    all.remove(id);
                }
                self.peers.remove(id);
                (204, Value::Null)
            }
            "PUT" => {
                if let Some(id) = acl_of(&r.path) {
                    self.acl.insert(id.to_owned(), r.body.clone());
                    return (200, r.body.clone());
                }
                let id = path.strip_prefix("interfaces/").unwrap().strip_suffix("/description").unwrap();
                let iface = self.ifaces.iter_mut().find(|i| i.id == id).unwrap();
                let label = iface.description.split_once(" [").map(|(_, label)| format!(" [{label}")).unwrap_or_default();
                iface.description = format!("{}{label}", r.body["description"].as_str().unwrap());
                (204, Value::Null)
            }
            _ if path == "interfaces" => self.create(&r.body),
            _ => {
                if let Some(refusal) = self.unwritable(&r.body) {
                    return refusal;
                }
                let replies: Vec<_> = r.body["cmds"].as_array().unwrap().iter().map(|cmd| self.reply(cmd)).collect();
                (200, json!({"replies": replies}))
            }
        }
    }

    /// Ядро помнит принятое само: на роутере ничего не меняется.
    fn adopt(&mut self, r: &Recorded, id: &str) -> (u16, Value) {
        let Some(iface) = self.ifaces.iter_mut().find(|i| i.id == id) else {
            return if r.method == "DELETE" { (204, Value::Null) } else { (404, json!({"code": "not_found", "message": id})) };
        };
        if r.method == "DELETE" {
            iface.owner = iface.owner.take().filter(|_| iface.description.contains(" [awgm:"));
            return (204, Value::Null);
        }
        if iface.owner.is_some() {
            return (409, json!({"code": "conflict", "message": id}));
        }
        iface.owner = Some(r.body["ownId"].as_str().unwrap().parse().unwrap());
        (200, json!({"id": id, "kernel": "nwg9"}))
    }

    /// Терпимый отказ приходит ответом на свою команду.
    fn reply(&mut self, cmd: &Value) -> Value {
        match self.refusal(cmd) {
            Some(text) => json!({"status": [{"status": "error", "message": text}]}),
            None => {
                self.apply(cmd);
                json!({})
            }
        }
    }

    /// Снятие того, чего нет: выход исчез, маршрута нет.
    fn refusal(&self, cmd: &Value) -> Option<String> {
        if let Some(gone) = self.gone.filter(|gone| cmd.pointer("/ip/static/0/to-interface").is_some_and(|to| to == gone)) {
            return Some(format!("Unknown interface \"{gone}\""));
        }
        let route = cmd.pointer("/ip/route").filter(|r| r["no"] == true)?;
        let same = |r: &Value| ["network", "mask", "interface"].iter().all(|f| r[f] == route[f]);
        let absent = !self.rci["ip/route"].as_array()?.iter().any(same);
        absent.then(|| "No such route".to_owned())
    }

    fn apply(&mut self, cmd: &Value) {
        for (id, settings) in cmd["interface"].as_object().into_iter().flatten() {
            if let Some(asc) = settings.pointer("/wireguard/asc").filter(|_| !self.deaf_to_asc) {
                self.asc.insert(id.clone(), asc.clone());
            }
            if let Some(peer) = settings.pointer("/wireguard/peer/0") {
                tell_peer(self.peers.entry(id.clone()).or_default(), peer);
            }
            let stands = self.conf.entry(id.clone()).or_insert_with(|| json!({"ip": {}, "wireguard": {}}));
            for (branch, field) in [("wireguard", "listen-port"), ("ip", "mtu"), ("ip", "address")] {
                if let Some(told) = settings[branch].get(field) {
                    // MTU настройки отдают строкой.
                    stands[branch][field] = told.as_u64().map_or(told.clone(), |n| json!(n.to_string()));
                }
            }
            if let Some(level) = settings.get("security-level") {
                stands["security-level"] = level.clone();
            }
            let iface = self.ifaces.iter_mut().find(|i| i.id == *id).unwrap();
            if let Some(address) = settings.pointer("/ip/address") {
                (iface.address, iface.mask) = (address["address"].as_str().unwrap().into(), address["mask"].as_str().unwrap().into());
            }
            if let Some(on) = settings["up"].as_bool() {
                iface.conf = if on { "running" } else { "disabled" }.into();
            }
        }
        for what in ["nat", "static"] {
            let told = &cmd["ip"][what];
            if let Some(told) = told.get(0).or(told.is_object().then_some(told)) {
                self.bind(told["interface"].as_str().unwrap(), what, told);
            }
        }
        if let Some(told) = cmd.pointer("/ip/hotspot/policy") {
            self.bind(told["interface"].as_str().unwrap(), "policy", told);
        }
        // Запись ключуется сетью и интерфейсом: повтор заменяет комментарий.
        if let Some(route) = cmd.pointer("/ip/route") {
            self.routes().retain(|r| ["network", "mask", "interface"].iter().any(|f| r[f] != route[f]));
            if route["no"] != true {
                self.routes().push(route.clone());
            }
        }
    }

    fn bind(&mut self, id: &str, what: &str, told: &Value) {
        let bound = self.bound.entry(id.to_owned()).or_insert_with(|| self.egress.clone());
        let on = told["no"] != true;
        match what {
            "nat" => bound["nat"] = json!(on),
            "policy" if on => bound["policy"] = told["policy"].clone(),
            "policy" => drop(bound.as_object_mut().unwrap().remove("policy")),
            _ => {
                let exits = bound["static"].as_array_mut().unwrap();
                exits.retain(|to| *to != told["to-interface"]);
                if on {
                    exits.push(told["to-interface"].clone());
                }
            }
        }
    }

    /// Статические маршруты настроек.
    pub fn routes(&mut self) -> &mut Vec<Value> {
        self.rci.get_mut("ip/route").unwrap().as_array_mut().unwrap()
    }

    fn settings(&self, id: &str) -> Value {
        let mut all = self.conf.get(id).cloned().unwrap_or_else(|| json!({"wireguard": {}}));
        let wireguard = &mut all["wireguard"];
        if let Some(asc) = self.asc.get(id) {
            wireguard["asc"] = asc.clone();
        }
        if let Some(peers) = self.peers.get(id) {
            wireguard["peer"] = json!(peers);
            for peer in wireguard["peer"].as_array_mut().unwrap() {
                peer.as_object_mut().unwrap().remove("preshared-key");
            }
        }
        all
    }

    /// Привязки ядро отдаёт по настоящему свежему списку и только владельцу.
    fn bound(&self, id: &str) -> (u16, Value) {
        let refusal = |status, code| (status, json!({"code": code, "message": id}));
        match self.ifaces.iter().find(|i| i.id == id) {
            _ if self.stale.is_some() => refusal(503, "unavailable"),
            None => refusal(404, "not_found"),
            Some(i) if server_of(i).is_none() => refusal(403, "not_owned"),
            Some(_) => (200, self.bound.get(id).unwrap_or(&self.egress).clone()),
        }
    }

    /// Отказы ядра и прошивки на саму запись: пустой набор, нетерпимое снятие отсутствующего.
    fn unwritable(&self, body: &Value) -> Option<(u16, Value)> {
        let cmds = body["cmds"].as_array().unwrap();
        if cmds.is_empty() {
            return Some((400, json!({"code": "invalid_body", "message": "cmds: пусто"})));
        }
        let text = cmds.iter().filter_map(|cmd| self.refusal(cmd)).next()?;
        let tolerated = body["tolerate"].as_array().into_iter().flatten().any(|t| text.to_lowercase().contains(&t.as_str().unwrap().to_lowercase()));
        (!tolerated).then(|| (502, json!({"code": "ndms_rejected", "message": text})))
    }

    /// Номер у NDMS и у Linux разный: одно из другого не вычислить.
    fn create(&mut self, body: &Value) -> (u16, Value) {
        let n = (0..).find(|n| self.ifaces.iter().all(|i| i.id != format!("Wireguard{n}"))).unwrap();
        let id = format!("Wireguard{n}");
        let description = format!("{} [awgm:{NAME}/{}]", body["description"].as_str().unwrap(), body["ownId"].as_str().unwrap());
        let mut made = iface(&id, "Wireguard", &description, "", "");
        made.conf = "disabled".into();
        self.ifaces.push(made);
        (201, json!({"id": id, "kernel": format!("nwg{}", n + 1)}))
    }
}

/// Как NDMS: команда о незнакомом ключе создаёт пира, `allow-ips` добавляются к стоящим, имя без `comment`
/// стирается.
fn tell_peer(peers: &mut Vec<Value>, told: &Value) {
    let mut peer = match peers.iter().position(|p| p["key"] == told["key"]) {
        Some(at) => peers.remove(at),
        None => json!({"key": told["key"], "allow-ips": []}),
    };
    if told["no"] == true {
        return;
    }
    let nets = peer["allow-ips"].as_array_mut().unwrap();
    for net in told["allow-ips"].as_array().into_iter().flatten() {
        nets.retain(|n| n["address"] != net["address"] || n["mask"] != net["mask"]);
        if net["no"] != true {
            nets.push(net.clone());
        }
    }
    peer["comment"] = told["comment"].clone();
    if let Some(connect) = told.get("connect") {
        peer["connect"] = if *connect == false { json!({"no": true}) } else { connect.clone() };
    }
    if let Some(psk) = told.get("preshared-key") {
        peer["preshared-key"] = psk.clone();
    }
    peers.push(peer);
}
