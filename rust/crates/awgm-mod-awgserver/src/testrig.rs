//! Модуль под фейком роутера: интерфейсы заводятся, включаются и снимаются, маскировка читается такой, какой
//! записана.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use awgm_devkit::rig::Rig;
use awgm_proto::ndms::IfaceOut;
use awgm_proto::testkit::Recorded;
use serde_json::{Value, json};

use crate::fixtures::iface;
use crate::module::NAME;

pub struct Keenetic {
    pub rig: Rig,
    stand: Arc<Mutex<Stand>>,
}

pub struct Stand {
    pub ifaces: Vec<IfaceOut>,
    /// Маскировка по интерфейсу.
    pub asc: BTreeMap<String, Value>,
    /// Прошивка маскировку молча не взяла.
    pub deaf_to_asc: bool,
    /// Ответы на чтения `/ndms/rci/…`.
    pub rci: BTreeMap<&'static str, Value>,
    /// Запрос со строкой `.0` (метод, путь и тело) получает отказ `.1`, который цитирует тело, как NDMS.
    pub refuse: Option<(&'static str, u16)>,
}

impl Keenetic {
    pub async fn new(name: &str, ifaces: Vec<IfaceOut>) -> Keenetic {
        let rig = Rig::new(name, NAME).await;
        let rci = BTreeMap::from([("show/ip/route", json!([])), ("ip/route", json!([])), ("show/ip/policy", json!({}))]);
        let stand = Arc::new(Mutex::new(Stand { ifaces, asc: BTreeMap::new(), deaf_to_asc: false, rci, refuse: None }));
        for method in ["GET", "POST", "DELETE"] {
            let (stand, fake) = (stand.clone(), rig.fake.clone());
            rig.fake.on(method, "/ndms/", move |r| {
                let (status, body) = stand.lock().unwrap().answer(r);
                fake.rule(&r.method, &r.path, status, body);
            });
        }
        Keenetic { rig, stand }
    }

    pub fn stand(&self) -> MutexGuard<'_, Stand> {
        self.stand.lock().unwrap()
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

    /// Файл данных; `Null` — файла нет.
    pub fn file(&self) -> Value {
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

impl Stand {
    fn answer(&mut self, r: &Recorded) -> (u16, Value) {
        let line = line(r);
        if let Some((_, status)) = self.refuse.filter(|(part, _)| line.contains(part)) {
            let text = format!("отказ: {line}");
            return (status, json!({"code": "ndms_rejected", "message": text, "details": {"cmds": text}}));
        }
        let path = r.path.strip_prefix("/ndms/").unwrap();
        match r.method.as_str() {
            "GET" if path == "interfaces" => (200, json!(self.ifaces)),
            "GET" if path.ends_with("/egress") => (200, json!({"nat": true, "static": ["PPPoE0", "LTE0"], "policy": "Policy0"})),
            "GET" => match path.strip_prefix("rci/show/rc/interface/") {
                Some(id) => (200, self.asc.get(id).map_or(json!({"wireguard": {}}), |asc| json!({"wireguard": {"asc": asc}}))),
                None => self.rci.get(path.strip_prefix("rci/").unwrap()).map_or((404, json!({"code": "not_found", "message": "нет"})), |v| (200, v.clone())),
            },
            "DELETE" => {
                self.ifaces.retain(|i| i.id != path.strip_prefix("interfaces/").unwrap());
                (204, Value::Null)
            }
            _ if path == "interfaces" => self.create(&r.body),
            _ => {
                for (id, settings) in r.body["cmds"].as_array().unwrap().iter().filter_map(|c| c["interface"].as_object()).flatten() {
                    if let Some(asc) = settings.pointer("/wireguard/asc").filter(|_| !self.deaf_to_asc) {
                        self.asc.insert(id.clone(), asc.clone());
                    }
                    if let Some(on) = settings["up"].as_bool() {
                        let iface = self.ifaces.iter_mut().find(|i| i.id == *id).unwrap();
                        iface.conf = if on { "running" } else { "disabled" }.into();
                    }
                }
                (200, json!({"replies": []}))
            }
        }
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
