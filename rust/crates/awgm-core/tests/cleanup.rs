//! `awgm-core cleanup` целиком (B26, Q4): настоящий бинарь, фейк RCI devkit, `--sys-root` и
//! `--data-dir` в каталоге теста.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use awgm_devkit::{FakeNdms, KN1810, Reply, TmpDir, exit_within};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::task::spawn_blocking;

/// Срок-предохранитель: зависание — провал, а не вечный тест.
const WAIT: Duration = Duration::from_secs(120);
const HOOK_DIRS: [&str; 4] = ["ifcreated.d", "ifdestroyed.d", "iflayerchanged.d", "ifipchanged.d"];
/// Хук удаления, которому нечего снимать.
const NONE: &str = "exit 0";

fn write(p: PathBuf, text: &str) -> PathBuf {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, text).unwrap();
    p
}

/// Исполняемый файл пишет `install`: дескриптор записи этого процесса попал бы в чужой `fork`
/// параллельного теста и дал бы ETXTBSY при запуске.
fn install(from: &Path, to: &Path) {
    assert!(Command::new("install").arg("-m755").arg(from).arg(to).status().unwrap().success());
}

fn is_save(v: &Value) -> bool {
    *v == json!({"system": {"configuration": {"save": {}}}})
}

struct Cx {
    t: TmpDir,
    f: Arc<FakeNdms>,
    bin: PathBuf,
}

impl Cx {
    async fn new(name: &str) -> Cx {
        let t = TmpDir::new(name);
        for d in ["root/sys/class/net", "root/var/run", "data"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        let f = Arc::new(FakeNdms::start(KN1810).await);
        ndm_bus(&t.join("root/var/run/ndm.event.socket"), f.clone());
        Cx { t, f, bin: env!("CARGO_BIN_EXE_awgm-core").into() }
    }

    fn mods(&self) -> PathBuf {
        self.t.join("root/opt/lib/awg-manager/modules")
    }

    fn has(&self, p: &str) -> bool {
        self.t.join(p).symlink_metadata().is_ok()
    }

    fn text(&self, p: &str) -> String {
        std::fs::read_to_string(self.t.join(p)).unwrap_or_default()
    }

    /// Модуль-скрипт версии `ver`: с `uninstall` — `hook`, иначе — строка в `<t>/runs`, pid в
    /// `<t>/pid`, `up` в stderr и сон. `edit` правит манифест; `$D` скрипта — каталог теста.
    fn put(&self, name: &str, ver: &str, hook: &str, edit: impl FnOnce(&mut Value)) {
        let v = self.mods().join(name).join(ver);
        let mut m = json!({
            "name": name, "version": ver, "title": {"ru": "П", "en": "H"}, "description": {"ru": "", "en": ""},
            "bin": "run.sh", "executors": [], "requires": {"modules": [], "kmod": false},
            "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
        });
        edit(&mut m);
        write(v.join("manifest.json"), &m.to_string());
        let src = write(v.join("run.src"), &format!(
            "#!/bin/sh\nD='{}'\nif [ \"$1\" = uninstall ]; then\n{hook}\nexit\nfi\necho {name} >> \"$D/runs\"\necho $$ > \"$D/pid\"\necho up >&2\nexec sleep 1000\n",
            self.t.display()
        ));
        install(&src, &v.join("run.sh"));
        symlink(ver, self.mods().join(name).join("current")).unwrap();
    }

    /// Интерфейс NDMS и файл хука NDM с меткой модуля.
    fn traces(&self, name: &str, iface: &str) -> String {
        self.f.set_iface(iface, json!({"description": format!("[awgm:{name}/s1]")}));
        let file = format!("root/opt/etc/ndm/netfilter.d/50-awgm-{name}-x.sh");
        write(self.t.join(&file), "#!/bin/sh");
        file
    }

    fn core_json(&self, v: Value) {
        write(self.t.join("data/core.json"), &v.to_string());
    }

    /// Права групп на диске.
    fn rights(&self) -> Value {
        serde_json::from_str::<Value>(&self.text("data/core.json")).unwrap()["exclusive"].clone()
    }

    /// Команды POST по порядку, батчи развёрнуты.
    fn posts(&self) -> Vec<Value> {
        let one = |v| match v {
            Value::Array(a) => a,
            v => vec![v],
        };
        self.f.posts().into_iter().flat_map(one).collect()
    }

    fn removals(&self, iface: &str) -> usize {
        self.posts().iter().filter(|p| **p == json!({"interface": {iface: {"no": true}}})).count()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.bin);
        c.args(args).args(["--rci", &self.f.addr().to_string(), "--data-dir"]).arg(self.t.join("data")).arg("--sys-root").arg(self.t.join("root"));
        c
    }

    /// Код выхода и журнал. Процесс ждёт отдельный поток: фейк RCI отвечает из этого.
    async fn cleanup(&self) -> (Option<i32>, String) {
        let log = self.t.join("cleanup.log");
        let child = self.command(&["cleanup"]).stderr(File::create(&log).unwrap()).spawn().unwrap();
        let code = spawn_blocking(move || exit_within(child, WAIT)).await.unwrap().code();
        (code, std::fs::read_to_string(log).unwrap())
    }

    /// Ни одного скрипта хуков ядра.
    fn no_scripts(&self) -> bool {
        !HOOK_DIRS.iter().any(|d| self.has(&format!("root/opt/etc/ndm/{d}/50-awgm-core.sh")))
    }

    /// `serve` до строки журнала `line`; возврат — адрес HTTP.
    async fn serve(&self, line: &'static str) -> (Core, String) {
        let mut child = self.command(&["serve", "--listen", "127.0.0.1:0"]).stderr(Stdio::piped()).spawn().unwrap();
        let err = child.stderr.take().unwrap();
        let core = Core(child);
        let addr = spawn_blocking(move || {
            let mut lines = BufReader::new(err).lines();
            let mut addr = String::new();
            for l in &mut lines {
                let l = l.unwrap();
                if let Some(a) = l.strip_prefix("I HTTP: ") {
                    addr = a.to_owned();
                }
                if l == line {
                    // Труба дочитывается до конца: иначе ядро получило бы EPIPE.
                    std::thread::spawn(move || lines.for_each(drop));
                    return addr;
                }
            }
            panic!("нет строки {line:?}");
        });
        (core, addr.await.unwrap())
    }
}

struct Core(Child);

impl Drop for Core {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Шина ndm: на каждое сохранение, принятое фейком, — `ConfigurationSaved` (кадр — из
/// `rci_bus_leaf_event_parsed`), время заведомо позже запроса.
fn ndm_bus(path: &Path, f: Arc<FakeNdms>) {
    const SAVED: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x01\x00\x00\x00\x05event\x00\x00\x00\x00\
        \x40\x00\x00\x00\x05class\x00\x00\x00\x1fEvent::Type::ConfigurationSaved\
        \x40\x00\x00\x00\x0araise_time\x00\x00\x00\x0d999999999.000\xc0";
    let l = tokio::net::UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            let f = f.clone();
            tokio::spawn(async move {
                let saves = |r: &[awgm_devkit::Req]| r.iter().filter(|r| is_save(&r.body)).count();
                let mut n = saves(&f.requests());
                loop {
                    n += 1;
                    f.wait_reqs(|r| saves(r) >= n).await;
                    if c.write_all(SAVED).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
}

// B26, Q4. Мутации: остановиться на первом отказе → `bb` или `aa` не тронут; порядок по имени → `aa`
// раньше зависимого; установщик с каталогом выпуска → `awgm-fetch` запущен; не удалять каталог или
// скрипты хуков — красный.
#[tokio::test]
async fn cleanup_removes_modules_keeps_settings_b26() {
    let mut x = Cx::new("clean").await;
    // Помощник ищется рядом с бинарём ядра.
    let bin = x.t.join("awgm-core");
    install(&x.bin, &bin);
    x.bin = bin;
    let src = write(x.t.join("fetch.src"), &format!("#!/bin/sh\necho x >> '{}/fetched'\nexit 10\n", x.t.display()));
    install(&src, &x.t.join("awgm-fetch"));

    x.put("aa", "0.9", "echo aa >> \"$D/hooks\"; echo 'E не снялось' >&2; exit 1", |m| m["exclusive"] = json!({"group": "routing", "locks": []}));
    x.put("bb", awgm_proto::VERSION, "echo bb >> \"$D/hooks\"", |m| {
        m["exclusive"] = json!({"group": "dns", "locks": []});
        m["requires"]["modules"] = json!(["aa"]);
    });
    let ar = json!({"url": "https://127.0.0.1:1/a", "size": 1, "unpackedSize": 1, "sha256": "0".repeat(64)});
    let text = json!({"ru": "А", "en": "A"});
    let catalog = json!({"version": awgm_proto::VERSION, "modules": [
        {"name": "aa", "title": text, "description": text, "requires": [], "archives": {std::env::consts::ARCH: ar}}
    ]});
    write(x.t.join("root/opt/lib/awg-manager/catalog.json"), &catalog.to_string());
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa", "dns": "bb"}}));
    write(x.t.join("data/modules/aa.json"), "{\"a\":1}");
    write(x.t.join("root/opt/etc/ndm/netfilter.d/50-other.sh"), "x");
    let files = [x.traces("aa", "Wireguard8"), x.traces("bb", "Wireguard9")];
    x.f.rule(r#""Wireguard9":{"no":true}"#, Reply::Status("занят"));

    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(0), "{log}");
    assert_eq!(x.text("hooks"), "bb\naa\n", "{log}");
    assert!(log.lines().any(|l| l.starts_with("E модуль aa: ") && l.contains("не снялось")), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E модуль bb: ") && l.contains("занят")), "{log}");
    assert!(!x.mods().exists() && x.has("root/opt/lib/awg-manager/catalog.json"));
    assert_eq!(x.text("data/modules/aa.json"), "{\"a\":1}");
    assert_eq!(x.rights(), Value::Null);
    assert!(x.removals("Wireguard8") == 1 && x.removals("Wireguard9") >= 1, "{:?}", x.posts());
    assert!(x.posts().last().is_some_and(is_save), "{:?}", x.posts());
    assert!(!files.iter().any(|f| x.has(f)) && x.has("root/opt/etc/ndm/netfilter.d/50-other.sh"));
    assert!(x.no_scripts() && !x.has("root/var/run/awgm-core/core.sock"));
    assert!(!x.has("fetched") && !x.has("runs"), "{log}");
}

// Q4. Замок spool у работающего ядра: до него диск только читается. Мутации: замок не берётся;
// `sweep` или `forget_absent` до `facade::start` → красный.
#[tokio::test]
async fn cleanup_refuses_when_core_runs_q4() {
    let x = Cx::new("busy").await;
    let (_core, addr) = x.serve("I ядро готово").await;
    let planted = [write(x.mods().join("aa/.new/x"), "x"), write(x.mods().join("bb/1.0/y"), "y")];
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(1), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E ядро работает")), "{log}");
    assert!(planted.iter().all(|p| p.exists()), "{log}");
    assert_eq!(x.rights(), json!({"routing": "aa"}));
    assert!(!x.no_scripts(), "скрипты работающего ядра сняты");
    let api = Command::new(&x.bin).args(["api", "--listen", &addr, "GET", "/api/health"]).output();
    assert!(api.unwrap().stdout.starts_with(b"200\n"));
}

// П14. Хук `aa` идёт дольше `GATEWAY_STABLE` (5 с), и канал NDMS всё это время свободен: запущенные
// туннели успели бы сделать запись NDMS, а модуль `bb`, чья очередь — вторая, — отметиться. Мутации:
// `Boot::Run` → `runs` не пуст; супервизор туннелей в `cleanup` → импорт у фейка — красный.
#[tokio::test]
async fn cleanup_does_not_start_modules_or_tunnels() {
    let x = Cx::new("nostart").await;
    write(x.t.join("root/etc/components.xml"), r#"<components version="5.02.C.2.0-1" model="KN-1810"></components>"#);
    let key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    x.core_json(json!({"schema": 1, "tunnels": {"t-aaaaaa": {
        "name": "tun", "enabled": true, "backend": "nativewg", "defaultRoute": false, "wan": "auto",
        "interface": {"privateKey": key, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
            "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0, "h1": "", "h2": "", "h3": "", "h4": ""}},
        "peer": {"publicKey": key, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}, "createdAt": 1
    }}}));
    x.put("aa", awgm_proto::VERSION, "sleep 7", |_| {});
    x.put("bb", awgm_proto::VERSION, NONE, |_| {});
    x.traces("aa", "Wireguard8");
    // Поднятый WAN: без него супервизор туннель не запускает.
    x.f.rule(r#""name":"PPPoE0""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
    std::fs::create_dir(x.t.join("root/sys/class/net/ppp0")).unwrap();
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.text("runs").as_str()), (Some(0), ""), "{log}");
    let writes: Vec<Value> = x.posts().into_iter().filter(|p| p.get("show").is_none() && !is_save(p)).collect();
    assert_eq!(writes, [json!({"interface": {"Wireguard8": {"no": true}}})], "{log}");
    assert_eq!(serde_json::from_str::<Value>(&x.text("data/core.json")).unwrap()["tunnels"]["t-aaaaaa"]["enabled"], true);
}

// R009. Ядро убито, модуль жив и держит замок: к началу хука его нет; удаление без отказов оставляет
// настройки. Мутации: `Boot::Held` без `oust` → процесс жив во время хука; `Settings::Delete` →
// красный.
#[tokio::test]
async fn cleanup_ousts_survivor() {
    let x = Cx::new("oust").await;
    let state = r#"s=$(sed -n 's/^State:[[:space:]]*\(.\).*/\1/p' "/proc/$(cat "$D/pid")/status" 2>/dev/null)"#;
    let hook = format!("{state}\ncase \"$s\" in ''|Z|X) echo мёртв;; *) echo жив;; esac >> \"$D/hooks\"");
    x.put("aa", awgm_proto::VERSION, &hook, |_| {});
    write(x.t.join("data/modules/aa.json"), "{}");
    let (core, _) = x.serve("I [aa] up").await;
    // SIGKILL: модуль остаётся без ядра.
    drop(core);
    assert!(x.has("root/var/run/awgm-core/mod-aa.lock"));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.text("hooks").as_str(), x.text("runs").as_str()), (Some(0), "мёртв\n", "aa\n"), "{log}");
    assert!(!x.mods().exists() && !x.has("root/var/run/awgm-core/mod-aa.lock") && x.has("data/modules/aa.json"), "{log}");
}

// Каталога нет — и после удаления, прерванного перед сохранением: оно нужно и тогда, когда этот
// запуск ничего не записал. Мутации: `hooks::remove` не зовётся; сохранение не заказано — красный.
#[tokio::test]
async fn cleanup_without_modules_dir_is_ok() {
    let x = Cx::new("empty").await;
    for d in HOOK_DIRS {
        write(x.t.join("root/opt/etc/ndm").join(d).join("50-awgm-core.sh"), "#!/bin/sh");
    }
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(0), "{log}");
    assert!(x.no_scripts());
    assert_eq!(x.posts().iter().filter(|p| is_save(p)).count(), 1, "{log}");
}

// Процесс модуля не снять (замок OFD: номер держателя -1, сигнала нет): модуль не занять, но его
// следы, право и файлы уходят. Мутации: без `unmark` после второго отказа; без `forget` после
// удаления каталога; отказ не печатается → красный.
#[tokio::test]
async fn cleanup_stuck_process_still_clears_module() {
    let x = Cx::new("stuck").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    let file = x.traces("aa", "Wireguard8");
    let lock = write(x.t.join("root/var/run/awgm-core/mod-aa.lock"), "");
    let held = File::options().write(true).open(&lock).unwrap();
    // SAFETY: `flock` — POD; указатель на живую переменную, дескриптор открыт.
    let rc = unsafe {
        let mut l: libc::flock = std::mem::zeroed();
        l.l_type = libc::F_WRLCK as _;
        libc::fcntl(held.as_raw_fd(), libc::F_OFD_SETLK, &mut l)
    };
    assert_eq!(rc, 0);
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(0), "{log}");
    let told = log.lines().filter(|l| l.starts_with("E модуль aa: удаление: ") && l.contains("pid -1")).count();
    assert_eq!(told, 1, "{log}");
    assert_eq!((x.mods().exists(), x.has(&file), x.removals("Wireguard8"), x.rights()), (false, false, 1, Value::Null), "{log}");
}

// Ссылка `<имя>/` и ссылка на месте каталога модулей снимаются, за ними ничего не удаляется;
// настоящий каталог `current` `remove` не берёт, а с каталогом модулей он уходит вместе со следами
// модуля. Мутации: удалять цель ссылки (`canonicalize` перед удалением) → `keep` нет; не удалять
// каталог → `cc` остался — красный.
#[tokio::test]
async fn cleanup_unlinks_without_following() {
    let x = Cx::new("links").await;
    let keep = write(x.t.join("out/1.0/keep"), "x");
    symlink("1.0", x.t.join("out/current")).unwrap();
    write(x.mods().join("cc/current/file"), "x");
    let file = x.traces("cc", "Wireguard8");
    symlink(x.t.join("out"), x.mods().join("ln")).unwrap();
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(0), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E модуль cc: удаление: ")), "{log}");
    assert_eq!((x.mods().symlink_metadata().is_ok(), x.has(&file), x.removals("Wireguard8"), keep.exists()), (false, false, 1, true), "{log}");

    symlink(x.t.join("out"), x.mods()).unwrap();
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.mods().symlink_metadata().is_ok(), keep.exists()), (Some(0), false, true), "{log}");
}

// Каталог модулей не прочитан: какие модули стояли, неизвестно — код 1, право и сам путь целы, а
// скрипты хуков сняты. Мутации: выйти сразу → скрипты остались; `Err` как «модулей нет» → право
// стёрто — красный.
#[tokio::test]
async fn cleanup_unreadable_modules_dir_fails() {
    let x = Cx::new("unread").await;
    write(x.mods(), "x");
    write(x.t.join("root/opt/etc/ndm/ifcreated.d/50-awgm-core.sh"), "#!/bin/sh");
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(1), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E каталог модулей ") && l.contains("modules")), "{log}");
    assert_eq!((x.has("root/opt/lib/awg-manager/modules"), x.no_scripts(), x.rights()), (true, true, json!({"routing": "aa"})), "{log}");
}

// Мутация: `cleanup` берёт `--listen` или не знает флага → не usage, красный.
#[test]
fn cleanup_bad_args_prints_usage() {
    for args in [&["cleanup", "--listen", "127.0.0.1:0"][..], &["cleanup", "--rci", "x"], &["cleanup", "--sys-root"]] {
        let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(args).output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.starts_with("usage: ") && err.contains("awgm-core cleanup [--data-dir"), "{args:?}: {err}");
    }
}
