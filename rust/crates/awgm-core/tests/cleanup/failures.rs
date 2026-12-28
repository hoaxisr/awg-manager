use super::*;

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

// `core.json` новее ядра: модуль снят своим хуком, метками и файлами, код 1 с причиной, файл прежний. Мутация:
// `load_core(…)?` → не тронуто ничего, красный.
#[tokio::test]
async fn cleanup_newer_core_json_still_clears_modules() {
    let x = Cx::new("newer").await;
    x.put("aa", awgm_proto::VERSION, "echo aa >> \"$D/hooks\"", |_| {});
    let file = x.traces("aa", "Wireguard8");
    x.scripts();
    let newer = json!({"schema": 2, "exclusive": {"routing": "aa"}});
    x.core_json(newer.clone());
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.text("hooks").as_str(), x.text("data/core.json")), (Some(1), "aa\n", newer.to_string()), "{log}");
    let want = format!("E {}: schema 2, ожидалась schema 1", x.t.join("data/core.json").display());
    assert_eq!(log.lines().last(), Some(want.as_str()), "{log}");
    assert_eq!((x.mods().exists(), x.has(&file), x.removals("Wireguard8"), x.no_scripts()), (false, false, 1, true), "{log}");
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
