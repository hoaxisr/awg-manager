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

use awgm_devkit::{FakeNdms, KN1810, Reply, TmpDir, exit_within, is_save, ndm_bus, port_line};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

/// Срок-предохранитель: зависание — провал, а не вечный тест.
const WAIT: Duration = Duration::from_secs(120);
const HOOK_DIRS: [&str; 5] = ["ifcreated.d", "ifdestroyed.d", "iflayerchanged.d", "ifipchanged.d", "time.d"];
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

    /// Скрипты хуков, которые мог поставить прежний запуск ядра.
    fn scripts(&self) {
        for d in HOOK_DIRS {
            write(self.t.join("root/opt/etc/ndm").join(d).join("50-awgm-core.sh"), "#!/bin/sh");
        }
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
    x.put("bb", awgm_proto::VERSION, "echo bb >> \"$D/hooks\"; echo \"$AWGM_FETCH\" > \"$D/hook-fetch\"", |m| {
        m["exclusive"] = json!({"group": "dns", "locks": []});
        m["requires"]["modules"] = json!(["aa"]);
    });
    let ar = json!({"url": "https://127.0.0.1:1/a", "size": 1, "unpackedSize": 1, "sha256": "0".repeat(64)});
    let text = json!({"ru": "А", "en": "A"});
    let catalog = json!({"version": awgm_proto::VERSION, "modules": [
        {"name": "aa", "title": text, "description": text, "group": "system", "requires": [], "archives": {std::env::consts::ARCH: ar}}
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
    // Окружение хука — то же, что у модуля.
    assert_eq!(x.text("hook-fetch").trim_end(), x.t.join("awgm-fetch").to_str().unwrap());
    assert!(log.lines().any(|l| l.starts_with("E модуль aa: ") && l.contains("не снялось")), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E модуль bb: ") && l.contains("Wireguard9: ") && l.contains("занят")), "{log}");
    assert!(!x.mods().exists() && x.has("root/opt/lib/awg-manager/catalog.json"));
    assert_eq!(x.text("data/modules/aa.json"), "{\"a\":1}");
    assert_eq!(x.rights(), Value::Null);
    assert!(x.removals("Wireguard8") == 1 && x.removals("Wireguard9") >= 1, "{:?}", x.posts());
    assert!(x.posts().last().is_some_and(is_save), "{:?}", x.posts());
    assert!(!files.iter().any(|f| x.has(f)) && x.has("root/opt/etc/ndm/netfilter.d/50-other.sh"));
    assert!(x.no_scripts() && !x.has("root/var/run/awgm-core/core.sock"));
    assert!(!x.has("fetched") && !x.has("runs"), "{log}");
}

// Q4. Замок — первое действие: пока ядро работает, `cleanup` не читает даже `core.json` (ядро может
// его переписывать) и ничего не трогает. Мутации: замок не берётся; замок после `load_core` → отказ
// разбора; `load` удаляет `.part` → красный.
#[tokio::test]
async fn cleanup_refuses_when_core_runs_q4() {
    let x = Cx::new("busy").await;
    let (_core, addr) = x.serve("I ядро готово").await;
    let planted = [write(x.mods().join("aa/.new/x"), "x"), write(x.mods().join("bb/1.0/y"), "y")];
    write(x.t.join("data/core.json"), "{");
    write(x.t.join("data/core.json.part"), "пишется");
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(1), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E замок: ") && l.contains("занят другим процессом awgm-core")), "{log}");
    assert!(planted.iter().all(|p| p.exists()), "{log}");
    assert_eq!((x.text("data/core.json").as_str(), x.text("data/core.json.part").as_str()), ("{", "пишется"));
    assert!(!x.no_scripts(), "скрипты работающего ядра сняты");
    let api = Command::new(&x.bin).args(["api", "--listen", &addr, "GET", "/api/health"]).output();
    assert!(api.unwrap().stdout.starts_with(b"200\n"));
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
// запуск ничего не записал. Мутации: `hooks::remove` не зовётся; сохранение не заказано; без строки о
// прошивке — красный.
#[tokio::test]
async fn cleanup_without_modules_dir_is_ok() {
    let x = Cx::new("empty").await;
    x.scripts();
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(0), "{log}");
    // Версии прошивки нет — нет и команд токена, но об этом сказано.
    assert!(log.lines().any(|l| l.starts_with("W версия прошивки не прочитана (") && l.contains("токены ядра")), "{log}");
    assert!(x.no_scripts());
    assert_eq!(x.posts().iter().filter(|p| is_save(p)).count(), 1, "{log}");
}

// Процесс модуля не снять (замок OFD: номер держателя -1, сигнала нет): модуль не занять, но его
// следы, право и файлы уходят. Мутации: без `unmark_all`; без `forget_all` после удаления каталога;
// отказ не печатается; без `claim` после отказа (`cc` отказан раньше занятия: `current` — каталог) →
// о живом процессе `cc` ни слова — красный.
#[tokio::test]
async fn cleanup_stuck_process_still_clears_module() {
    let x = Cx::new("stuck").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    let file = x.traces("aa", "Wireguard8");
    write(x.mods().join("cc/current/file"), "x");
    let held = ["aa", "cc"].map(|n| {
        let lock = write(x.t.join(format!("root/var/run/awgm-core/mod-{n}.lock")), "");
        let held = File::options().write(true).open(&lock).unwrap();
        // SAFETY: `flock` — POD; указатель на живую переменную, дескриптор открыт.
        let rc = unsafe {
            let mut l: libc::flock = std::mem::zeroed();
            l.l_type = libc::F_WRLCK as _;
            libc::fcntl(held.as_raw_fd(), libc::F_OFD_SETLK, &mut l)
        };
        assert_eq!(rc, 0);
        held
    });
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(0), "{log}");
    drop(held);
    let told = |n: &str| log.lines().filter(|l| l.starts_with(&format!("E модуль {n}: удаление: ")) && l.contains("pid -1")).count();
    assert_eq!((told("aa"), told("cc")), (1, 1), "{log}");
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
// скрипты хуков и всё с меткой модуля сняты. Мутации: выйти сразу → скрипты остались; `Err` как
// «модулей нет» → право стёрто; без `unmark_all` → следы остались — красный.
#[tokio::test]
async fn cleanup_unreadable_modules_dir_fails() {
    let x = Cx::new("unread").await;
    write(x.mods(), "x");
    x.scripts();
    let file = x.traces("aa", "Wireguard8");
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(1), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E каталог модулей ") && l.contains("modules")), "{log}");
    assert_eq!((x.has("root/opt/lib/awg-manager/modules"), x.no_scripts(), x.rights()), (true, true, json!({"routing": "aa"})), "{log}");
    assert_eq!((x.has(&file), x.removals("Wireguard8")), (false, 1), "{log}");
}

// Следы модуля, файлов которого нет: интерфейс, отказанный прежним запуском, файл хука и
// право снимаются; туннель ядра (в его метке нет `/`) и чужое целы. Мутации: без `unmark_all` →
// Wireguard9 остался; снимать всё с `[awgm:` → снесён туннель; право только у модулей на диске →
// осталось — красный.
#[tokio::test]
async fn cleanup_clears_traces_without_module() {
    let x = Cx::new("orphan").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    x.core_json(json!({"schema": 1, "exclusive": {"dns": "gone"}}));
    x.traces("aa", "Wireguard9");
    x.f.set_iface("Wireguard7", json!({"description": "[awgm:t-abcdef]"}));
    x.f.set_iface("Wireguard8", json!({"description": "дом"}));
    x.f.rule(r#""Wireguard9":{"no":true}"#, Reply::Status("занят"));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.mods().exists(), x.rights()), (Some(0), false, Value::Null), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E интерфейсы модулей не сняты: ") && l.contains("Wireguard9: ")), "{log}");
    assert_eq!((x.removals("Wireguard7"), x.removals("Wireguard8")), (0, 0), "{log}");

    x.f.clear_rules();
    x.f.clear();
    let file = write(x.t.join("root/opt/etc/ndm/netfilter.d/50-awgm-gone-x.sh"), "x");
    let (code, log) = x.cleanup().await;
    assert_eq!((code, file.exists()), (Some(0), false), "{log}");
    let writes: Vec<Value> = x.posts().into_iter().filter(|p| p.get("show").is_none() && !is_save(p)).collect();
    assert_eq!(writes, [json!({"interface": {"Wireguard9": {"no": true}}})], "{log}");
}

// Порты: по метке, с заявкой и без; правило человека, список и привязка целы, ни одной команды с `index`.
// Отказ NDMS — в журнале, остальное снято. Мутации: `unmark_all` порты не снимает; только по заявкам; снос
// списка; отказ не в журнале → красный.
#[tokio::test]
async fn cleanup_closes_ports_by_label() {
    let x = Cx::new("ports").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    x.core_json(json!({"schema": 1, "ports": {"tcp/2053": {"module": "aa", "on": ["PPPoE0"]}}}));
    let mut ssh = port_line("USER", "x", 22);
    ssh["description"] = "ssh".into();
    let bound = ("PPPoE0".to_owned(), "USER".to_owned());
    x.f.acl(|l, b| {
        *l = vec![ssh.clone(), port_line("USER", "aa", 2053), port_line("USER", "gone", 2054), port_line("OLD", "gone", 2055)];
        b.push(bound.clone());
    });
    x.f.rule("\"destination-port\":\"2054\"", Reply::Status("занят"));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.f.acl(|l, _| l.clone())), (Some(0), vec![ssh.clone(), port_line("USER", "gone", 2054)]), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E порты модулей не закрыты: ") && l.contains("port-tcp-2054") && l.contains("занят")), "{log}");
    assert_eq!(serde_json::from_str::<Value>(&x.text("data/core.json")).unwrap().get("ports"), None, "{log}");
    x.f.clear_rules();
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.f.acl(|l, b| (l.clone(), b.clone()))), (Some(0), (vec![ssh], vec![bound])), "{log}");
    assert!(x.posts().iter().all(|p| !p.to_string().contains("index")), "{:?}", x.posts());
}

// Публикации: снимаются записи из `owned`, и без заявки тоже; чужая цела, даже с назначением на порт входа.
// Мутации: `unmark_all` публикаций не снимает; снимать все записи с нашим портом → красный.
#[tokio::test]
async fn cleanup_removes_owned_records_only() {
    let x = Cx::new("pubs").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    let route = json!([{"pathPrefix": "/", "target": {"port": 8080}}]);
    x.core_json(json!({"schema": 1, "publications": {"owned": ["cloud", "old"], "claims": {"cloud": {"aa": route}}}}));
    let ours = json!({"upstream": {"proto": "http", "upstream": "127.0.0.1", "port": "9009"}});
    x.f.proxies(|p| p.extend(["cloud", "old", "nas"].map(|n| (n.to_owned(), ours.clone()))));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.f.proxies(|p| Value::Object(p.clone()))), (Some(0), json!({"nas": ours})), "{log}");
    assert_eq!(serde_json::from_str::<Value>(&x.text("data/core.json")).unwrap().get("publications"), None, "{log}");
}

// Скрипт хука не поставить и не снять (на его месте каталог), `core.sock` не поднять, spool не
// читать: код 1, а модуль, его следы, право, каталог и остальные скрипты сняты. Мутации: `start`
// вместо `connect` → канал не поднялся, модуль на месте; отказ `bind` — выход → то же; отказ `hooks::remove`
// или `bind` не в итоге → нет в строке — красный.
#[tokio::test]
async fn cleanup_blocked_script_and_sock_still_clears() {
    let x = Cx::new("blocked").await;
    x.put("aa", awgm_proto::VERSION, "echo aa >> \"$D/hooks\"", |_| {});
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    let file = x.traces("aa", "Wireguard8");
    x.scripts();
    let script = "root/opt/etc/ndm/ifcreated.d/50-awgm-core.sh";
    std::fs::remove_file(x.t.join(script)).unwrap();
    write(x.t.join(script).join("x"), "x");
    write(x.t.join("root/var/run/awgm-core/core.sock/x"), "x");
    write(x.t.join(format!("root{}", awgm_proto::SPOOL_DIR)), "x");
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.text("hooks").as_str()), (Some(1), "aa\n"), "{log}");
    let last = log.lines().last().unwrap();
    assert!(last.starts_with("E ") && last.contains("core.sock") && last.contains("скрипты хуков ndm: "), "{log}");
    assert_eq!((x.mods().exists(), x.has(&file), x.removals("Wireguard8"), x.rights()), (false, false, 1, Value::Null), "{log}");
    assert!(x.posts().last().is_some_and(is_save), "{log}");
    let left: Vec<_> = HOOK_DIRS.iter().filter(|d| x.has(&format!("root/opt/etc/ndm/{d}/50-awgm-core.sh"))).collect();
    assert_eq!(left, [&"ifcreated.d"], "{log}");
}

// Каталог модулей не удалён (родитель без права записи; примонтированный отказывает там же):
// код 1 с путём и причиной, права целы, скрипты сняты, сохранение прошло. Мутация: отказ не в
// итоге → код 0; `forget_all` и после отказа → право стёрто — красный.
#[tokio::test]
async fn cleanup_undeletable_modules_dir_fails() {
    use std::os::unix::fs::PermissionsExt;
    let x = Cx::new("keepdir").await;
    std::fs::create_dir_all(x.mods()).unwrap();
    x.scripts();
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    let parent = x.mods().parent().unwrap().to_owned();
    let mode = |m| std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    // Под root права не держат.
    if File::create(parent.join("проба")).is_ok() {
        return;
    }
    let (code, log) = x.cleanup().await;
    mode(0o700);
    assert_eq!(code, Some(1), "{log}");
    let want = format!("E каталог модулей {}: ", x.mods().display());
    assert!(log.lines().last().is_some_and(|l| l.starts_with(&want) && l.contains("os error 13")), "{log}");
    assert_eq!((x.mods().exists(), x.no_scripts(), x.rights()), (true, true, json!({"routing": "aa"})), "{log}");
    assert!(x.posts().last().is_some_and(is_save), "{log}");
}

// Не удалён каталог одного модуля: другой модуль и остатки установок сняты, код 1 с путём. Мутации:
// `remove_dir_all` на весь каталог; выход на первом отказе → остатки уцелели — красный. Порядок
// `readdir` любой, поэтому остатков много: `aa` не окажется последним.
#[tokio::test]
async fn cleanup_undeletable_module_does_not_hold_others() {
    use std::os::unix::fs::PermissionsExt;
    let x = Cx::new("keepone").await;
    x.put("bb", awgm_proto::VERSION, NONE, |_| {});
    let junk = (0..50).map(|i| format!(".old{i}/x")).chain([".staging/x".into(), "cc/.new/x".into()]);
    let junk: Vec<PathBuf> = junk.map(|p| write(x.mods().join(p), "x")).collect();
    let locked = x.mods().join("aa/1.0");
    write(locked.join("x"), "x");
    let mode = |m| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    // Под root права не держат.
    if File::create(locked.join("проба")).is_ok() {
        return;
    }
    let (code, log) = x.cleanup().await;
    mode(0o700);
    assert_eq!(code, Some(1), "{log}");
    let want = format!("E каталог модулей {}: ", x.mods().join("aa").display());
    assert!(log.lines().last().is_some_and(|l| l.starts_with(&want) && l.contains("os error 13")), "{log}");
    assert_eq!((junk.iter().any(|p| p.exists()), x.mods().join("bb").exists(), locked.exists()), (false, false, true), "{log}");
}

// Право не снято (`core.json` не записать: на месте `.part` — каталог): код 1, остальное снято.
// Мутация: отказ `forget_all` не в итоге → код 0 — красный.
#[tokio::test]
async fn cleanup_right_not_cleared_fails() {
    let x = Cx::new("right").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    x.scripts();
    write(x.t.join("data/core.json.part/x"), "x");
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(1), "{log}");
    assert!(log.lines().last().is_some_and(|l| l.starts_with("E право модуля aa: ")), "{log}");
    assert_eq!((x.mods().exists(), x.no_scripts(), x.rights()), (false, true, json!({"routing": "aa"})), "{log}");
    assert!(x.posts().last().is_some_and(is_save), "{log}");
}

// Сессии удалённого пакета не остаются. Мутации: файл не снимается; остаётся след записи; отказ не в
// итоге → красный.
#[tokio::test]
async fn cleanup_removes_auth_state() {
    let x = Cx::new("auth").await;
    let files = ["auth.json", "auth.json.part"].map(|f| write(x.t.join("root/var/run/awgm-core").join(f), "{}"));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, files.iter().any(|f| f.exists())), (Some(0), false), "{log}");
    // На месте файла — каталог: не снять и под root.
    write(files[0].join("x"), "x");
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(1), "{log}");
    assert!(log.lines().last().is_some_and(|l| l.starts_with("E ") && l.contains("auth.json")), "{log}");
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
