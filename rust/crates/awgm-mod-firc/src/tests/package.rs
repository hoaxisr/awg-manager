//! Установка и обновление пакета из панели (B31, B32, B33): подставные `opkg` и `awgm-fetch`.

use super::*;
use crate::test_opkg::{IPK_DIR, calls, end, fake_opkg, hook, installs, left_running, offer};
use std::io::Write;
use std::sync::Mutex;

const INSTALL: &str = "/api/m/firc/install";
const UPGRADE: &str = "/api/m/firc/upgrade";
const NEW: &str = "0.11.1-1";
const LOOKUP: [&str; 3] = ["opkg update", "opkg info firc", "awgm-fetch file"];

/// Роутер с фидом, в котором [`NEW`].
struct P {
    h: H,
    holder: Arc<Mutex<Option<String>>>,
    proc: PathBuf,
}

/// Место, где скрипт подал знак и ждёт.
struct Gate {
    armed: Option<fs::File>,
    release: fs::File,
}

impl Gate {
    async fn armed(&mut self) {
        assert_eq!(awgm_devkit::pipe_line(self.armed.take().unwrap()).await, "x");
    }

    fn open(&mut self) {
        self.release.write_all(b"\n").unwrap();
    }
}

impl P {
    /// Пакета нет: файлы `fircd` появляются с ним.
    async fn absent(name: &str, holder: Option<&str>) -> P {
        let mut h = H::new(name).await;
        fake_opkg(&h.rig.d);
        offer(&h.rig.d, NEW);
        fs::create_dir_all(h.root.join("opt/etc/firc")).unwrap();
        fs::write(h.root.join("opt/etc/firc/firc.conf"), "").unwrap();
        let (_, _, proc) = install_default_scripts(&h);
        fs::rename(h.root.join("opt/bin/fircd"), h.rig.d.join("fircd")).unwrap();
        h.rig.env.insert(awgm_proto::env::FETCH, h.rig.d.join("awgm-fetch").to_string_lossy().into_owned());
        let holder = Arc::new(Mutex::new(holder.map(str::to_owned)));
        exclusive_rules(&h.rig.fake, Arc::clone(&holder), None);
        let p = P { h, holder, proc };
        // Метка — до пакета, иначе его `postinst` запустил бы службу.
        p.hook("install", &format!("[ -e \"$D/root/opt/etc/firc/disabled\" ] || exit 77; {}", p.puts()));
        p
    }

    /// Стоит 0.11.0-1.
    async fn installed(name: &str, owner: &str, holder: Option<&str>) -> P {
        let p = P::absent(name, holder).await;
        fs::rename(p.h.rig.d.join("fircd"), p.h.root.join("opt/bin/fircd")).unwrap();
        fs::copy(p.h.root.join("opt/bin/fircd"), p.h.rig.d.join("fircd")).unwrap();
        write_control(&p.h.root, "0.11.0-1");
        write_owner(&p.h.rig.data(), owner);
        p
    }

    fn puts(&self) -> String {
        format!("{}; cp \"$D/fircd\" \"$D/root/opt/bin/fircd.new\"; mv \"$D/root/opt/bin/fircd.new\" \"$D/root/opt/bin/fircd\"", installs(NEW))
    }

    fn hook(&self, step: &str, body: &str) {
        hook(&self.h.rig.d, step, body);
    }

    /// Ворота перед `body`; `$D` в нём — каталог теста.
    fn gate(&self, name: &str) -> (String, Gate) {
        let (armed, a) = self.h.rig.d.pipe(&format!("{name}.armed"));
        let (release, r) = self.h.rig.d.pipe(&format!("{name}.release"));
        (format!("echo x > '{}'; read _ < '{}'", armed.display(), release.display()), Gate { armed: Some(a), release: r })
    }

    async fn post(&self, path: &str) -> (u16, Value) {
        self.h.call_at("POST", path, Some(VERSION), "").await
    }

    async fn refused(&self, path: &str, status: u16, code: &str) -> Value {
        let (st, v) = self.post(path).await;
        assert_eq!((st, v["code"].as_str()), (status, Some(code)), "{path}: {v}");
        assert!(!v.to_string().contains("http"), "адрес в ответе: {v}");
        v
    }

    /// Запрос, который идёт, пока тест занят другим.
    fn sent(&self, path: &'static str) -> tokio::task::JoinHandle<(u16, Value)> {
        let sock = self.h.rig.sock();
        tokio::spawn(async move {
            awgm_devkit::rig::send(sock, "POST", path, &[(HEADER_CORE_VERSION, VERSION)], "").await.unwrap()
        })
    }

    async fn status(&self) -> Value {
        self.h.status().await.1
    }

    /// Статус, когда идущая операция кончилась: перечитан по событию, как это делает панель.
    async fn settled(&self, end: impl FnOnce()) -> Value {
        let mut events = self.h.rig.hits("POST", "/events");
        end();
        awgm_devkit::within("конец операции", async {
            loop {
                let v = self.status().await;
                if v["op"]["busy"] == false {
                    return v;
                }
                events.recv().await.unwrap();
            }
        })
        .await
    }

    fn calls(&self) -> Vec<String> {
        calls(&self.h.rig.d)
    }

    fn whole(&self) -> Vec<String> {
        let install = format!("opkg install {}", self.h.rig.d.join(IPK_DIR).join("firc.ipk").display());
        LOOKUP.map(str::to_owned).into_iter().chain([install]).collect()
    }

    /// Запуски и остановки `fircd` по порядку, без pid.
    fn steps(&self) -> Vec<String> {
        let text = fs::read_to_string(&self.proc).unwrap_or_default();
        text.lines().map(|l| l.split(' ').next().unwrap().to_owned()).collect()
    }

    fn flag(&self) -> bool {
        self.h.root.join("opt/etc/firc/disabled").exists()
    }
}

fn is(v: &Value, version: &str, owner: &str, running: bool) {
    assert_eq!((v["version"].as_str(), v["owner"].as_str(), v["running"].as_bool()), (Some(version), Some(owner), Some(running)), "{v}");
}

// B31, B32, B33: установка — скачать, поставить метку, поставить пакет, взять FIRC и включить. Замок держится
// и пока идёт `opkg`, и пока запускается `fircd`.
#[tokio::test]
async fn b31_install_takes_and_starts_firc_under_one_lock() {
    let p = P::absent("pkg-install", None).await;
    let (opkg_waits, mut opkg) = p.gate("opkg");
    let (fircd_waits, mut fircd) = p.gate("fircd");
    p.hook("install", &format!("[ -e \"$D/root/opt/etc/firc/disabled\" ] || exit 77; {opkg_waits}; {}", p.puts()));
    let real = p.h.rig.d.join("fircd");
    let moved = p.h.rig.d.join("fircd.real");
    fs::rename(&real, &moved).unwrap();
    p.h.rig.d.script("fircd", &format!("{fircd_waits}; exec '{}' \"$@\"", moved.display()));
    let m = p.h.started().await;
    let answer = p.sent(INSTALL);
    let busy = json!({"busy": true, "action": "install"});
    opkg.armed().await;
    assert!(p.h.wait_for_publish("op_started").await);
    assert_eq!(p.status().await["op"], busy);
    p.refused(UPGRADE, 409, "firc.busy").await;
    opkg.open();
    fircd.armed().await;
    let v = p.status().await;
    is(&v, NEW, "awgm", false);
    assert_eq!(v["op"], busy);
    p.refused("/api/m/firc/restart", 409, "firc.busy").await;
    fircd.open();
    assert_eq!(answer.await.unwrap(), (204, Value::Null));

    let v = p.status().await;
    is(&v, NEW, "awgm", true);
    assert_eq!((&v["state"], &v["op"]), (&json!("ready"), &json!({"busy": false})));
    assert_eq!((p.calls(), p.steps(), p.flag()), (p.whole(), vec!["start".to_owned()], true));
    assert_eq!(p.holder.lock().unwrap().as_deref(), Some("firc"));
    assert!(p.h.wait_for_publish("install").await);
    let raw: Value = serde_json::from_slice(&fs::read(p.h.rig.data()).unwrap()).unwrap();
    assert_eq!(raw, json!({"schema": 1, "owner": "awgm"}));
    // Второй раз ставить нечего.
    p.refused(INSTALL, 409, "firc.package_failed").await;
    assert_eq!(p.calls().len(), 4);
    assert_eq!(m.stop().await, exit::OK);
}

// B31: отказ загрузки ничего не меняет; `opkg` не поставил — тоже, а поставил не то — пакет у AWGM
// выключен. Адреса из вывода в ответ не идут.
#[tokio::test]
async fn b31_failed_install_leaves_no_half_state() {
    let p = P::absent("pkg-inst-fail", None).await;
    let m = p.h.started().await;
    p.hook("fetch", "echo 'https://repo.example/x: причина' >&2; exit 10");
    p.refused(INSTALL, 502, "firc.package_failed").await;
    assert_eq!(p.calls(), LOOKUP);
    assert!(!p.flag() && !p.h.rig.data().exists());

    p.hook("fetch", "cp \"$D/source.ipk\" \"$out\"");
    p.hook("install", "echo 'http://repo.example/x: причина' >&2; exit 1");
    let v = p.refused(INSTALL, 502, "firc.package_failed").await;
    assert!(v["message"].as_str().unwrap().contains("причина"), "{v}");
    let status = p.status().await;
    assert_eq!((&status["state"], &status["owner"]), (&json!("absent"), &json!("user")));
    assert_eq!((&status["lastError"], &status["op"]["error"]), (&v["message"], &v["message"]));
    assert!(!p.flag());

    p.hook("install", &format!("{}; exit 1", p.puts()));
    p.refused(INSTALL, 502, "firc.package_failed").await;
    is(&p.status().await, NEW, "awgm", false);
    assert!(p.flag() && p.steps().is_empty());
    assert_eq!(*p.holder.lock().unwrap(), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B31: до готового ipk работающий `fircd` не тронут; `opkg` работает при остановленном; после отказа
// прежний запущен снова, после удачи — новый.
#[tokio::test]
async fn b31_upgrade_stops_fircd_only_for_opkg() {
    let p = P::installed("pkg-upgrade", "awgm", Some("firc")).await;
    let m = p.h.started().await;
    let log = p.proc.display();
    p.hook("fetch", &format!("! grep -q term '{log}' || exit 1; exit 10"));
    let v = p.refused(UPGRADE, 502, "firc.package_failed").await;
    assert!(v["message"].as_str().unwrap().contains("код 10"), "{v}");
    assert_eq!((p.steps(), p.calls()), (vec!["start".to_owned()], LOOKUP.map(str::to_owned).to_vec()));
    is(&p.status().await, "0.11.0-1", "awgm", true);

    p.hook("fetch", &format!("! grep -q term '{log}' || exit 1; cp \"$D/source.ipk\" \"$out\""));
    p.hook("install", &format!("grep -q term '{log}' || echo рано >&2; echo 'http://repo.example/x: причина' >&2; exit 1"));
    let v = p.refused(UPGRADE, 502, "firc.package_failed").await;
    assert!(v["message"].as_str().unwrap().contains("причина") && !v.to_string().contains("рано"), "{v}");
    assert_eq!(p.steps(), ["start", "term", "start"]);
    let status = p.status().await;
    is(&status, "0.11.0-1", "awgm", true);
    assert_eq!(status["lastError"], v["message"]);

    p.hook("fetch", "cp \"$D/source.ipk\" \"$out\"");
    p.hook("install", &p.puts());
    assert_eq!(p.post(UPGRADE).await, (204, Value::Null));
    assert_eq!(p.steps(), ["start", "term", "start", "term", "start"]);
    let v = p.status().await;
    is(&v, NEW, "awgm", true);
    assert_eq!((v.get("lastError"), &v["op"]), (None, &json!({"busy": false})));
    assert!(p.flag() && p.h.wait_for_publish("upgrade").await);
    // Новее в фиде нет: ответ спросившему, не отказ операции.
    p.refused(UPGRADE, 409, "firc.up_to_date").await;
    let v = p.status().await;
    assert_eq!((v.get("lastError"), &v["op"]), (None, &json!({"busy": false})));
    assert_eq!(p.steps().len(), 5);
    assert_eq!(m.stop().await, exit::OK);
}

// B32, ADR-0025: чужое не обновляется, второй движок не включается; отказ — до команд.
#[tokio::test]
async fn b32_package_refusals_come_before_commands() {
    let p = P::installed("pkg-user", "user", None).await;
    let m = p.h.started().await;
    p.refused(UPGRADE, 409, "firc.owner_user").await;
    p.refused(INSTALL, 409, "firc.package_failed").await;
    assert!(p.calls().is_empty() && !p.flag());
    assert_eq!(m.stop().await, exit::OK);

    let p = P::absent("pkg-shoes", Some("shoes")).await;
    let m = p.h.started().await;
    p.refused(UPGRADE, 409, "firc.not_ready").await;
    let v = p.refused(INSTALL, 409, "conflict").await;
    assert_eq!(v["details"]["holder"], "shoes", "{v}");
    assert!(p.calls().is_empty() && !p.flag() && !p.h.rig.data().exists());
    assert_eq!(m.stop().await, exit::OK);
}

// B32, ADR-0025: выключенный FIRC обновляется при работающем shoes и остаётся выключенным.
#[tokio::test]
async fn b32_upgrade_beside_another_engine_does_not_start_firc() {
    let p = P::installed("pkg-off", "awgm", Some("shoes")).await;
    let m = p.h.started().await;
    assert_eq!(p.post(UPGRADE).await, (204, Value::Null));
    is(&p.status().await, NEW, "awgm", false);
    assert!(p.steps().is_empty() && p.flag());
    assert_eq!(p.holder.lock().unwrap().as_deref(), Some("shoes"));
    assert_eq!(m.stop().await, exit::OK);
}

// B31, B40: `opkg` пережил прежний модуль: этот готов сразу, но `fircd` не запускает и операций не
// начинает, пока тот не закончит; потом приводит систему сам.
#[tokio::test]
async fn b31_start_waits_for_opkg_left_by_previous_module() {
    for (action, data) in [
        ("upgrade", json!({"schema": 1, "owner": "awgm"})),
        ("install", json!({"schema": 1, "owner": "user", "pending": "install", "pending_disabled": false})),
    ] {
        let p = P::installed("pkg-left", "awgm", Some("firc")).await;
        fs::write(p.h.rig.data(), data.to_string()).unwrap();
        let opkg = left_running(&p.h.rig.d);
        let m = p.h.started().await;
        let v = p.status().await;
        assert_eq!((&v["running"], &v["op"]), (&json!(false), &json!({"busy": true, "action": action})));
        for path in ["/api/m/firc/enable", INSTALL, UPGRADE] {
            p.refused(path, 409, "firc.busy").await;
        }
        assert!(p.steps().is_empty() && p.calls().is_empty());
        let v = p.settled(|| end(opkg)).await;
        is(&v, "0.11.0-1", "awgm", true);
        assert_eq!(v["op"], json!({"busy": false}));
        assert!(p.flag() && !p.h.rig.d.join(IPK_DIR).join("firc.ipk").exists());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B31, B7: модуль остановлен посреди `opkg install` — выходит, не дожидаясь его и не запуская `fircd`;
// следующий запуск узнаёт итог.
#[tokio::test]
async fn b31_stop_during_opkg_leaves_it_to_next_start() {
    let p = P::absent("pkg-stop", None).await;
    let (waits, mut opkg) = p.gate("opkg");
    p.hook("install", &format!("{waits}; {}", p.puts()));
    let m = p.h.started().await;
    let answer = p.sent(INSTALL);
    opkg.armed().await;
    assert_eq!(m.stop().await, exit::OK);
    let (st, v) = answer.await.unwrap();
    assert_eq!((st, v["code"].as_str()), (503, Some("unavailable")), "{v}");
    let m = p.h.started().await;
    assert_eq!(p.status().await["op"], json!({"busy": true, "action": "install"}));
    let v = p.settled(|| opkg.open()).await;
    is(&v, NEW, "awgm", false);
    assert_eq!(v.get("lastError"), None, "{v}");
    assert!(p.flag() && p.steps().is_empty());
    assert_eq!(m.stop().await, exit::OK);
}

// B31, B40: прерванная установка не удалась — после конца `opkg` это видно и в операции, и в статусе.
#[tokio::test]
async fn b31_failed_install_of_previous_module_is_reported() {
    let p = P::absent("pkg-left-none", None).await;
    fs::write(p.h.rig.data(), json!({"schema": 1, "owner": "user", "pending": "install"}).to_string()).unwrap();
    let opkg = left_running(&p.h.rig.d);
    let m = p.h.started().await;
    let v = p.settled(|| end(opkg)).await;
    assert_eq!((&v["owner"], &v["op"]["busy"], &v["op"]["error"]), (&json!("user"), &json!(false), &v["lastError"]));
    assert!(v["lastError"].as_str().unwrap().contains("пакет не поставлен — повторите"), "{v}");
    assert_eq!(p.post(INSTALL).await, (204, Value::Null));
    assert_eq!(m.stop().await, exit::OK);
}
