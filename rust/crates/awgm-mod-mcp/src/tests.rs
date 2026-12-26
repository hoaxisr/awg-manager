//! Модуль целиком против фейка ядра: `run` на сокете в `TmpDir`, запросы — как их шлёт прокси.

use super::*;
use awgm_devkit::rig::{Rig, Running, mtime};
use awgm_devkit::wired::{foreign_core, refuses_bad_data, wired};
use awgm_proto::manifest::{Manifest, stamp};
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use serde_json::{Value, json};
use std::ops::Deref;
use std::os::unix::fs::PermissionsExt;
use tokio::sync::mpsc;

use crate::api::{KEYS_PATH, SETTINGS_PATH};

/// Модуль под фейком ядра и время использования ключей, которое пишет транспорт.
struct H {
    rig: Rig,
    used: Arc<LastUsed>,
}

impl Deref for H {
    type Target = Rig;
    fn deref(&self) -> &Rig {
        &self.rig
    }
}

impl H {
    async fn new(name: &str) -> H {
        H { rig: Rig::new(name, NAME).await, used: Arc::default() }
    }

    async fn started(&self) -> Running {
        let used = self.used.clone();
        self.rig.started(|get, stop| run(get, stop, used)).await
    }

    fn file(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.data()).unwrap()).unwrap()
    }

    async fn create(&self, body: &str) -> Value {
        let (s, v) = self.call("POST", KEYS_PATH, body).await;
        assert_eq!(s, 201, "{v}");
        v
    }

    async fn list(&self) -> Vec<Value> {
        let (s, v) = self.call("GET", KEYS_PATH, "").await;
        assert_eq!(s, 200, "{v}");
        v.as_array().unwrap().clone()
    }

    async fn revoke(&self, id: &str) -> (u16, Value) {
        self.call("DELETE", &format!("{KEYS_PATH}/{id}"), "").await
    }
}

fn names(list: &[Value]) -> Vec<&str> {
    list.iter().map(|k| k["name"].as_str().unwrap()).collect()
}

// B41, B44–B46: каркас подключён.
#[tokio::test]
async fn mcp_is_wired() {
    wired(async || Rig::new("wired", NAME).await, |get, stop| run(get, stop, Arc::default()), SETTINGS_PATH).await;
}

// B40. Мутация: `api::router` без `routes::same_version` → красный.
#[tokio::test]
async fn b40_refuses_a_foreign_core() {
    let writes = [
        ("PUT", SETTINGS_PATH, r#"{"enabled":true}"#),
        ("POST", KEYS_PATH, r#"{"name":"a"}"#),
        ("DELETE", "/api/m/mcp/keys/a", ""),
    ];
    let h = H::new("b40").await;
    foreign_core(&h, h.started().await, SETTINGS_PATH, &writes).await;
}

// Мутация: продолжать старт при отказе загрузки → красный.
#[tokio::test]
async fn b46_bad_data_file_exits_78_untouched() {
    let cases = [
        (r#"{"schema":1,"#, "строка 1"),
        (r#"{"schema":2,"enabled":false,"keys":[]}"#, "schema 2"),
        (r#"{"schema":1,"enabled":false,"keys":[],"x":1}"#, "`x`"),
    ];
    refuses_bad_data(&Rig::new("b46", NAME).await, |get, stop| run(get, stop, Arc::default()), &cases).await;
}

// Транспорта нет: адрес MCP не обслуживается ни с ключом, ни без, и выключенность не видна.
// Мутация: маршрут на `rpc` с любым ответом, кроме 404 → красный.
#[tokio::test]
async fn b47_mcp_address_is_not_served() {
    let h = H::new("b47").await;
    let m = h.started().await;
    let auth = format!("Bearer {}", h.create(r#"{"name":"a"}"#).await["key"].as_str().unwrap());
    for enabled in [false, true] {
        assert_eq!(h.call("PUT", SETTINGS_PATH, &json!({"enabled": enabled}).to_string()).await.0, 204);
        for (method, path) in [("POST", "/api/m/mcp/rpc"), ("GET", "/api/m/mcp/rpc"), ("POST", "/api/m/mcp/rpc/")] {
            for headers in [&[(HEADER_CORE_VERSION, VERSION)][..], &[(HEADER_CORE_VERSION, VERSION), ("authorization", &auth)]] {
                let (s, v) = h.send(method, path, headers, "{}").await;
                assert_eq!((s, v["code"].as_str()), (404, Some("not_found")), "{method} {path}: {v}");
            }
        }
    }
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: лишний запрос к ядру на старте; по умолчанию включён; не писать в файл; принимать незнакомое
// поле → красный.
#[tokio::test]
async fn b1_settings_are_read_and_changed() {
    let h = H::new("b1s").await;
    let m = h.started().await;
    assert_eq!(h.requests(), ["GET /events", "POST /ready"]);
    assert_eq!(h.call("GET", SETTINGS_PATH, "").await, (200, json!({"enabled": false})));
    for bad in [r#"{"enabled":true,"x":1}"#, "{}", r#"{"enabled":1}"#, ""] {
        let (s, v) = h.call("PUT", SETTINGS_PATH, bad).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{bad:?}: {v}");
    }
    assert!(!h.data().exists());
    assert_eq!(h.call("PUT", SETTINGS_PATH, r#"{"enabled":true}"#).await, (204, Value::Null));
    assert_eq!(h.call("GET", SETTINGS_PATH, "").await, (200, json!({"enabled": true})));
    assert_eq!(h.file(), json!({"schema": 1, "enabled": true, "keys": []}));
    assert_eq!(std::fs::metadata(h.data()).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: не проверять имя в API; писать файл до проверки; другой код → красный.
#[tokio::test]
async fn b12_bad_name_is_400_and_file_is_kept() {
    let h = H::new("b12").await;
    let m = h.started().await;
    for name in ["  ".to_owned(), "a\nb".to_owned(), "a\u{200B}b".to_owned(), "я".repeat(65)] {
        let (s, v) = h.call("POST", KEYS_PATH, &json!({"name": name}).to_string()).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("mcp.invalid_name")), "{name:?}: {v}");
    }
    assert!(!h.data().exists());
    assert_eq!(h.events(), Vec::<Value>::new());
    assert_eq!(h.create(r#"{"name":"  a  "}"#).await["name"], "a");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: ключ или хэш в списке; открытый текст в файле, событии или журнале; другой порядок.
#[tokio::test]
async fn b13_b14_plain_key_only_in_the_creation_answer() {
    let h = H::new("b13").await;
    let m = h.started().await;
    awgm_proto::log::take_lines();
    let a = h.create(r#"{"name":"b-first"}"#).await;
    let b = h.create(r#"{"name":"a-second","readOnly":true}"#).await;
    let token = a["key"].as_str().unwrap();
    assert!(token.starts_with("awgm_") && token.len() == 69, "{token}");
    assert_ne!(token, b["key"].as_str().unwrap());
    let mut fields: Vec<&String> = a.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["createdAt", "id", "key", "name", "readOnly"]);
    let record = |v: &Value| {
        let mut v = v.clone();
        v.as_object_mut().unwrap().remove("key");
        v
    };
    assert_eq!(h.list().await, [record(&a), record(&b)]);
    let stored = awgm_mod_mcp::keys::verify(&serde_json::from_value::<Data>(h.file()).unwrap().keys, token).map(|k| k.name.clone());
    assert_eq!(stored.as_deref(), Some("b-first"));
    let secret = &token["awgm_".len()..];
    for text in [h.file().to_string(), format!("{:?}", h.events()), format!("{:?}", awgm_proto::log::take_lines())] {
        assert!(!text.contains(secret), "{text}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B18. Мутация: по умолчанию «только чтение» или поле не доходит до файла → красный.
#[tokio::test]
async fn b18_key_is_full_unless_asked() {
    let h = H::new("b18").await;
    let m = h.started().await;
    assert_eq!(h.create(r#"{"name":"full"}"#).await["readOnly"], false);
    assert_eq!(h.create(r#"{"name":"reader","readOnly":true}"#).await["readOnly"], true);
    assert_eq!(h.file()["keys"][0]["readOnly"], false);
    assert_eq!(h.file()["keys"][1]["readOnly"], true);
    let (s, v) = h.call("POST", KEYS_PATH, r#"{"name":"x","read_only":true}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");
    assert_eq!(h.list().await.len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: удалять не тот ключ; на незнакомый id отвечать 204 или писать файл → красный.
#[tokio::test]
async fn b15_revoke_removes_only_that_key() {
    let h = H::new("b15").await;
    let m = h.started().await;
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        ids.push(h.create(&json!({"name": name}).to_string()).await["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(h.revoke(&ids[1]).await, (204, Value::Null));
    assert_eq!(names(&h.list().await), ["a", "c"]);
    let before = mtime(&h.data());
    for id in [ids[1].as_str(), "nope", "%ff"] {
        let (s, v) = h.revoke(id).await;
        assert_eq!((s, v["code"].as_str()), (404, Some("not_found")), "{id}: {v}");
    }
    assert_eq!(mtime(&h.data()), before);
    let (s, v) = h.call("GET", &format!("{KEYS_PATH}/{}", ids[0]), "").await;
    assert_eq!((s, v["code"].as_str()), (405, Some("method_not_allowed")), "{v}");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: менять память до записи; отвечать 2xx или публиковать при отказе записи → красный.
#[tokio::test]
async fn b16_failed_write_keeps_the_keys() {
    let h = H::new("b16").await;
    let m = h.started().await;
    let id = h.create(r#"{"name":"kept"}"#).await["id"].as_str().unwrap().to_owned();
    let (file, list, events) = (std::fs::read(h.data()).unwrap(), h.list().await, h.events());
    // Каталог на месте временного файла хранилища: запись не проходит и под root.
    std::fs::create_dir(h.d.join("data/mcp.json.part")).unwrap();
    awgm_proto::log::take_lines();
    for (status, v) in [
        h.call("POST", KEYS_PATH, r#"{"name":"new"}"#).await,
        h.revoke(&id).await,
        h.call("PUT", SETTINGS_PATH, r#"{"enabled":true}"#).await,
    ] {
        assert_eq!((status, v["code"].as_str()), (500, Some("internal")), "{v}");
        assert!(v.get("key").is_none(), "{v}");
    }
    assert_eq!(std::fs::read(h.data()).unwrap(), file);
    assert_eq!(h.list().await, list);
    assert_eq!(h.call("GET", SETTINGS_PATH, "").await.1, json!({"enabled": false}));
    assert_eq!(h.events(), events);
    let lines = awgm_proto::log::take_lines();
    assert_eq!(lines.iter().filter(|l| l.starts_with("E файл данных не записан")).count(), 3, "{lines:?}");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: публиковать до записи; событие без изменения; не тот ресурс → красный.
#[tokio::test]
async fn b19_events_after_successful_changes() {
    let h = H::new("b19").await;
    let m = h.started().await;
    let (tx, mut at_publish) = mpsc::unbounded_channel();
    let data = h.data();
    h.fake.on("POST", "/events", move |r| {
        let file: Option<Value> = std::fs::read(&data).ok().map(|b| serde_json::from_slice(&b).unwrap());
        let _ = tx.send((r.body.clone(), file.map(|f| (f["enabled"].clone(), f["keys"].as_array().unwrap().len()))));
    });
    let event = |resource: &str, reason: &str| json!({"resource": resource, "reason": reason});
    let id = h.create(r#"{"name":"a"}"#).await["id"].as_str().unwrap().to_owned();
    assert_eq!(at_publish.recv().await.unwrap(), (event("mcp.keys", "created"), Some((json!(false), 1))));
    assert_eq!(h.call("PUT", SETTINGS_PATH, r#"{"enabled":true}"#).await.0, 204);
    assert_eq!(at_publish.recv().await.unwrap(), (event("mcp.settings", "saved"), Some((json!(true), 1))));
    assert_eq!(h.revoke(&id).await.0, 204);
    assert_eq!(at_publish.recv().await.unwrap(), (event("mcp.keys", "revoked"), Some((json!(true), 0))));
    // То же значение и отказы — без событий.
    assert_eq!(h.call("PUT", SETTINGS_PATH, r#"{"enabled":true}"#).await.0, 204);
    assert_eq!(h.revoke(&id).await.0, 404);
    assert_eq!(h.events().len(), 3);
    // Ядро не приняло событие: изменение уже сделано, ответ прежний, в журнале `W`.
    h.fake.rule("POST", "/events", 503, json!({"code": "unavailable", "message": "m"}));
    awgm_proto::log::take_lines();
    h.create(r#"{"name":"b"}"#).await;
    let lines = awgm_proto::log::take_lines();
    assert!(lines.iter().any(|l| l.starts_with("W ") && l.contains("mcp.keys")), "{lines:?}");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: не отдавать время; писать его в файл; хранить между запусками → красный.
#[tokio::test]
async fn b20_last_use_is_listed_and_lives_in_memory() {
    let mut h = H::new("b20").await;
    let m = h.started().await;
    let a = h.create(r#"{"name":"a"}"#).await["id"].as_str().unwrap().to_owned();
    h.create(r#"{"name":"b"}"#).await;
    let file = std::fs::read(h.data()).unwrap();
    h.used.touch(&a, 1_797_800_000);
    let list = h.list().await;
    assert_eq!(list[0]["lastUsedAt"], 1_797_800_000);
    assert!(list[1].get("lastUsedAt").is_none(), "{list:?}");
    assert_eq!(std::fs::read(h.data()).unwrap(), file);
    assert_eq!(m.stop().await, exit::OK);
    // Новый процесс: ключи те же, времени нет.
    h.used = Arc::default();
    let m = h.started().await;
    let list = h.list().await;
    assert_eq!(names(&list), ["a", "b"]);
    assert!(list.iter().all(|k| k.get("lastUsedAt").is_none()), "{list:?}");
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: другой ключ в коде или манифесте; лишнее право; путь в `public` без транспорта.
#[test]
fn manifest_is_valid_and_matches_code() {
    let m = Manifest::parse(&stamp(include_bytes!("../manifest.json"), VERSION).unwrap()).unwrap();
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert_eq!(m.resources, [api::KEYS_RESOURCE, api::SETTINGS_RESOURCE]);
    assert_eq!(m.capabilities, []);
    assert!(m.public.is_empty() && m.menu.is_empty() && m.ui.routes.is_empty());
    assert_eq!(m.schema, data::SCHEMA);
}
