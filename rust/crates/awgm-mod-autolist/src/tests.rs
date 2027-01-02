//! Модуль целиком: настоящий `life`, поддельные ядро, DNS модуля Shoes и `awgm-fetch`.

use std::net::IpAddr;

use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_devkit::rig::{Rig, ask};
use awgm_devkit::within;
use awgm_devkit::wired::{foreign_core, manifest, refuses_bad_data, wired};
use awgm_net::{build_dns_reply, serve_dns};
use awgm_proto::core::Core;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::fetch::exit as code;
use awgm_proto::log::take_lines;
use awgm_proto::manifest::Capability;
use awgm_proto::testkit::{assert_card, iface};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

use super::*;
use crate::capture::{Cause, Suspect};
use crate::domain::Domain;
use crate::life::{App, St};

const SITE: &str = "198.20.0.24";
const CARD: &str = "/api/m/autolist/card";
const LISTS_PATH: &str = "/api/m/autolist/lists";
const SITES_PATH: &str = "/shared/autolist.sites";

async fn rig(name: &str) -> Rig {
    Rig::new(name, NAME).await
}

/// Работающий модуль. Напрямую не открывается ничего, кроме заведомо рабочего сайта; через выход — всё.
struct Up {
    h: Rig,
    st: St,
    fetch: FetchServer,
    _tasks: [JoinHandle<()>; 2],
}

impl Up {
    async fn new(name: &str, data: Value) -> Up {
        let mut h = rig(name).await;
        std::fs::write(h.data(), data.to_string()).unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut entry = shoes::tests::entry();
        entry["dns"] = json!(udp.local_addr().unwrap().to_string());
        let site: IpAddr = SITE.parse().unwrap();
        let dns = tokio::spawn(serve_dns(udp, move |q| build_dns_reply(q, 0, false, &[site])));
        let fetch = FetchServer::install_replies(&mut h, |req| match (&req["address"], &req["socksPort"]) {
            (Value::String(_), _) => FakeReply::refused(code::DOWNLOAD, "соединение сброшено"),
            _ => FakeReply::ok(200, ""),
        });
        h.fake.rule("GET", "/shared/shoes.entry", 200, entry);
        h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
        h.fake.rule("GET", "/policies", 200, json!({"policies": [], "connections": []}));
        h.fake.rule("GET", "/ndms/rci", 200, json!({"host": [{"mac": "02:00:00:00:00:01", "name": "Ноутбук"}]}));
        let store = awgm_store::load(h.data(), data::SCHEMA, |_| {}).unwrap();
        let st = App::new(Core::new(h.d.join("c.sock"), NAME.parse().unwrap()), store, Some(fetch.script.clone()));
        let mut ready = h.hits("POST", "/ready");
        let life = life::run(st.clone());
        let life = tokio::spawn(async move { assert!(life.await.is_err()) });
        within("ready", ready.recv()).await.unwrap();
        Up { h, st, fetch, _tasks: [dns, life] }
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        ask(api::router(self.st.clone()), method, path, &body).await
    }

    async fn post(&self, action: &str, body: Value) -> (u16, Value) {
        self.call("POST", &format!("/api/m/autolist/{action}"), body).await
    }

    async fn get(&self, path: &str) -> Value {
        let (status, v) = self.call("GET", path, Value::Null).await;
        assert_eq!(status, 200, "{v}");
        v
    }

    fn suspect(&self, domain: &str) {
        let s = Suspect {
            domain: Domain::parse(domain).unwrap(),
            cause: Cause::Silent,
            address: SITE.parse().unwrap(),
            device: [2, 0, 0, 0, 0, 1],
            bridge: "Bridge0".into(),
            by_router: true,
        };
        self.st.desk.suspect(s, &self.st.store.get(), awgm_proto::clock::unix_now());
    }

    /// Ждёт, пока состояние станет таким.
    async fn until(&self, what: &str, fits: impl Fn(&Value) -> bool) -> Value {
        let seen = async {
            loop {
                let v = self.get(api::STATE_PATH).await;
                if fits(&v) {
                    return v;
                }
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        };
        within(what, seen).await
    }

    /// Повод, который кончится находкой.
    async fn finds(&self, domain: &str) -> Value {
        self.suspect(domain);
        self.until(domain, |v| domains(&v["found"]).contains(&domain)).await
    }

    /// Ждёт, пока `act` дойдёт до соседа.
    async fn told(&self, act: impl AsyncFnOnce()) {
        let mut shared = self.h.hits_where("POST", "/events", |r| r.body == json!({"shared": "autolist.sites"}));
        act().await;
        within("autolist.sites", shared.recv()).await.unwrap();
    }
}

fn file(mode: &str) -> Value {
    json!({"schema": 1, "enabled": true, "mode": mode, "added": [], "hidden": []})
}

fn domains(v: &Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(|e| e["domain"].as_str().unwrap()).collect()
}

// B19. Мутация: `life::run` без `start::ready` → красный.
#[tokio::test]
async fn autolist_b19_is_wired() {
    wired(async || rig("wired").await, run, api::STATE_PATH).await;
}

// B19. Мутация: `api::router` без `same_version` → красный.
#[tokio::test]
async fn autolist_b19_refuses_a_foreign_core() {
    let h = rig("foreign").await;
    let list = r#"{"domains":["a.example.com"]}"#;
    // Последнее, что модуль делает при старте: говорит, что Shoes нет.
    let mut said = h.hits_where("POST", "/events", |r| r.body["resource"] == card::RESOURCE);
    let m = h.started(run).await;
    within("первое состояние", said.recv()).await.unwrap();
    foreign_core(&h, m, api::STATE_PATH, &[
        ("PUT", "/api/m/autolist/settings", r#"{"enabled":true}"#),
        ("POST", "/api/m/autolist/add", list),
        ("POST", "/api/m/autolist/remove", list),
        ("POST", "/api/m/autolist/hide", list),
        ("POST", "/api/m/autolist/unhide", list),
    ])
    .await;
}

// B12. Мутация: продолжать старт при отказе загрузки → красный.
#[tokio::test]
async fn autolist_b12_bad_file_exits_78_untouched() {
    let bad = r#"{"schema":1,"enabled":true,"mode":"ask","added":[{"domain":"нет","at":1,"auto":false}],"hidden":[]}"#;
    let cases = [(r#"{"schema":1,"#, "строка 1"), (r#"{"schema":2}"#, "schema 2"), (bad, "негодный домен")];
    refuses_bad_data(&rig("bad").await, run, &cases).await;
}

// B10, B12, B17, B20: от повода до списка соседа. Мутации: сосед не извещён; найденное остаётся после «Добавить»;
// в `autolist.sites` лишнее поле; имя устройства не подставлено → красный.
#[tokio::test]
async fn autolist_b20_from_a_broken_site_to_the_list() {
    let up = Up::new("ask", file("ask")).await;
    let v = up.finds("forum.example.com").await;
    assert_eq!((&v["shoes"], &v["exit"], &v["mode"], &v["limit"]), (&json!("ready"), &json!("Нидерланды"), &json!("ask"), &json!(50)));
    let f = &v["found"][0];
    assert_eq!((&f["domain"], &f["cause"], &f["address"], &f["times"]), (&json!("forum.example.com"), &json!("silent"), &json!(SITE), &json!(1)));
    assert_eq!(f["devices"], json!([{"mac": "02:00:00:00:00:01", "name": "Ноутбук"}]));
    assert!(f["exitMs"].is_u64() && f["first"] == f["last"]);
    assert_eq!(up.get(SITES_PATH).await, json!({"domains": []}), "найденное соседу не видно");
    assert!(!std::fs::read_to_string(up.h.data()).unwrap().contains("forum"), "найденное на диск не пишется");

    up.told(async || assert_eq!(up.post("add", json!({"domains": ["forum.example.com"]})).await.0, 204)).await;
    // Панель узнаёт раньше соседа.
    for key in [api::STATE, card::RESOURCE, api::LISTS] {
        assert!(up.h.events().iter().any(|e| e["resource"] == key), "{key}");
    }
    assert_eq!(up.get(SITES_PATH).await, json!({"domains": ["forum.example.com"]}));
    assert_eq!(up.get(api::STATE_PATH).await["found"], json!([]));
    let lists = up.get(LISTS_PATH).await;
    assert_eq!((&lists["added"][0]["auto"], domains(&lists["added"])), (&json!(false), vec!["forum.example.com"]));
}

// B14. Мутации: при «Добавлять сразу» найденное ждёт человека; 51-й за час добавлен или пропал → красный.
#[tokio::test]
async fn autolist_b14_adds_at_once_until_the_limit() {
    let up = Up::new("add", file("add")).await;
    up.told(async || up.suspect("forum.example.com")).await;
    assert_eq!(up.get(LISTS_PATH).await["added"][0]["auto"], true);
    assert_eq!(up.get(api::STATE_PATH).await["found"], json!([]));

    let now = awgm_proto::clock::unix_now();
    let full: Vec<Value> = (0..50).map(|n| json!({"domain": format!("s{n}.example.org"), "at": now, "auto": true})).collect();
    let mut data = file("add");
    data["added"] = json!(full);
    let up = Up::new("limit", data).await;
    let v = up.finds("forum.example.com").await;
    assert_eq!((domains(&v["found"]), &v["addedLastHour"], &v["added"]), (vec!["forum.example.com"], &json!(50), &json!(50)));
}

// B11: устройство в политике доступа. Мутации: политика не спрошена; отказ ядра — находка → красный.
#[tokio::test]
async fn autolist_b11_policy_is_asked_before_the_site() {
    let policy = json!({"name": "Policy0", "title": "Работа", "standard": true, "standalone": false, "rev": "1", "exits": [], "devices": ["02:00:00:00:00:01"], "segments": []});
    for (name, status, body) in [("policy", 200, json!({"policies": [policy], "connections": []})), ("nopolicy", 503, json!({"code": "unavailable", "message": "нет"}))] {
        let up = Up::new(name, file("ask")).await;
        up.h.fake.rule("GET", "/policies", status, body);
        let mut asked = up.h.hits("GET", "/policies");
        up.suspect("forum.example.com");
        within("политики", asked.recv()).await.unwrap();
        // Итог записан, когда проверок не осталось.
        within("итог", async {
            while up.st.desk.view().pending > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(up.get(api::STATE_PATH).await["found"] == json!([]) && up.fetch.calls().is_empty(), "{name}");
    }
}

// B1, B9: состояния страницы. Мутации: смена `shoes.entry` или моста не перечитана; мост не из домашней сети
// слушается; слово карточки другого состояния → красный.
#[tokio::test]
async fn autolist_b9_follows_shoes_and_the_bridges() {
    let up = Up::new("states", file("ask")).await;
    let see = async |shoes: &str, problem: Value| {
        let v = up.until(shoes, |v| v["shoes"] == shoes && v["problem"] == problem).await;
        assert_eq!(v["watching"], false);
    };
    see("ready", json!("noBridges")).await;
    let changed = || up.h.fake.emit(CoreEvent::SharedChanged { key: "shoes.entry".into() });
    let entry = shoes::tests::entry();
    let mut no_rule = entry.clone();
    no_rule["exit"] = Value::Null;
    let gone = json!({"code": "not_found", "message": "нет"});
    for (status, body, want, word) in [
        (200, json!({"serving": false}), "waiting", "Ждёт Shoes"),
        (200, json!({"serving": true}), "noDns", "Нужен Fake DNS"),
        (200, no_rule, "noRule", "Не выбран выход"),
        (404, gone.clone(), "absent", "Ждёт Shoes"),
        (503, gone, "waiting", "Ждёт Shoes"),
    ] {
        up.h.fake.rule("GET", "/shared/shoes.entry", status, body);
        changed();
        see(want, Value::Null).await;
        assert_eq!(up.get(CARD).await["rows"][0]["value"]["ru"], word);
    }

    up.h.fake.rule("GET", "/shared/shoes.entry", 200, entry.clone());
    changed();
    see("ready", json!("noBridges")).await;
    // Мост с выходом в интернет — не дом; у домашнего в этом пространстве сети нет устройства.
    let bridge = |id: &str, global, device: &str| {
        let mut i = iface(id, "Bridge", "", "", "");
        (i.global, i.kernel) = (global, Some(device.into()));
        i
    };
    let mut read = up.h.hits("GET", "/ndms/interfaces");
    let emit = |id: &str| up.h.fake.emit(CoreEvent::IfaceChanged { id: id.into(), hook: HookName::IfCreated });
    up.h.fake.rule("GET", "/ndms/interfaces", 200, json!([bridge("Bridge0", false, "br-none"), bridge("Bridge1", true, "lo")]));
    emit("Wireguard0");
    up.h.fake.rule("GET", "/shared/shoes.entry", 200, json!({"serving": false}));
    changed();
    see("waiting", Value::Null).await;
    assert!(read.try_recv().is_err(), "другой интерфейс мостов не касается");
    up.h.fake.rule("GET", "/shared/shoes.entry", 200, entry);
    emit("Bridge0");
    changed();
    see("ready", json!("noBridges")).await;
    assert!(read.try_recv().is_ok());
    // Слушать или нет, решают права того, кто запустил тест; что есть кого слушать — мост.
    up.h.fake.rule("GET", "/ndms/interfaces", 200, json!([bridge("Bridge0", false, "lo")]));
    emit("Bridge0");
    let v = up.until("мост", |v| v["problem"] != "noBridges").await;
    assert!(v["watching"] == true || v["problem"] == "capture", "{v}");
}

// B20. Мутации: выключение оставляет найденное; поле настроек обязательно → красный.
#[tokio::test]
async fn autolist_b20_settings_change_one_at_a_time() {
    let up = Up::new("settings", file("ask")).await;
    up.finds("forum.example.com").await;
    let put = async |v: Value| up.call("PUT", "/api/m/autolist/settings", v).await;
    assert_eq!(put(json!({"mode": "add"})).await.0, 204);
    let v = up.get(api::STATE_PATH).await;
    assert_eq!((&v["enabled"], &v["mode"], domains(&v["found"])), (&json!(true), &json!("add"), vec!["forum.example.com"]));
    assert_eq!(put(json!({"enabled": false})).await.0, 204);
    let v = up.get(api::STATE_PATH).await;
    assert_eq!((&v["enabled"], &v["mode"], &v["found"], v.get("problem")), (&json!(false), &json!("add"), &json!([]), None));
    for bad in [json!({"mode": "later"}), json!({"limit": 5})] {
        assert_eq!(put(bad).await.1["code"], "invalid_body");
    }
}

// B21. Мутации: годные из списка с негодным записаны; `byHand` потерян; порядок — старые вперёд; полный список —
// не 409 → красный.
#[tokio::test]
async fn autolist_b21_lists_are_changed_whole_or_not_at_all() {
    let up = Up::new("lists", file("ask")).await;
    for bad in ["192.168.1.1", "nas.lan", "https://a.example.com/", "пример.рф"] {
        let (status, v) = up.post("add", json!({"domains": ["ok.example.com", bad]})).await;
        assert_eq!((status, &v["code"], &v["details"]["domain"]), (400, &json!("autolist.bad_domain"), &json!(bad)));
        assert_eq!(v["message"].as_str().unwrap().contains("xn--"), !bad.is_ascii(), "{v}");
    }
    assert_eq!(up.get(LISTS_PATH).await, json!({"added": [], "hidden": []}));
    for (action, body) in [
        ("add", json!({"domains": ["A.Example.com.", "b.example.com"]})),
        ("hide", json!({"domains": ["x.example.net"]})),
        ("hide", json!({"domains": ["y.example.net"], "byHand": true})),
        ("remove", json!({"domains": ["b.example.com"]})),
    ] {
        assert_eq!(up.post(action, body).await.0, 204, "{action}");
    }
    let v = up.get(LISTS_PATH).await;
    assert_eq!((domains(&v["added"]), domains(&v["hidden"])), (vec!["a.example.com"], vec!["y.example.net", "x.example.net"]));
    assert_eq!((&v["hidden"][0]["byHand"], &v["hidden"][1]["byHand"]), (&json!(true), &json!(false)));
    assert_eq!(up.post("unhide", json!({"domains": ["x.example.net"]})).await.0, 204);
    assert_eq!(domains(&up.get(LISTS_PATH).await["hidden"]), ["y.example.net"]);

    let many: Vec<String> = (0..1001).map(|n| format!("s{n}.example.org")).collect();
    let (status, v) = up.post("hide", json!({"domains": many})).await;
    assert_eq!((status, &v["code"], &v["details"]["limit"]), (409, &json!("autolist.full"), &json!(1000)));
}

// B22: в журнале, карточке и диагностике — ни доменов, ни устройств. Мутация: домен в любом из них → красный.
#[tokio::test]
async fn autolist_b22_counts_but_never_names() {
    take_lines();
    let up = Up::new("quiet", file("add")).await;
    up.told(async || up.suspect("forum.example.com")).await;
    assert_eq!(up.call("PUT", "/api/m/autolist/settings", json!({"mode": "ask"})).await.0, 204);
    up.finds("photos.example.net").await;
    let secret = ["forum", "photos", "example", "02:00:00", "Ноутбук", SITE];
    let card = up.get(CARD).await;
    assert_card(&card, &secret);
    let value = |n: usize| card["rows"][n]["value"].clone();
    assert_eq!((value(1), value(2), &card["rows"][0]["tone"]), (json!("1"), json!("1"), &json!("err")));
    let d = up.get(awgm_proto::DIAGNOSTICS_PATH).await;
    assert_eq!((&d["found"], &d["added"], &d["addedLastHour"], &d["checking"]), (&json!(1), &json!(1), &json!(1), &json!(0)));
    assert_eq!(d["capture"], json!({"packets": 0, "lost": 0, "flows": 0, "names": 0, "missed": 0, "nameless": 0}));
    let said = format!("{d}{:?}", take_lines());
    assert!(secret.iter().all(|s| !said.contains(s)), "{said}");
}

// Мутации: другой ключ в коде или манифесте; лишнее право → красный.
#[test]
fn autolist_manifest_matches_the_code() {
    let m = manifest(include_bytes!("../manifest.json"), NAME, env!("CARGO_PKG_NAME"));
    assert_eq!(m.resources, [api::STATE, api::LISTS, card::RESOURCE]);
    assert_eq!((m.reads, m.shares), (vec![shoes::KEY.to_owned()], vec![life::SITES.to_owned()]));
    assert_eq!(m.capabilities, [Capability::NdmsRead, Capability::Policies]);
    assert!(m.diagnostics && m.card.is_some());
    assert_eq!(m.schema, data::SCHEMA);
}
