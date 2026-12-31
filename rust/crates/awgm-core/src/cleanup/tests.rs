//! Тесты `awgm-core cleanup`.

use super::*;
use std::os::unix::fs::PermissionsExt;
use crate::sys::exec::Recorder;
use awgm_devkit::{FakeNdms, KN1810, Reply, TmpDir};
use serde_json::json;
use std::sync::Mutex;

mod tunnels;

pub(super) fn put(p: PathBuf, text: &str) -> PathBuf {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, text).unwrap();
    p
}

/// Токены роутера: id и описание. Рядом с каждой командой — сколько сохранений принял фейк RCI и
/// занят ли замок ядра.
struct Tokens {
    list: Mutex<Vec<(u32, &'static str)>>,
    cmds: Mutex<Vec<(String, usize, bool)>>,
    /// Этот токен роутер не снимает.
    stuck: Mutex<Option<u32>>,
    f: Arc<FakeNdms>,
    spool: PathBuf,
}

impl ndms::Ndmc for Tokens {
    fn run<'a>(&'a self, cmd: &'a str) -> std::pin::Pin<Box<dyn Future<Output = Result<String, ndms::NdmcError>> + Send + 'a>> {
        let locked = SpoolLock::take(self.spool.clone()).is_err();
        self.cmds.lock().unwrap().push((cmd.to_owned(), saves(&self.f).len(), locked));
        let mut l = self.list.lock().unwrap();
        let out = if cmd == "show authentication token" {
            l.iter().map(|(id, d)| format!("token:\n  id: {id}\n  user-data: {d}\n")).collect()
        } else if cmd == "authentication token generate awgm-core" {
            l.push((9, "awgm-core"));
            format!("id: 9\nvalue: \n   {}\n", "A".repeat(56))
        } else {
            let id: u32 = cmd.strip_prefix("authentication token delete ").expect(cmd).parse().unwrap();
            if *self.stuck.lock().unwrap() == Some(id) {
                return Box::pin(std::future::ready(Err(ndms::NdmcError::Timeout { cmd: cmd.to_owned() })));
            }
            l.retain(|t| t.0 != id);
            String::new()
        };
        Box::pin(std::future::ready(Ok(out)))
    }
}

fn saves(f: &FakeNdms) -> Vec<Instant> {
    f.requests().iter().filter(|r| r.body.to_string().contains("\"save\"")).map(|r| r.at).collect()
}

/// Фейк RCI и канал NDMS к нему: срок запроса — вне игры.
async fn cleanup_env() -> (TmpDir, Arc<FakeNdms>, Arc<Tokens>, NdmsConfig) {
    let t = TmpDir::new("cleanup");
    std::fs::create_dir(t.join("data")).unwrap();
    let f = Arc::new(FakeNdms::start(KN1810).await);
    let spool = under(&t.join("root"), SPOOL_DIR);
    let tokens = Arc::new(Tokens {
        list: Mutex::new(vec![(1, "awgm-core"), (2, "xkeen"), (3, "awgm-core-cli"), (4, "awg-manager"), (5, "awgm-core-cli")]),
        cmds: Mutex::default(),
        stuck: Mutex::default(),
        f: f.clone(),
        spool: spool.clone(),
    });
    let cfg = config(&t, &tokens);
    (t, f, tokens, cfg)
}

/// Канал одного запуска: замок в нём свой.
fn config(t: &TmpDir, tokens: &Arc<Tokens>) -> NdmsConfig {
    let lock = Arc::new(SpoolLock::take(tokens.spool.clone()).unwrap());
    let mut cfg = ndms_config(&t.join("root"), Some(tokens.f.addr()), Some(Firmware { major: 5, minor: 2 }), lock);
    cfg.rci.ndmc = Some(tokens.clone());
    cfg.rci.timeout = Duration::from_secs(1 << 20);
    cfg.rci.queue_timeout = cfg.rci.timeout;
    cfg
}

/// Запись туннеля в `core.json`; `owned` — что числится за ним в системе.
fn tunnel_record(name: &str, backend: &str, owned: serde_json::Value) -> serde_json::Value {
    let key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    json!({
        "name": name, "enabled": true, "backend": backend, "defaultRoute": false, "wan": "auto",
        "interface": {"privateKey": key, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
            "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0, "h1": "", "h2": "", "h3": "", "h4": ""}},
        "peer": {"publicKey": key, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}, "createdAt": 1, "owned": owned
    })
}

// NDMS отвечает медленно, а на сохранение молчит: у сохранения своя граница, а не остаток общей.
// Мутации: ждать сохранение без границы → тест висит до `timeout`; общий срок с `remove_all` →
// граница короче; не считать отказ сохранения → `Ok` — красный.
#[tokio::test(start_paused = true)]
async fn cleanup_final_save_own_bound() {
    let (t, f, tokens, cfg) = cleanup_env().await;
    // Повреждённый модуль: процесса у него нет.
    put(t.join("root/opt/lib/awgm/modules/aa/1.0/x"), "x");
    std::os::unix::fs::symlink("нет", t.join("root/opt/lib/awgm/modules/aa/current")).unwrap();
    let script = put(t.join("root/opt/etc/ndm/ifcreated.d/50-awgm-core.sh"), "x");
    f.list_delay(Duration::from_secs(40));
    f.rule("configuration", Reply::Delay(Duration::from_secs(1 << 19), Box::new(Reply::Ok)));
    let begun = Instant::now();
    let r = tokio::time::timeout(Duration::from_secs(1 << 18), cleanup_with(&t.join("data"), &t.join("root"), cfg, Arc::new(Recorder::default()))).await;
    let e = r.expect("cleanup завис").unwrap_err();
    assert!(e.contains("могла не попасть во флеш"), "{e}");
    let s = saves(&f);
    assert_eq!(s.len(), 1);
    assert!(s[0] - begun >= Duration::from_secs(40), "{:?}", s[0] - begun);
    assert_eq!(s[0].elapsed(), ndms::facade::SHUTDOWN_FLUSH_BOUND);
    assert!(!t.join("root/opt/lib/awgm/modules").exists());
    // Отказ сохранения остальное не держит.
    assert!(!script.exists());
    assert_eq!(*tokens.list.lock().unwrap(), [(2, "xkeen"), (4, "awg-manager")]);
}

// П14. `current` — каталог: такие модули `remove` не берёт; `aa` удалён всё равно, `bb` не удаляется. Мутации: без
// строки; строка без проверки каталога → `bb` «удалён» — красный. Под root прав не отнять: `bb`
// там удаляется.
#[tokio::test(start_paused = true)]
async fn cleanup_reports_files_removed_after_refusal() {
    let (t, _f, _tokens, cfg) = cleanup_env().await;
    let mods = t.join("root/opt/lib/awgm/modules");
    for n in ["aa", "bb"] {
        put(mods.join(n).join("current/x"), "x");
    }
    let ro = mods.join("bb/current");
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o500)).unwrap();
    let denied = std::fs::File::create(ro.join("y")).is_err();
    log::take_lines();
    let r = cleanup_with(&t.join("data"), &t.join("root"), cfg, Arc::new(Recorder::default())).await;
    let lines = log::take_lines();
    if denied {
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let at = |l: &str| lines.iter().position(|x| x == l);
    let refused = |n: &str| lines.iter().position(|x| x.starts_with(&format!("E модуль {n}: удаление: ")));
    let gone = at("I модуль aa: файлы удалены, несмотря на отказ");
    assert!(refused("aa").is_some() && refused("aa") < gone && !mods.join("aa").exists(), "{lines:?}");
    assert!(refused("bb").is_some(), "{lines:?}");
    assert_eq!((r.is_err(), ro.exists(), at("I модуль bb: файлы удалены, несмотря на отказ").is_none()), (denied, denied, denied), "{lines:?}");
}

// B26. Токены обоих описаний снимаются после сохранения (до него токен ещё нужен) и под
// замком: ядро, стартовавшее в эту минуту, осталось бы без токена и скриптов хуков. Мутации:
// только `awgm-core` → остались 3 и 5; снятие до `shutdown` → снято при нуле сохранений; замок
// отпущен вместе с каналом → второй претендент его взял — красный.
#[tokio::test(start_paused = true)]
async fn cleanup_revokes_own_tokens_after_save_under_lock() {
    let (t, _f, tokens, cfg) = cleanup_env().await;
    cleanup_with(&t.join("data"), &t.join("root"), cfg, Arc::new(Recorder::default())).await.unwrap();
    assert_eq!(*tokens.list.lock().unwrap(), [(2, "xkeen"), (4, "awg-manager")]);
    let cmds = tokens.cmds.lock().unwrap();
    let last = |id: u32| cmds.iter().find(|(c, ..)| *c == format!("authentication token delete {id}")).unwrap().1;
    assert_eq!([last(9), last(3), last(5)], [1, 1, 1], "{cmds:?}");
    assert!(cmds.iter().all(|c| c.2), "{cmds:?}");
    SpoolLock::take(tokens.spool.clone()).map(drop).expect("замок пережил cleanup");
}

// Отказ одного токена остальные не держит и виден. Мутации: выход на первом отказе → остался
// 5; отказ не в итоге → `Ok` — красный.
#[tokio::test(start_paused = true)]
async fn cleanup_token_refusal_is_failure() {
    let (t, _f, tokens, cfg) = cleanup_env().await;
    *tokens.stuck.lock().unwrap() = Some(3);
    let e = cleanup_with(&t.join("data"), &t.join("root"), cfg, Arc::new(Recorder::default())).await.unwrap_err();
    assert!(e.starts_with("токен awgm-core-cli 3: ") && !e.contains("AAAA"), "{e}");
    assert_eq!(*tokens.list.lock().unwrap(), [(2, "xkeen"), (3, "awgm-core-cli"), (4, "awg-manager")]);
}

// До 5.02 команд токена нет. Мутация: не смотреть на прошивку → `ndmc` позван, красный.
#[tokio::test(start_paused = true)]
async fn cleanup_old_firmware_runs_no_ndmc() {
    let (t, _f, tokens, mut cfg) = cleanup_env().await;
    cfg.rci.firmware = Some(Firmware { major: 5, minor: 1 });
    cleanup_with(&t.join("data"), &t.join("root"), cfg, Arc::new(Recorder::default())).await.unwrap();
    assert!(tokens.cmds.lock().unwrap().is_empty());
}

// П14. Пока идёт хук `aa`, проходит срок `GATEWAY_STABLE`: запущенные туннели сделали бы запись
// NDMS, а у запущенного `bb` был бы файл замка. Часы приостановлены: срок не настенный. Мутации:
// `Boot::Run` → `runs` не пуст; супервизор туннелей в `cleanup` → импорт у фейка — красный.
#[tokio::test(start_paused = true)]
async fn cleanup_does_not_start_modules_or_tunnels() {
    use awgm_devkit::{executable, fifo};
    use module::hold_clock;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::unix::pipe;
    let (t, f, _tokens, cfg) = cleanup_env().await;
    put(t.join("root/etc/components.xml"), r#"<components version="5.02.C.2.0-1" model="KN-1810"></components>"#);
    // Поднятый WAN: без него супервизор туннель не запускает.
    f.rule(r#""name":"PPPoE0""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
    std::fs::create_dir_all(t.join("root/sys/class/net/ppp0")).unwrap();
    put(t.join("data/core.json"), &json!({"schema": 1, "tunnels": {"t-aaaaaa": tunnel_record("tun", "nativewg", json!({}))}}).to_string());
    let wait = "echo > \"$D/at\"; read x < \"$D/gate\"; [ ! -e \"$D/root/var/run/awgm-core/mod-bb.lock\" ] || echo bb >> \"$D/runs\"";
    for (name, hook, iface) in [("aa", wait, "Wireguard8"), ("bb", "exit 0", "Wireguard9")] {
        let home = t.join("root/opt/lib/awgm/modules").join(name);
        put(home.join("1/manifest.json"), &json!({
            "name": name, "version": VERSION, "title": {"ru": "П", "en": "H"}, "description": {"ru": "", "en": ""},
            "bin": "run.sh", "executors": [], "requires": {"modules": [], "kmod": false},
            "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
        }).to_string());
        executable(&home.join("1/run.sh"), &format!("#!/bin/sh\nD='{}'\nif [ \"$1\" = uninstall ]; then\n{hook}\nexit 0\nfi\necho {name} >> \"$D/runs\"\nexec sleep 1000\n", t.display()));
        std::os::unix::fs::symlink("1", home.join("current")).unwrap();
        f.set_iface(iface, json!({"description": format!("[awgm:{name}/s1]")}));
    }
    fifo(&t.join("at"));
    fifo(&t.join("gate"));
    // Оба конца открыты здесь: `open` FIFO не ждёт другой стороны, и упавший тест не повиснет на нём.
    let mut both = pipe::OpenOptions::new();
    both.read_write(true);
    let (mut at, mut gate) = (both.open_receiver(t.join("at")).unwrap(), both.open_sender(t.join("gate")).unwrap());
    let removed = |id: &str| json!({"interface": {id: {"no": true}}});
    let (aa, bb) = (removed("Wireguard8"), removed("Wireguard9"));
    let hook = async {
        // Пока работают процессы, а не сроки, часы стоят.
        let clock = hold_clock();
        at.read_u8().await.unwrap();
        drop(clock);
        tokio::time::sleep(supervisor::GATEWAY_STABLE + Duration::from_secs(1)).await;
        let clock = hold_clock();
        gate.write_all(b"x\n").await.unwrap();
        f.wait_post(&bb).await;
        drop(clock);
    };
    let (data, root) = (t.join("data"), t.join("root"));
    let mut clean = std::pin::pin!(cleanup_with(&data, &root, cfg, Arc::new(Recorder::default())));
    tokio::select! {
        biased;
        () = hook => clean.await.unwrap(),
        r = &mut clean => panic!("cleanup кончился раньше хука: {r:?}"),
    }
    assert_eq!(std::fs::read_to_string(t.join("runs")).unwrap_or_default(), "");
    let flat = f.posts().into_iter().flat_map(|p| match p {
        serde_json::Value::Array(a) => a,
        p => vec![p],
    });
    let writes: Vec<_> = flat.filter(|p| p.get("show").is_none() && p.get("system").is_none()).collect();
    assert_eq!(writes, [aa, bb]);
    let core: serde_json::Value = serde_json::from_slice(&std::fs::read(t.join("data/core.json")).unwrap()).unwrap();
    assert_eq!(core["tunnels"]["t-aaaaaa"]["enabled"], true);
}
