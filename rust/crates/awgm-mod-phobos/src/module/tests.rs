use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc as std_mpsc;

use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_devkit::rig::{Rig, Running, ended};
use awgm_devkit::wired::{foreign_core, manifest, refuses_bad_data, wired};
use awgm_devkit::within;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use awgm_proto::fetch::is_sha256;
use awgm_proto::manifest::Capability;
use awgm_proto::testkit::Recorded;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::engine;
use crate::uninstall;

pub(crate) const MINE: &str = "t-aaaaaa";
const NEW: &str = "новый движок";
const OLD: &str = "прежний движок";

pub(crate) fn sum(text: &str) -> &'static str {
    Sha256::digest(text).iter().map(|b| format!("{b:02x}")).collect::<String>().leak()
}

/// Закреплённый в тесте «выпуск»: сумма — от [`NEW`].
pub(crate) fn pin() -> Pin {
    Pin { version: "9.9", url: "https://h/engine", size: NEW.len() as u64, sha256: sum(NEW) }
}

/// Туннель модуля, каким его отдаёт ядро; рукопожатия не было.
pub(crate) fn tunnel(id: &str, enabled: bool) -> Value {
    let mut t: Value = serde_json::from_str(include_str!("../../../awgm-proto/testdata/tunnel.json")).unwrap();
    for (field, value) in [("id", json!(id)), ("enabled", json!(enabled)), ("relayPort", json!(13255)), ("createdBy", json!(NAME)), ("handshake", Value::Null)] {
        t[field] = value;
    }
    t
}

pub(crate) struct Stand {
    pub rig: Rig,
    pub dir: PathBuf,
}

impl Stand {
    pub async fn new(name: &str) -> Stand {
        let rig = Rig::new(name, NAME).await;
        let dir = rig.d.join("engine");
        // Каталог на tmpfs модулю даёт ядро.
        std::fs::create_dir(rig.d.join("run")).unwrap();
        Stand { rig, dir }
    }

    pub fn write_data(&self, tunnels: Value, owned: Value) {
        std::fs::write(self.rig.data(), json!({"schema": 1, "tunnels": tunnels, "owned": owned}).to_string()).unwrap();
    }

    /// Файл данных с одним туннелем модуля, у ядра он выключен; если задано — и прежний движок версии 1.0.
    fn data(&self, old: Option<&str>) {
        let mut owned = json!({});
        if let Some(text) = old {
            let path = self.put("wg-obfuscator-1.0", text);
            owned = json!({"engine": {"version": "1.0", "sha256": sum(OLD), "path": path}});
        }
        self.write_data(json!({MINE: {"key": "секрет"}}), owned);
        self.tunnels(&[tunnel(MINE, false)]);
    }

    /// Туннели у ядра — все, какие есть.
    pub fn tunnels(&self, all: &[Value]) {
        let fake = &self.rig.fake;
        fake.rule("GET", "/tunnels", 200, json!(all));
        fake.rule("GET", "/tunnels/", 404, json!({"code": "not_found", "message": "нет такого туннеля"}));
        for t in all {
            fake.rule("GET", &format!("/tunnels/{}", t["id"].as_str().unwrap()), 200, t.clone());
        }
    }

    /// Параметры туннеля в файле данных; `Null` — записи нет.
    pub fn saved(&self, id: &str) -> Value {
        std::fs::read(self.rig.data()).ok().map_or(Value::Null, |b| serde_json::from_slice::<Value>(&b).unwrap()["tunnels"][id].clone())
    }

    fn put(&self, name: &str, text: &str) -> PathBuf {
        std::fs::create_dir_all(&self.dir).unwrap();
        let path = self.dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn owned(&self) -> Value {
        let data: Value = serde_json::from_slice(&std::fs::read(self.rig.data()).unwrap()).unwrap();
        data["owned"]["engine"].clone()
    }

    pub fn files(&self) -> Vec<String> {
        let mut all: Vec<String> =
            std::fs::read_dir(&self.dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }

    /// Загрузчик: кладёт `NEW` на место и выходит с кодом по номеру запуска.
    pub fn fetch(&mut self, codes: &'static [u8]) -> FetchServer {
        let n = std::sync::atomic::AtomicUsize::new(0);
        FetchServer::install_replies(&mut self.rig, move |req| {
            let i = n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            reply(req, codes[i.min(codes.len() - 1)])
        })
    }

    /// Концы загрузок; ставить до старта.
    pub fn finished(&self) -> UnboundedReceiver<Recorded> {
        self.rig.hits_where("POST", "/events", |r| r.body["reason"] == "engine")
    }

    pub async fn started(&self, pin: Pin) -> Running {
        let cfg = Cfg { dir: self.dir.clone(), pin, bound: Duration::from_secs(60) };
        self.rig.started(move |get, stop| run(cfg, get, stop)).await
    }

    pub async fn state(&self) -> Value {
        let (status, body) = self.rig.call("GET", api::STATE_PATH, "").await;
        assert_eq!(status, 200, "{body}");
        body
    }

    async fn engine(&self) -> Value {
        self.state().await["engine"].clone()
    }

    pub fn changed(&self) {
        self.rig.fake.emit(CoreEvent::TunnelChanged { id: MINE.parse().unwrap() });
    }

    /// Все посланные события разобраны: переподключение — после них.
    pub async fn heard(&self) {
        let mut again = self.rig.hits("GET", "/events");
        self.rig.fake.drop_events();
        within("переподключение", again.recv()).await.unwrap();
    }

    /// Посланное разобрано и загрузки не заказало: заказ виден в состоянии сразу, раньше запуска загрузчика, а
    /// кончившуюся выдаст счёт запусков.
    async fn quiet(&self, fetch: &FetchServer, state: &str, calls: usize) {
        self.heard().await;
        assert_eq!(self.engine().await["state"], state);
        assert_eq!(fetch.calls().len(), calls);
    }
}

fn reply(req: &Value, code: u8) -> FakeReply {
    if code == 0 {
        std::fs::write(req["out"].as_str().unwrap(), NEW).unwrap();
        return FakeReply { code, stdout: "download 3 6\ndownload 6 6\ndone x 6\n".into(), stderr: String::new() };
    }
    FakeReply::refused(code, "h: отказ")
}

pub(crate) async fn finish(rx: &mut UnboundedReceiver<Recorded>) {
    within("конец загрузки", rx.recv()).await.unwrap();
}

// B1. Мутации: имя тега вместо коммита в адресе; чужая сумма или размер у архитектуры → красный.
#[test]
fn phobos_b1_engine_is_pinned_by_commit_size_and_sum() {
    let table = [
        (pins::MIPSEL, "mipsel", 817220, "1c9b482f37692a16441f7eb33ac9abe18b18a443a8a6c293a37505c5e2402590"),
        (pins::MIPS, "mips", 817220, "679a222d53be389e0e085d6c634f520b5f74b7e2f2b185688d875fae78e6dece"),
        (pins::AARCH64, "aarch64", 764312, "3d90569efd9978d585013e4616e90c92b0792c4358ad3efc7bfea3b52a8b06fd"),
    ];
    for (p, arch, size, sha) in table {
        let url = format!(
            "https://raw.githubusercontent.com/Ground-Zerro/Phobos/826075248530ba9ec056d3772e7b78cceb428fb0/src/phobos-obfuscator/bin/wg-obfuscator-{arch}"
        );
        assert_eq!((p.version, p.url, p.size, p.sha256), ("1.5.0", url.as_str(), size, sha));
        assert!(is_sha256(p.sha256), "{arch}");
    }
}

// B2. Мутации: `size` или `sha256` не в запросе; `max` не размер файла; чужая архитектура → красный.
#[tokio::test]
async fn phobos_b2_missing_file_is_asked_with_own_pin() {
    let mut h = Stand::new("b2ask").await;
    h.data(None);
    let fetch = h.fetch(&[10]);
    let mut done = h.finished();
    let own = Cfg::router().pin;
    let m = h.started(own).await;
    finish(&mut done).await;
    let want = json!({"url": own.url, "out": h.dir.join("wg-obfuscator-1.5.0"), "max": own.size, "size": own.size, "sha256": own.sha256});
    assert_eq!(fetch.calls(), [want]);
    let state = h.engine().await;
    assert_eq!((state["state"].as_str(), state["version"].as_str()), (Some("missing"), Some("1.5.0")), "{state}");
    assert!(state["reason"].as_str().unwrap().starts_with("загрузка не удалась: h: отказ"), "{state}");
    assert_eq!(state["reasonCode"], "phobos.download_failed", "{state}");
    assert_eq!(m.stop().await, exit::OK);
}

// B2, ход в `phobos.download`. Мутации: не ставить 0755; не писать `owned`; не слать ход → красный.
#[tokio::test]
async fn phobos_b2_fetched_file_is_executable_owned_and_reports_progress() {
    let mut h = Stand::new("b2got").await;
    h.data(None);
    let _fetch = h.fetch(&[0]);
    let mut done = h.finished();
    let m = h.started(pin()).await;
    finish(&mut done).await;
    assert_eq!(h.engine().await, json!({"version": "9.9", "state": "ready"}));
    let path = h.dir.join("wg-obfuscator-9.9");
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(h.owned(), json!({"version": "9.9", "sha256": sum(NEW), "path": path}));
    let steps: Vec<Value> = h.rig.events().into_iter().filter(|e| e["stream"] == "phobos.download").map(|e| e["data"].clone()).collect();
    assert_eq!(steps, [json!({"done": 3, "total": 6}), json!({"done": 6, "total": 6})]);
    assert_eq!(m.stop().await, exit::OK);
}

// B4, B66. Мутации: не сверять сумму (`ready`); качать повреждённый без кнопки; у `damaged` нет кода → красный.
#[tokio::test]
async fn phobos_b4_wrong_sum_is_damaged_until_the_button() {
    let mut h = Stand::new("b4").await;
    h.data(None);
    let file = h.put("wg-obfuscator-9.9", "подменён");
    let fetch = h.fetch(&[0]);
    let mut done = h.finished();
    h.tunnels(&[tunnel(MINE, true)]);
    let m = h.started(pin()).await;
    let state = h.state().await;
    assert_eq!((state["engine"]["state"].as_str(), state["tunnels"][0]["state"].as_str()), (Some("damaged"), Some("no_engine")), "{state}");
    assert_eq!(state["engine"]["reasonCode"], "phobos.engine_damaged", "{state}");
    h.changed();
    h.quiet(&fetch, "damaged", 0).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "подменён");
    assert_eq!(h.rig.call("POST", api::DOWNLOAD_PATH, "").await.0, 202);
    finish(&mut done).await;
    assert_eq!(h.engine().await["state"], "ready");
    assert_eq!(m.stop().await, exit::OK);
}

// B7, B66, B68. Мутации: прежний движок не признан (`missing`); убрать его до сверки нового; код причины не
// из кода загрузчика; не назвать версию, на которой работают → красный.
#[tokio::test]
async fn phobos_b7_old_version_stays_while_the_new_one_fails() {
    let mut h = Stand::new("b7").await;
    h.data(Some(OLD));
    let _fetch = h.fetch(&[11]);
    let before = h.owned();
    let mut done = h.finished();
    let m = h.started(pin()).await;
    finish(&mut done).await;
    let state = h.engine().await;
    assert_eq!(state["state"], "outdated", "{state}");
    assert!(state["reason"].as_str().unwrap().starts_with("сумма не сошлась"), "{state}");
    assert_eq!((state["reasonCode"].as_str(), state["activeVersion"].as_str()), (Some("phobos.hash_mismatch"), Some("1.0")), "{state}");
    assert_eq!(h.owned(), before);
    assert_eq!(h.files(), ["wg-obfuscator-1.0"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B7, B4: прежний файл не тот — повреждён, сам не качается. Мутация: не сверять прежний → красный.
#[tokio::test]
async fn phobos_b4_spoiled_old_version_is_damaged() {
    let mut h = Stand::new("b4old").await;
    h.data(Some("подменён"));
    let fetch = h.fetch(&[0]);
    let m = h.started(pin()).await;
    assert_eq!(h.engine().await["state"], "damaged");
    assert_eq!(fetch.calls(), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B8, B68. Мутации: не удалять прежний файл и его `.part`; `owned` остался прежним; `activeVersion` после смены
// не убран → красный.
#[tokio::test]
async fn phobos_b8_new_version_replaces_the_old_file() {
    let mut h = Stand::new("b8").await;
    h.data(Some(OLD));
    h.put("wg-obfuscator-1.0.0123456789abcdef.part", "обрывок");
    let _fetch = h.fetch(&[0]);
    let mut done = h.finished();
    let m = h.started(pin()).await;
    finish(&mut done).await;
    assert_eq!(h.files(), ["wg-obfuscator-9.9"]);
    assert_eq!(h.owned()["version"], "9.9");
    assert_eq!(h.engine().await, json!({"version": "9.9", "state": "ready"}));
    assert_eq!(m.stop().await, exit::OK);
}

// B3. Мутации: не качать на `tunnel.changed`; качать и выключенному; качать чужому туннелю → красный.
#[tokio::test]
async fn phobos_b3_changed_enabled_tunnel_asks_once_more() {
    let mut h = Stand::new("b3").await;
    h.data(None);
    let fetch = h.fetch(&[10]);
    let mut done = h.finished();
    h.tunnels(&[tunnel(MINE, false), tunnel("t-bbbbbb", true)]);
    let m = h.started(pin()).await;
    finish(&mut done).await;
    h.changed();
    h.rig.fake.emit(CoreEvent::TunnelChanged { id: "t-bbbbbb".parse().unwrap() });
    h.quiet(&fetch, "missing", 1).await;
    h.tunnels(&[tunnel(MINE, true)]);
    h.changed();
    finish(&mut done).await;
    assert_eq!(fetch.calls().len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B5. Мутации: повтор на любое событие; повтор на `clock.set` после отказа не по сертификату → красный.
#[tokio::test]
async fn phobos_b5_certificate_refusal_waits_for_the_clock() {
    let mut h = Stand::new("b5").await;
    h.data(None);
    let fetch = h.fetch(&[14, 10]);
    let mut done = h.finished();
    let m = h.started(pin()).await;
    finish(&mut done).await;
    assert_eq!(h.engine().await["reasonCode"], "phobos.download_cert");
    h.changed();
    h.rig.fake.emit(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
    h.rig.fake.emit(CoreEvent::TunnelDeleted { id: MINE.parse().unwrap() });
    h.quiet(&fetch, "missing", 1).await;
    h.rig.fake.emit(CoreEvent::ClockSet {});
    finish(&mut done).await;
    assert_eq!(fetch.calls().len(), 2);
    h.rig.fake.emit(CoreEvent::ClockSet {});
    h.quiet(&fetch, "missing", 2).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B5, B9: сверка часов во время загрузки не теряется; кнопка во время загрузки — 409.
// Мутации: не считать `clock` во время загрузки; кнопка заказывает вторую → красный.
#[tokio::test]
async fn phobos_b5_clock_set_during_the_download_is_not_lost() {
    let mut h = Stand::new("b5mid").await;
    h.data(None);
    let (release, held) = std_mpsc::channel::<()>();
    let fetch = FetchServer::install_replies(&mut h.rig, move |req| {
        held.recv().unwrap();
        reply(req, 14)
    });
    let mut done = h.finished();
    let m = h.started(pin()).await;
    assert_eq!(h.engine().await["state"], "downloading");
    let (status, body) = h.rig.call("POST", api::DOWNLOAD_PATH, "").await;
    assert_eq!((status, body["code"].as_str()), (409, Some("phobos.busy")), "{body}");
    h.rig.fake.emit(CoreEvent::ClockSet {});
    h.heard().await;
    release.send(()).unwrap();
    finish(&mut done).await;
    release.send(()).unwrap();
    finish(&mut done).await;
    assert_eq!(fetch.calls().len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B10, B66. Мутации: срок не ставить (тест не кончится); убрать `.part` после отказа; код сети вместо срока
// → красный.
#[tokio::test]
async fn phobos_b10_overdue_download_is_cut_and_keeps_the_part() {
    let mut h = Stand::new("b10").await;
    h.data(None);
    let part = h.dir.join("wg-obfuscator-9.9.0123456789abcdef.part");
    let script = h.rig.d.script("slow", &format!("cat >/dev/null; printf x > '{}'; exec sleep 1000", part.display()));
    h.rig.env.insert(awgm_proto::env::FETCH, script.to_string_lossy().into_owned());
    let mut done = h.finished();
    let cfg = Cfg { dir: h.dir.clone(), pin: pin(), bound: Duration::from_secs(2) };
    let m = h.rig.started(move |get, stop| run(cfg, get, stop)).await;
    finish(&mut done).await;
    let state = h.engine().await;
    assert_eq!((state["state"].as_str(), state["reason"].as_str()), (Some("missing"), Some("загрузка не уложилась в срок")));
    assert_eq!(state["reasonCode"], "phobos.download_timeout");
    assert!(part.exists());
    assert_eq!(m.stop().await, exit::OK);
}

// B67, B68: открывший страницу посреди загрузки видит ход и версию, на которой пока работают. Мутации: ход не
// писать в состояние; `activeVersion` на время загрузки стирать → красный.
#[tokio::test]
async fn phobos_b67_state_shows_the_running_download() {
    let mut h = Stand::new("b67").await;
    h.data(Some(OLD));
    let script = h.rig.d.script("half", "cat >/dev/null; echo 'download 3 6'; exec sleep 1000");
    h.rig.env.insert(awgm_proto::env::FETCH, script.to_string_lossy().into_owned());
    let mut step = h.rig.hits_where("POST", "/events", |r| r.body["stream"] == "phobos.download");
    let m = h.started(pin()).await;
    within("ход загрузки", step.recv()).await.unwrap();
    let want = json!({"version": "9.9", "state": "downloading", "progress": {"done": 3, "total": 6}, "activeVersion": "1.0"});
    assert_eq!(h.engine().await, want);
    assert_eq!(m.stop().await, exit::OK);
}

// B60. Мутация: не стирать → красный.
#[tokio::test]
async fn phobos_b60_params_of_a_missing_tunnel_are_erased_at_start() {
    let h = Stand::new("b60").await;
    h.write_data(json!({MINE: {"key": "а"}, "t-bbbbbb": {"key": "б"}}), json!({}));
    h.tunnels(&[tunnel(MINE, false)]);
    let m = h.started(pin()).await;
    assert_eq!((h.saved(MINE), h.saved("t-bbbbbb")), (json!({"key": "а"}), Value::Null));
    assert_eq!(m.stop().await, exit::OK);
}

// B60. Мутация: отказ ядра принять за пустой список → параметры стёрты: красный.
#[tokio::test]
async fn phobos_b60_unread_list_erases_nothing() {
    let h = Stand::new("b60no").await;
    h.data(None);
    h.rig.fake.rule("GET", "/tunnels", 500, json!({"code": "internal", "message": "нет"}));
    assert_eq!(ended(h.rig.spawn(routed(&h.dir)).task).await, exit::CORE_GONE);
    assert_eq!(h.saved(MINE)["key"], "секрет");
}

// B63. Мутации: не удалять `.part`; отсутствие каталога — отказ; отказ удаления молчит → красный.
#[tokio::test]
async fn phobos_b63_uninstall_removes_the_engine_dir() {
    let h = Stand::new("b63").await;
    h.put("wg-obfuscator-9.9", NEW);
    h.put("wg-obfuscator-9.9.0123456789abcdef.part", "обрывок");
    assert_eq!(uninstall::run(&h.dir).await, exit::OK);
    assert!(!h.dir.exists());
    assert_eq!(uninstall::run(&h.dir).await, exit::OK);
    std::fs::write(&h.dir, "не каталог").unwrap();
    awgm_proto::log::take_lines();
    assert_eq!(uninstall::run(&h.dir).await, 1);
    assert!(awgm_devkit::rig::has_error(&awgm_proto::log::take_lines(), &["engine"]));
}

fn routed(dir: &Path) -> impl Fn(awgm_devkit::rig::Vars, awgm_devkit::rig::Stop) -> std::pin::Pin<Box<dyn Future<Output = u8> + Send>> {
    let dir = dir.to_owned();
    move |get, stop| Box::pin(run(Cfg { dir: dir.clone(), pin: pin(), bound: Duration::from_secs(60) }, get, stop))
}

// B59: каркас подключён, `ready` без загрузки. Мутация: `life` без `start::ready` → красный.
#[tokio::test]
async fn phobos_b59_is_wired() {
    let d = awgm_devkit::TmpDir::new("phobos-engine-none");
    wired(async || Rig::new("wired", NAME).await, routed(&d.join("engine")), api::STATE_PATH).await;
}

// Мутация: `api::router` без `routes::same_version` → красный.
#[tokio::test]
async fn phobos_refuses_a_foreign_core() {
    let h = Stand::new("foreign").await;
    let m = h.started(pin()).await;
    foreign_core(&h.rig, m, api::STATE_PATH, &[("POST", api::DOWNLOAD_PATH, "")]).await;
}

// Мутация: продолжать старт при отказе загрузки файла данных → красный.
#[tokio::test]
async fn phobos_corrupt_data_exits_78_untouched() {
    let h = Stand::new("data").await;
    let cases = [(r#"{"schema":1,"tunnels":"#, "строка 1"), (r#"{"schema":2,"tunnels":{},"owned":{}}"#, "schema 2")];
    refuses_bad_data(&h.rig, routed(&h.dir), &cases).await;
}

// Мутации: другой ключ ресурса или потока; лишнее право; исполнитель в манифесте → красный.
#[test]
fn phobos_manifest_is_valid_and_matches_code() {
    let m = manifest(include_bytes!("../../manifest.json"), NAME, env!("CARGO_PKG_NAME"));
    assert_eq!(m.resources, [engine::RESOURCE]);
    assert_eq!(m.capabilities, [Capability::TunnelsRead, Capability::TunnelsWrite]);
    assert_eq!(m.schema, data::SCHEMA);
    assert!(m.executors.is_empty());
}
