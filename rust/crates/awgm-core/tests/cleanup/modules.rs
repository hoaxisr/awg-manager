use super::*;

// B26, Q4. Мутации: остановиться на первом отказе → `bb` или `aa` не тронут; порядок по имени → `aa`
// раньше зависимого; установщик с каталогом выпуска → `awgm-fetch` запущен; не удалять каталог или
// скрипты хуков — красный.
#[tokio::test]
async fn cleanup_removes_modules_keeps_settings_b26() {
    let mut x = Cx::new("clean").await;
    // Помощник ищется рядом с бинарём ядра.
    let bin = x.t.join("awgm-core");
    // Копирует `cp`, не этот процесс: см. `awgm_devkit::executable`.
    assert!(Command::new("cp").arg(&x.bin).arg(&bin).status().unwrap().success());
    x.bin = bin;
    x.t.script("awgm-fetch", &format!("echo x >> '{}/fetched'\nexit 10", x.t.display()));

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
// о живом процессе `cc` ни слова; каталог с замками снесён — красный.
#[tokio::test]
async fn cleanup_stuck_process_still_clears_module() {
    let x = Cx::new("stuck").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    x.core_json(json!({"schema": 1, "exclusive": {"routing": "aa"}}));
    let file = x.traces("aa", "Wireguard8");
    write(x.mods().join("cc/current/file"), "x");
    let held = ["aa", "cc"].map(|n| hold(x.t.join(format!("root/var/run/awgm-core/mod-{n}.lock"))));
    let (code, log) = x.cleanup().await;
    assert_eq!(code, Some(0), "{log}");
    // Каталог с их замками остался, о нём сказано: новое ядро должно видеть живые процессы.
    assert!(x.has("root/var/run/awgm-core/mod-aa.lock") && log.contains("awgm-core/mod-"), "{log}");
    drop(held);
    let told = |n: &str| log.lines().filter(|l| l.starts_with(&format!("E модуль {n}: удаление: ")) && l.contains("pid -1")).count();
    assert_eq!((told("aa"), told("cc")), (1, 1), "{log}");
    assert_eq!((x.mods().exists(), x.has(&file), x.removals("Wireguard8"), x.rights()), (false, false, 1, Value::Null), "{log}");
}

/// Файл, замок на котором держит другой процесс.
fn hold(path: PathBuf) -> File {
    let held = File::options().write(true).open(write(path, "")).unwrap();
    // SAFETY: `flock` — POD; указатель на живую переменную, дескриптор открыт.
    let rc = unsafe {
        let mut l: libc::flock = std::mem::zeroed();
        l.l_type = libc::F_WRLCK as _;
        libc::fcntl(held.as_raw_fd(), libc::F_OFD_SETLK, &mut l)
    };
    assert_eq!(rc, 0);
    held
}

// Живой надзор поднял бы ядро снова: каталог с его замком остаётся, код 1; без замка каталога нет, хотя
// в нём были файлы. Мутации: не смотреть на замок → каталог снесён; отказ не в итоге → код 0 — красный.
#[tokio::test]
async fn cleanup_keeps_run_dir_under_live_lock() {
    let x = Cx::new("lock").await;
    let lock = "root/var/run/awgm-core/supervisor.lock";
    let held = hold(x.t.join(lock));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.has(lock)), (Some(1), true), "{log}");
    assert!(log.lines().last().is_some_and(|l| l.starts_with("E ") && l.contains("supervisor.lock: оставлен")), "{log}");
    drop(held);
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.has("root/var/run/awgm-core")), (Some(0), false), "{log}");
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

    // Пустой `/opt/lib/awg-manager` ушёл вместе с каталогом модулей.
    std::fs::create_dir_all(x.mods().parent().unwrap()).unwrap();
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
