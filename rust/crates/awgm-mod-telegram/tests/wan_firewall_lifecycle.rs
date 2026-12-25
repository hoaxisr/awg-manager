//! Тесты жизненного цикла WAN-файрвола, изоляции, проверок владения, порядка операций,
//! отката неудавшейся установки и переходов прямого порта MTProto
//! (`B5`–`B7`, `B9`, `B12`, `B13`, `B44`–`B52`, `B106`, `B107`, `B109`).

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_mod_telegram::*;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        #[cfg(unix)]
        let base = fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        #[cfg(not(unix))]
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = base.join(format!("awgm-tg-wan-{tag}-{pid}-{ts}-{n}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("не удалось создать временный каталог {}: {err}", dir.display()),
            }
        }
        panic!("не удалось подобрать уникальный временный каталог");
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type RunnerHandler = Box<dyn FnMut(&DirectCommand) -> Result<CommandOutput, String>>;

/// Управляемый fake-исполнитель команд без реального `iptables` и без хостовых эффектов.
struct FakeRunner {
    calls: RefCell<Vec<DirectCommand>>,
    handler: RefCell<RunnerHandler>,
}

impl FakeRunner {
    fn new<F>(handler: F) -> Self
    where
        F: FnMut(&DirectCommand) -> Result<CommandOutput, String> + 'static,
    {
        Self {
            calls: RefCell::new(Vec::new()),
            handler: RefCell::new(Box::new(handler)),
        }
    }

    fn calls(&self) -> Vec<DirectCommand> {
        self.calls.borrow().clone()
    }
}

impl WanCommandRunner for FakeRunner {
    fn run(&self, cmd: &DirectCommand) -> Result<CommandOutput, String> {
        self.calls.borrow_mut().push(cmd.clone());
        (self.handler.borrow_mut())(cmd)
    }
}

fn ok_out(stdout: &str) -> Result<CommandOutput, String> {
    Ok(CommandOutput {
        success: true,
        exit_code: Some(0),
        stdout: stdout.to_owned(),
        stderr: String::new(),
    })
}

fn fail_out(code: i32, stdout: &str, stderr: &str) -> Result<CommandOutput, String> {
    Ok(CommandOutput {
        success: false,
        exit_code: Some(code),
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    })
}

fn strip_iptables_wait(args: &[String]) -> &[String] {
    if args.len() >= 2 && args[0] == "-w" && args[1].chars().all(|c| c.is_ascii_digit()) {
        &args[2..]
    } else if !args.is_empty() && args[0] == "-w" {
        &args[1..]
    } else {
        args
    }
}

// B46, B48, B52: изоляция путей (--sys-root / isolated), проверка владения именем и содержимым хука,
// отказ для симлинков, каталогов и чужих файлов, ремонт прав 0644 -> 0755 для собственного хука.
#[test]
fn b46_b48_layout_isolation_and_hook_ownership_checks() {
    let tmp = TempDir::new("ownership");
    let sys_root = tmp.path().join("sysroot");
    let rooted = WanFirewallLayout::with_sys_root(&sys_root);
    assert_eq!(
        rooted.netfilter_dir(),
        sys_root.join("opt/etc/ndm/netfilter.d")
    );
    assert_eq!(
        rooted.resolved_iptables_bin(),
        sys_root.join("opt/sbin/iptables")
    );

    // Проверка владения именем хука: допускаются только имена 3.0 `NN-awgm-telegram-*.sh`
    // (legacy 2.x `68-awgm-tg-*` отклоняется: ядро чистит только `NN-awgm-telegram-*`).
    assert!(is_owned_direct_wan_hook_name(DEFAULT_DIRECT_WAN_HOOK_NAME));
    for foreign in [
        "",
        "68-awgm-tg-mtproto-wan.sh",
        "52-awgm-keendns-cloud.sh",
        "62-awgm-listen-ports.sh",
        "99-user-custom.sh",
        "../68-awgm-telegram-mtproto-wan.sh",
        "68-awgm-telegram-mtproto-wan.sh;rm",
        "68-awgm-telegram-.sh",
        "xx-awgm-telegram-mtproto-wan.sh",
        "68-awgm-telegram-mtproto-wan.txt",
    ] {
        assert!(
            !is_owned_direct_wan_hook_name(foreign),
            "чужое или небезопасное имя должно отклоняться: {foreign:?}"
        );
        assert!(matches!(
            WanFirewallLayout::isolated(tmp.path(), foreign, "/fake/iptables"),
            Err(WanFirewallError::InvalidHookName { .. })
        ));
    }

    // 1. Отсутствующий каталог netfilter.d → NotApplicable и 0 вызовов команд.
    let missing_dir = tmp.path().join("missing-netfilter.d");
    let missing_layout =
        WanFirewallLayout::isolated(&missing_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
            .unwrap();
    let mgr_missing = WanFirewallManager::new(
        missing_layout,
        FakeRunner::new(|_| panic!("команды не должны запускаться вне Keenetic")),
        PortPolicy::default(),
    );
    assert_eq!(
        mgr_missing.sync(8443, true).unwrap(),
        WanFirewallSyncOutcome::NotApplicable
    );
    assert_eq!(
        mgr_missing.probe_port(8443).unwrap(),
        DirectWanFirewallState::NotApplicable
    );
    assert!(mgr_missing.runner().calls().is_empty());

    // 2. Обычный файл вместо каталога netfilter.d → ошибка (не NotApplicable).
    let file_as_dir = tmp.path().join("not-a-dir");
    fs::write(&file_as_dir, "plain").unwrap();
    let bad_dir_layout =
        WanFirewallLayout::isolated(&file_as_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
            .unwrap();
    let mgr_bad_dir = WanFirewallManager::new(
        bad_dir_layout,
        FakeRunner::new(|_| ok_out("")),
        PortPolicy::default(),
    );
    assert!(matches!(
        mgr_bad_dir.sync(8443, true),
        Err(WanFirewallError::InvalidNetfilterDir { .. })
    ));
    assert!(matches!(
        mgr_bad_dir.probe_port(8443),
        Err(WanFirewallError::ProbeFailed { .. })
    ));

    // 3. Чужой обычный файл по пути хука никогда не перезаписывается, не выполняется и не удаляется.
    let nf_dir = tmp.path().join("netfilter.d");
    fs::create_dir_all(&nf_dir).unwrap();
    let layout =
        WanFirewallLayout::isolated(&nf_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
            .unwrap();
    let hook_path = layout.hook_path();
    let foreign_body = "#!/bin/sh\necho custom-admin-hook\n";
    fs::write(&hook_path, foreign_body).unwrap();

    let mgr_foreign = WanFirewallManager::new(
        layout,
        FakeRunner::new(|cmd| {
            let core = strip_iptables_wait(&cmd.args);
            if core.first().map(String::as_str) == Some("-S") {
                return ok_out("-P INPUT DROP\n");
            }
            ok_out("")
        }),
        PortPolicy::default(),
    );
    assert!(matches!(
        mgr_foreign.sync(8443, true),
        Err(WanFirewallError::ForeignHookFile { .. })
    ));
    assert!(
        mgr_foreign.runner().calls().is_empty(),
        "при чужом файле хука iptables и sh не должны вызываться"
    );
    assert_eq!(fs::read_to_string(&hook_path).unwrap(), foreign_body);

    // На закрытии чужой файл также не удаляется, но очистка правил всё равно отрабатывает.
    assert!(matches!(
        mgr_foreign.sync(0, false),
        Err(WanFirewallError::ForeignHookFile { .. })
    ));
    assert_eq!(fs::read_to_string(&hook_path).unwrap(), foreign_body);
    assert!(
        !mgr_foreign.runner().calls().is_empty(),
        "при закрытии очистка собственных правил iptables должна выполняться даже при отказе удаления чужого файла"
    );
    fs::remove_file(&hook_path).unwrap();

    // 4. Каталог по пути хука отклоняется без удаления.
    fs::create_dir(&hook_path).unwrap();
    assert!(matches!(
        mgr_foreign.sync(8443, true),
        Err(WanFirewallError::ForeignHookPath {
            kind: "directory",
            ..
        })
    ));
    assert!(hook_path.is_dir());
    fs::remove_dir(&hook_path).unwrap();

    // 5. Unix-специфичные проверки: симлинки и ремонт прав 0644 -> 0755 на собственном хуке.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};

        // Симлинк вместо каталога netfilter.d отклоняется.
        let real_dir = tmp.path().join("real-nf");
        fs::create_dir(&real_dir).unwrap();
        let link_dir = tmp.path().join("link-nf");
        symlink(&real_dir, &link_dir).unwrap();
        let sym_dir_layout =
            WanFirewallLayout::isolated(&link_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
                .unwrap();
        let mgr_sym_dir = WanFirewallManager::new(
            sym_dir_layout,
            FakeRunner::new(|_| ok_out("")),
            PortPolicy::default(),
        );
        assert!(matches!(
            mgr_sym_dir.sync(8443, true),
            Err(WanFirewallError::InvalidNetfilterDir { .. })
        ));

        // Симлинк по пути хука отклоняется на открытии и закрытии; целевой файл не затрагивается.
        let decoy = tmp.path().join("decoy-target");
        fs::write(&decoy, "untouched-secret").unwrap();
        symlink(&decoy, &hook_path).unwrap();

        assert!(matches!(
            mgr_foreign.sync(8443, true),
            Err(WanFirewallError::ForeignHookPath {
                kind: "symlink",
                ..
            })
        ));
        assert!(matches!(
            mgr_foreign.sync(0, false),
            Err(WanFirewallError::ForeignHookPath {
                kind: "symlink",
                ..
            })
        ));
        assert_eq!(fs::read_to_string(&decoy).unwrap(), "untouched-secret");
        assert!(
            fs::symlink_metadata(&hook_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        fs::remove_file(&hook_path).unwrap();

        // Собственный хук с просевшими правами 0644 атомарно чинится до 0755.
        fs::write(&hook_path, render_direct_wan_hook(8443)).unwrap();
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o644)).unwrap();

        let repair_layout =
            WanFirewallLayout::isolated(&nf_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
                .unwrap();
        let mgr_repair = WanFirewallManager::new(
            repair_layout,
            FakeRunner::new(|cmd| {
                let core = strip_iptables_wait(&cmd.args);
                if core == ["-S", "_NDM_INPUT"] {
                    return ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n");
                }
                if core.first().map(String::as_str) == Some("-S") {
                    return ok_out("");
                }
                ok_out("")
            }),
            PortPolicy::default(),
        );
        assert_eq!(
            mgr_repair.sync(8443, true).unwrap(),
            WanFirewallSyncOutcome::Opened { port: 8443 }
        );
        let mode = fs::symlink_metadata(&hook_path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o755);
    }
}

// B45, B46, B47, B48: порядок установки (сначала новый хук и запуск, потом удаление старых правил),
// порядок закрытия (сначала удаление хука, потом iptables -D), отсутствие sh -c и широких ACCEPT,
// откат -w 5 -> -w -> без -w, отказ для недопустимых портов.
#[test]
fn b45_b46_b47_b48_sync_ordering_no_shell_interpolation_and_no_broad_accepts() {
    let tmp = TempDir::new("ordering");
    let nf_dir = tmp.path().join("netfilter.d");
    fs::create_dir_all(&nf_dir).unwrap();
    let layout =
        WanFirewallLayout::isolated(&nf_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
            .unwrap();
    let hook_path = layout.hook_path();

    // Предустановленный собственный хук на порт 8443.
    fs::write(&hook_path, render_direct_wan_hook(8443)).unwrap();

    let hook_path_for_closure = hook_path.clone();
    let events: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let events_ref = events.clone();

    let input_rules = "\
-A INPUT -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A INPUT -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A INPUT -p tcp -m tcp --dport 2053 -m comment --comment AWGM_REALITY_WAN -j ACCEPT
-A INPUT -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN_EXTRA -j ACCEPT
-A INPUT -p tcp -m tcp --dport 9443 -m comment --comment \"AWGM_TG_MTPROTO_WAN foreign\" -j ACCEPT
-A INPUT -p tcp -m tcp --dport 9443 -j ACCEPT
";
    let ndm_input_rules = "\
-A _NDM_INPUT -i eth3 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i qmi_br0 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i br1 -m ndmslin --slin 2 (protected) -j _NDM_IP_PROTECT
-A _NDM_INPUT -i opkgtun10 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
";
    let pub_rules = "\
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 8443 -m comment --comment \"AWGM_TG_MTPROTO_WAN\" -j ACCEPT
-A _NDM_IP_PUBLIC -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i + -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i br1 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN_OTHER -j ACCEPT
-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment \"AWGM_TG_MTPROTO_WAN custom\" -j ACCEPT
-A _NDM_IP_PUBLIC -p tcp -m tcp --dport 9009 -m comment --comment AWGM_INGRESS_WAN -j ACCEPT
";

    let mgr = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(move |cmd| {
            // Запрет shell-интерполяции: ни одна команда не имеет право вызывать `sh -c`.
            assert!(
                !cmd.args.iter().any(|a| a == "-c"),
                "обнаружен запрещённый вызов с -c: {cmd:?}"
            );
            if cmd.program == Path::new("/bin/sh") {
                // В момент запуска хука новый скрипт PORT="9443" уже обязан быть на диске.
                let on_disk = fs::read_to_string(&hook_path_for_closure).unwrap();
                assert!(on_disk.contains(r#"PORT="9443""#));
                events_ref.borrow_mut().push("exec_hook:9443".to_owned());
                return ok_out("");
            }
            let core = strip_iptables_wait(&cmd.args);
            match core.first().map(String::as_str) {
                Some("-S") => match core.get(1).map(String::as_str) {
                    Some("_NDM_INPUT") => ok_out(ndm_input_rules),
                    Some("INPUT") => ok_out(input_rules),
                    Some("_NDM_IP_PUBLIC") => ok_out(pub_rules),
                    _ => ok_out(""),
                },
                Some("-D") => {
                    events_ref
                        .borrow_mut()
                        .push(format!("delete:{}", core.join(" ")));
                    ok_out("")
                }
                _ => ok_out(""),
            }
        }),
        PortPolicy::go_reference_reserved(),
    );

    // 1. Смена порта 8443 -> 9443.
    assert_eq!(
        mgr.sync(9443, true).unwrap(),
        WanFirewallSyncOutcome::Opened { port: 9443 }
    );

    let calls = mgr.runner().calls();
    let sh_calls: Vec<&DirectCommand> = calls
        .iter()
        .filter(|c| c.program == Path::new("/bin/sh"))
        .collect();
    assert_eq!(sh_calls.len(), 1);
    assert_eq!(sh_calls[0].args, vec![hook_path.to_string_lossy().to_string()]);
    assert!(sh_calls[0].env_remove.contains(&"type".to_owned()));
    assert!(sh_calls[0].env_remove.contains(&"table".to_owned()));
    assert!(
        sh_calls[0]
            .env_remove
            .contains(&DIRECT_WAN_SYNC_ENV.to_owned())
    );
    assert!(
        sh_calls[0]
            .env_overrides
            .contains(&("type".to_owned(), "iptables".to_owned()))
    );
    assert!(
        sh_calls[0]
            .env_overrides
            .contains(&("table".to_owned(), "filter".to_owned()))
    );
    assert!(
        sh_calls[0]
            .env_overrides
            .contains(&(DIRECT_WAN_SYNC_ENV.to_owned(), "1".to_owned()))
    );

    // Проверка порядка: сначала запуск нового хука 9443, и только потом удаление 6 устаревших/широких правил.
    let ev = events.borrow().clone();
    assert_eq!(ev[0], "exec_hook:9443");
    let dels = &ev[1..];
    assert_eq!(
        dels.len(),
        6,
        "ожидалось удаление 2 правил INPUT + 4 правил _NDM_IP_PUBLIC (старый 8443, без -i, -i +, -i br1): {dels:#?}"
    );
    assert!(dels[0].contains("INPUT") && dels[0].contains("8443"));
    assert!(dels[1].contains("INPUT") && dels[1].contains("9443"));
    assert!(dels[2].contains("_NDM_IP_PUBLIC") && dels[2].contains("8443"));
    assert!(dels[3].contains("_NDM_IP_PUBLIC") && !dels[3].contains(" -i "));
    assert!(dels[4].contains("_NDM_IP_PUBLIC") && dels[4].contains("-i +"));
    assert!(dels[5].contains("_NDM_IP_PUBLIC") && dels[5].contains("-i br1"));
    for d in dels {
        for untouched in [
            "AWGM_REALITY_WAN",
            "AWGM_TG_MTPROTO_WAN_EXTRA",
            "AWGM_TG_MTPROTO_WAN_OTHER",
            "AWGM_INGRESS_WAN",
            "foreign",
            "custom",
        ] {
            assert!(!d.contains(untouched), "затронуто чужое правило {untouched}: {d}");
        }
    }

    // 2. Закрытие: хук обязан быть удалён с диска ДО выполнения `iptables -D`,
    //    плюс проверяем fallback `-w 5` -> `-w` -> без `-w`.
    let hook_path_close = hook_path.clone();
    let close_events: Rc<RefCell<Vec<String>>> =
        Rc::new(RefCell::new(Vec::new()));
    let close_events_ref = close_events.clone();
    let mgr_close = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(move |cmd| {
            if cmd.args.first().map(String::as_str) == Some("-w") {
                return fail_out(2, "", "iptables: unrecognized option '-w'");
            }
            match cmd.args.first().map(String::as_str) {
                Some("-S") if cmd.args.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                    assert!(
                        !hook_path_close.exists(),
                        "хук должен быть удалён до очистки iptables"
                    );
                    ok_out(
                        "-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                    )
                }
                Some("-S") => ok_out("-P INPUT DROP\n"),
                Some("-D") => {
                    close_events_ref.borrow_mut().push(cmd.args.join(" "));
                    ok_out("")
                }
                _ => ok_out(""),
            }
        }),
        PortPolicy::go_reference_reserved(),
    );
    assert_eq!(
        mgr_close.sync(0, false).unwrap(),
        WanFirewallSyncOutcome::Closed
    );
    assert!(!hook_path.exists());
    assert_eq!(close_events.borrow().len(), 1);
    assert!(close_events.borrow()[0].starts_with("-D _NDM_IP_PUBLIC"));

    // 3. Недопустимый порт 22 и зарезервированный порт 8085: хук не создаётся, старый удаляется,
    //    правила чистятся, возвращается InvalidDirectPort.
    for bad_port in [22u16, 8085] {
        fs::write(&hook_path, render_direct_wan_hook(8443)).unwrap();
        let mgr_bad = WanFirewallManager::new(
            layout.clone(),
            FakeRunner::new(|cmd| {
                let core = strip_iptables_wait(&cmd.args);
                if core == ["-S", "INPUT"] {
                    return ok_out(
                        "-A INPUT -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                    );
                }
                if core.first().map(String::as_str) == Some("-S") {
                    return ok_out("");
                }
                ok_out("")
            }),
            PortPolicy::go_reference_reserved(),
        );
        assert!(matches!(
            mgr_bad.sync(bad_port, true),
            Err(WanFirewallError::InvalidDirectPort { .. })
        ));
        assert!(
            !hook_path.exists(),
            "при отказе порта {bad_port} хук обязан быть удалён"
        );
        assert!(
            mgr_bad
                .runner()
                .calls()
                .iter()
                .any(|c| strip_iptables_wait(&c.args).first().map(String::as_str) == Some("-D")),
            "при отказе порта {bad_port} устаревшее правило обязано быть удалено"
        );
    }
}

// B47, B48, B49: откат неудавшейся установки (свежая установка, отсутствие _NDM_IP_PUBLIC,
// частичный сбой при смене порта 8443 -> 9443) и проброс ошибок очистки.
#[test]
fn b47_b48_b49_failed_install_rollback_no_chain_advice_and_cleanup_error_propagation() {
    let tmp = TempDir::new("failed-install");
    let nf_dir = tmp.path().join("netfilter.d");
    fs::create_dir_all(&nf_dir).unwrap();
    let layout =
        WanFirewallLayout::isolated(&nf_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
            .unwrap();
    let hook_path = layout.hook_path();

    // 1. Свежая установка (closed -> 8443): хук падает после частичной вставки на eth3 ->
    //    новый хук удаляется, частичное правило на eth3 чистится.
    let partial_inserted = Rc::new(RefCell::new(false));
    let partial_deleted = Rc::new(RefCell::new(Vec::<String>::new()));
    let pi_ref = partial_inserted.clone();
    let pd_ref = partial_deleted.clone();

    let mgr_fresh_fail = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(move |cmd| {
            if cmd.program == Path::new("/bin/sh") {
                *pi_ref.borrow_mut() = true;
                return fail_out(1, "FAILED to apply WAN firewall rule for tcp/8443", "");
            }
            let core = strip_iptables_wait(&cmd.args);
            match core.first().map(String::as_str) {
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                    ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n-A _NDM_INPUT -i ppp0 -j _NDM_IP_PUBLIC\n")
                }
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                    if *pi_ref.borrow() {
                        ok_out("-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n")
                    } else {
                        ok_out("-P _NDM_IP_PUBLIC RETURN\n")
                    }
                }
                Some("-S") => ok_out("-P INPUT DROP\n"),
                Some("-D") => {
                    pd_ref.borrow_mut().push(core.join(" "));
                    ok_out("")
                }
                _ => ok_out(""),
            }
        }),
        PortPolicy::default(),
    );

    let err = mgr_fresh_fail.sync(8443, true).unwrap_err();
    assert!(matches!(
        err,
        WanFirewallError::HookExecFailed {
            rollback_error: None,
            ..
        }
    ));
    assert!(
        !hook_path.exists(),
        "новый хук обязан быть удалён после провала свежей установки"
    );
    assert_eq!(partial_deleted.borrow().len(), 1);
    assert!(partial_deleted.borrow()[0].contains("--dport 8443"));

    // 2. Отсутствие цепочки _NDM_IP_PUBLIC -> NoPublicChain с советом и удалением нового хука (B49).
    let mgr_no_chain = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(|cmd| {
            if cmd.program == Path::new("/bin/sh") {
                return fail_out(1, "нет цепочки _NDM_IP_PUBLIC", "");
            }
            let core = strip_iptables_wait(&cmd.args);
            if core == ["-S", "_NDM_IP_PUBLIC"] {
                return fail_out(1, "", "iptables: No chain/target/match by that name.");
            }
            ok_out("")
        }),
        PortPolicy::default(),
    );
    let err = mgr_no_chain.sync(8443, true).unwrap_err();
    assert!(err.is_no_public_chain());
    assert_eq!(err, WanFirewallError::NoPublicChain);
    assert!(err.to_string().contains("снимите прямой адрес или выберите веб-мост"));
    assert!(
        !hook_path.exists(),
        "новый хук не должен оставаться на диске при отсутствии _NDM_IP_PUBLIC"
    );

    // 3. Смена порта 8443 -> 9443: хук для 9443 падает после частичной вставки ->
    //    хук восстановлен на PORT="8443", частичное правило 9443 удалено, правило 8443 не тронуто!
    let prev_hook_body = render_direct_wan_hook(8443);
    fs::write(&hook_path, &prev_hook_body).unwrap();
    let port_change_dels = Rc::new(RefCell::new(Vec::<String>::new()));
    let pcd_ref = port_change_dels.clone();

    let mgr_change_fail = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(move |cmd| {
            if cmd.program == Path::new("/bin/sh") {
                return fail_out(1, "partial failure on ppp0", "");
            }
            let core = strip_iptables_wait(&cmd.args);
            match core.first().map(String::as_str) {
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                    ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n-A _NDM_INPUT -i ppp0 -j _NDM_IP_PUBLIC\n")
                }
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                    ok_out(
                        "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n\
                         -A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                    )
                }
                Some("-S") => ok_out("-P INPUT DROP\n"),
                Some("-D") => {
                    pcd_ref.borrow_mut().push(core.join(" "));
                    ok_out("")
                }
                _ => ok_out(""),
            }
        }),
        PortPolicy::default(),
    );

    assert!(matches!(
        mgr_change_fail.sync(9443, true),
        Err(WanFirewallError::HookExecFailed {
            rollback_error: None,
            ..
        })
    ));
    assert_eq!(
        fs::read_to_string(&hook_path).unwrap(),
        prev_hook_body,
        "хук обязан вернуться к прежнему порту 8443"
    );
    assert_eq!(port_change_dels.borrow().len(), 1);
    assert!(port_change_dels.borrow()[0].contains("--dport 9443"));
    assert!(!port_change_dels.borrow()[0].contains("--dport 8443"));

    // 4. Ошибки очистки (iptables -D и не-NoSuchChain ошибка чтения iptables -S) пробрасываются (B48).
    let mgr_del_fail = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(|cmd| {
            let core = strip_iptables_wait(&cmd.args);
            match core.first().map(String::as_str) {
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                    ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n")
                }
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                    ok_out("-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n")
                }
                Some("-S") => ok_out("-P INPUT DROP\n"),
                Some("-D") => fail_out(1, "", "iptables: Resource temporarily unavailable"),
                _ => ok_out(""),
            }
        }),
        PortPolicy::default(),
    );
    assert!(matches!(
        mgr_del_fail.sync(9443, true),
        Err(WanFirewallError::CleanupFailed { ref details }) if details.contains("_NDM_IP_PUBLIC")
    ));
    assert!(matches!(
        mgr_del_fail.sync(0, false),
        Err(WanFirewallError::CleanupFailed { ref details }) if details.contains("_NDM_IP_PUBLIC")
    ));

    let mgr_read_fail = WanFirewallManager::new(
        layout,
        FakeRunner::new(|cmd| {
            let core = strip_iptables_wait(&cmd.args);
            if core == ["-S", "_NDM_IP_PUBLIC"] {
                return fail_out(4, "", "Another app is currently holding the xtables lock.");
            }
            ok_out("")
        }),
        PortPolicy::default(),
    );
    assert!(matches!(
        mgr_read_fail.sync(0, false),
        Err(WanFirewallError::CleanupFailed { ref details }) if details.contains("xtables lock")
    ));
}

// B52: живое зондирование через WanFirewallManager::probe_port с проверкой fallback -w и
// отклонением всех широких/не-WAN/отрицательных/суженных правил.
#[test]
fn b52_real_probe_port_states_and_broad_accept_rejection() {
    let tmp = TempDir::new("probe");
    let nf_dir = tmp.path().join("netfilter.d");
    fs::create_dir_all(&nf_dir).unwrap();
    let layout =
        WanFirewallLayout::isolated(&nf_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
            .unwrap();

    // 1. Нет цепочки _NDM_IP_PUBLIC -> Closed (без ошибки).
    let mgr_no_pub = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(|_| fail_out(1, "", "iptables: No chain/target/match by that name.")),
        PortPolicy::default(),
    );
    assert_eq!(
        mgr_no_pub.probe_port(8443).unwrap(),
        DirectWanFirewallState::Closed
    );

    // 2. _NDM_IP_PUBLIC есть, но _NDM_INPUT отсутствует -> ProbeFailed (Unknown).
    let mgr_no_in = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(|cmd| {
            let core = strip_iptables_wait(&cmd.args);
            if core == ["-S", "_NDM_IP_PUBLIC"] {
                return ok_out(
                    "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                );
            }
            fail_out(1, "", "iptables: No chain/target/match by that name.")
        }),
        PortPolicy::default(),
    );
    assert!(matches!(
        mgr_no_in.probe_port(8443),
        Err(WanFirewallError::ProbeFailed { .. })
    ));

    // 3. Fallback без -w + точное правило на активном WAN -> Open.
    let mgr_fallback_open = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(|cmd| {
            if cmd.args.first().map(String::as_str) == Some("-w") {
                return fail_out(2, "", "unknown option -w");
            }
            if cmd.args == ["-S", "_NDM_IP_PUBLIC"] {
                return ok_out(
                    "-A _NDM_IP_PUBLIC -i ppp0 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                );
            }
            ok_out("-A _NDM_INPUT -i ppp0 -j _NDM_IP_PUBLIC\n")
        }),
        PortPolicy::default(),
    );
    assert_eq!(
        mgr_fallback_open.probe_port(8443).unwrap(),
        DirectWanFirewallState::Open
    );

    // 4. Широкие, не-WAN, масочные (+), отрицательные и суженные правила обязаны давать Closed.
    for bad_rule in [
        "-A _NDM_IP_PUBLIC -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
        "-A INPUT -i ppp0 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i + -p tcp -m tcp --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i ppp+ -p tcp -m tcp --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i br0 -p tcp -m tcp --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i br1 -p tcp -m tcp --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i opkgtun10 -p tcp -m tcp --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i ppp0 -s 192.168.1.0/24 -p tcp -m tcp --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i ppp0 -p tcp -m tcp ! --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC -i ppp0 ! -p tcp --dport 8443 -j ACCEPT\n",
        "-A _NDM_IP_PUBLIC ! -i ppp0 -p tcp --dport 8443 -j ACCEPT\n",
    ] {
        let rule_owned = bad_rule.to_owned();
        let mgr_bad_rule = WanFirewallManager::new(
            layout.clone(),
            FakeRunner::new(move |cmd| {
                let core = strip_iptables_wait(&cmd.args);
                if core == ["-S", "_NDM_IP_PUBLIC"] {
                    return ok_out(&rule_owned);
                }
                ok_out("-A _NDM_INPUT -i ppp0 -j _NDM_IP_PUBLIC\n")
            }),
            PortPolicy::default(),
        );
        assert_eq!(
            mgr_bad_rule.probe_port(8443).unwrap(),
            DirectWanFirewallState::Closed,
            "недопустимое/широкое правило не должно считаться Open: {bad_rule}"
        );
    }
}

struct MockRuntime {
    state: DirectRuntimeState,
    applied_port: u16,
    fail_apply: Option<String>,
    fail_readiness: Option<String>,
    log: Rc<RefCell<Vec<String>>>,
}

impl MockRuntime {
    fn new(log: Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            state: DirectRuntimeState::default(),
            applied_port: 0,
            fail_apply: None,
            fail_readiness: None,
            log,
        }
    }
}

impl DirectRuntimeController for MockRuntime {
    fn capture_state(&self) -> DirectRuntimeState {
        self.state
    }

    fn apply_config(&mut self, cfg: &TelegramConfig) -> Result<(), String> {
        self.log.borrow_mut().push(format!(
            "runtime.apply:enabled={},port={}",
            cfg.enabled,
            cfg.effective_direct_port()
        ));
        if let Some(err) = &self.fail_apply {
            return Err(err.clone());
        }
        self.state = DirectRuntimeState {
            direct_running: cfg.is_direct_enabled(),
            raw_running: cfg.is_raw_enabled(),
            web_running: cfg.is_web_enabled(),
        };
        self.applied_port = if cfg.is_direct_enabled() {
            cfg.effective_direct_port()
        } else {
            0
        };
        Ok(())
    }

    fn check_readiness(&self, cfg: &TelegramConfig) -> Result<(), String> {
        self.log.borrow_mut().push(format!(
            "runtime.ready:enabled={},port={}",
            cfg.enabled,
            cfg.effective_direct_port()
        ));
        if let Some(err) = &self.fail_readiness {
            return Err(err.clone());
        }
        Ok(())
    }

    fn restore_config(
        &mut self,
        prev: &TelegramConfig,
        prior: DirectRuntimeState,
    ) -> Result<(), String> {
        self.log.borrow_mut().push(format!(
            "runtime.restore:direct={},web={},port={}",
            prior.direct_running,
            prior.web_running,
            prev.effective_direct_port()
        ));
        // B13: не поднимать исполнителей, которые не работали до перехода.
        self.state = prior;
        self.applied_port = if prior.direct_running {
            prev.effective_direct_port()
        } else {
            0
        };
        Ok(())
    }
}

struct MockFirewall {
    calls: Vec<(u16, bool)>,
    fail_on_port: Option<u16>,
    fail_always: Option<WanFirewallError>,
    log: Rc<RefCell<Vec<String>>>,
}

impl MockFirewall {
    fn new(log: Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            calls: Vec::new(),
            fail_on_port: None,
            fail_always: None,
            log,
        }
    }
}

impl WanFirewallSync for MockFirewall {
    fn sync_direct_wan(
        &mut self,
        port: u16,
        enabled: bool,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        self.calls.push((port, enabled));
        self.log
            .borrow_mut()
            .push(format!("fw.sync:{port}/{enabled}"));
        if let Some(err) = &self.fail_always {
            return Err(err.clone());
        }
        if enabled && self.fail_on_port == Some(port) {
            return Err(WanFirewallError::HookExecFailed {
                reason: format!("xtables lock on {port}"),
                rollback_error: None,
            });
        }
        if enabled {
            Ok(WanFirewallSyncOutcome::Opened { port })
        } else {
            Ok(WanFirewallSyncOutcome::Closed)
        }
    }
}

fn direct_cfg(enabled: bool, scenario: Scenario, host: &str, port: u16) -> TelegramConfig {
    TelegramConfig {
        enabled,
        scenario,
        direct_host: host.to_owned(),
        direct_port: port,
        ..TelegramConfig::default()
    }
}

// B6, B7, B9, B12, B13, B44, B50, B51: порядок перехода прямого порта, полный откат на сбое открытия
// или сохранения, сохранение остановленных воркеров (B13), неблокирующий сбой при закрытии.
#[test]
fn b6_b7_b9_b12_b13_b44_b50_b51_direct_port_transition_ordering_and_rollback() {
    let policy = PortPolicy::go_reference_reserved();

    // 1. B6: сохранённый недопустимый порт (443) отклоняется ДО любых вызовов runtime/firewall/commit.
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut rt = MockRuntime::new(log.clone());
    let mut fw = MockFirewall::new(log.clone());
    let old_bad = direct_cfg(false, Scenario::Dual, "203.0.113.10", 443);
    let next_start = direct_cfg(true, Scenario::Dual, "203.0.113.10", 443);
    let err = apply_direct_port_transition(&old_bad, &next_start, &policy, &mut rt, &mut fw, |_| {
        panic!("commit не должен вызываться при отказе валидации")
    })
    .unwrap_err();
    assert!(matches!(
        err,
        DirectPortTransitionError::InvalidPort(PortError::StoredInvalidDirectPort { .. })
    ));
    assert!(err.to_string().contains("Смените прямой порт MTProto"));
    assert!(log.borrow().is_empty());

    // 2. B7: тот же сохранённый порт 443 не мешает уйти в cdn_http или остановиться.
    let next_cdn = direct_cfg(true, Scenario::CdnHttp, "203.0.113.10", 443);
    let mut committed = false;
    let rep = apply_direct_port_transition(&old_bad, &next_cdn, &policy, &mut rt, &mut fw, |_| {
        committed = true;
        Ok(())
    })
    .unwrap();
    assert!(committed);
    assert_eq!(rep.wan_outcome, Some(WanFirewallSyncOutcome::Closed));
    assert_eq!(fw.calls, vec![(0, false)]);

    // 3. Строгий порядок успешного перехода: runtime.apply -> runtime.ready -> fw.sync -> commit.
    log.borrow_mut().clear();
    fw.calls.clear();
    let old_off = direct_cfg(false, Scenario::DirectFakeTls, "203.0.113.10", 8443);
    let next_8443 = direct_cfg(true, Scenario::DirectFakeTls, "203.0.113.10", 8443);
    let log_commit = log.clone();
    let rep_open = apply_direct_port_transition(
        &old_off,
        &next_8443,
        &policy,
        &mut rt,
        &mut fw,
        |cfg| {
            log_commit
                .borrow_mut()
                .push(format!("commit:port={}", cfg.effective_direct_port()));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        rep_open.wan_outcome,
        Some(WanFirewallSyncOutcome::Opened { port: 8443 })
    );
    assert!(rep_open.direct_wan_error.is_none());
    assert_eq!(
        *log.borrow(),
        vec![
            "runtime.apply:enabled=true,port=8443",
            "runtime.ready:enabled=true,port=8443",
            "fw.sync:8443/true",
            "commit:port=8443",
        ]
    );

    // 4. B12, B50: сбой WAN-файрвола при смене порта 8443 -> 9443 откатывает runtime и файрвол
    //    в точной последовательности [(9443, true), (8443, true)], без commit.
    log.borrow_mut().clear();
    fw.calls.clear();
    fw.fail_on_port = Some(9443);
    let next_9443 = direct_cfg(true, Scenario::DirectFakeTls, "203.0.113.10", 9443);
    let err = apply_direct_port_transition(
        &next_8443,
        &next_9443,
        &policy,
        &mut rt,
        &mut fw,
        |_| panic!("commit не должен вызываться после сбоя открытия WAN"),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        DirectPortTransitionError::WanFirewallOpen { port: 9443, .. }
    ));
    assert!(err.to_string().contains("открыть порт MTProto на WAN"));
    assert!(err.rollback_errors().is_empty());
    assert_eq!(fw.calls, vec![(9443, true), (8443, true)]);
    assert_eq!(rt.applied_port, 8443);
    assert!(rt.state.direct_running);

    // 5. B12, B13, B50: сбой первичного открытия (disabled -> 9443) не поднимает остановленный
    //    воркер при откате и закрывает WAN (0, false).
    let mut rt_stopped = MockRuntime::new(log.clone());
    rt_stopped.state = DirectRuntimeState {
        direct_running: false,
        raw_running: false,
        web_running: true,
    };
    fw.calls.clear();
    let err = apply_direct_port_transition(
        &old_off,
        &next_9443,
        &policy,
        &mut rt_stopped,
        &mut fw,
        |_| panic!("commit не должен вызываться"),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        DirectPortTransitionError::WanFirewallOpen { port: 9443, .. }
    ));
    assert_eq!(fw.calls, vec![(9443, true), (0, false)]);
    assert!(!rt_stopped.state.direct_running);
    assert!(rt_stopped.state.web_running);

    // 6. B12: сбой apply_config и сбой readiness откатывают runtime и НЕ трогают WAN-файрвол.
    fw.calls.clear();
    fw.fail_on_port = None;
    rt.fail_apply = Some("address already in use".to_owned());
    let err = apply_direct_port_transition(
        &next_8443,
        &next_9443,
        &policy,
        &mut rt,
        &mut fw,
        |_| panic!("commit не должен вызываться"),
    )
    .unwrap_err();
    assert!(matches!(err, DirectPortTransitionError::RuntimeApply { .. }));
    assert!(fw.calls.is_empty());
    assert_eq!(rt.applied_port, 8443);
    rt.fail_apply = None;

    rt.fail_readiness = Some("listener not ready".to_owned());
    let err = apply_direct_port_transition(
        &next_8443,
        &next_9443,
        &policy,
        &mut rt,
        &mut fw,
        |_| panic!("commit не должен вызываться"),
    )
    .unwrap_err();
    assert!(matches!(err, DirectPortTransitionError::Readiness { .. }));
    assert!(fw.calls.is_empty());
    assert_eq!(rt.applied_port, 8443);
    rt.fail_readiness = None;

    // 7. B12: сбой commit после успешного открытия 9443 откатывает И runtime, И WAN-файрвол обратно на 8443.
    fw.calls.clear();
    let err = apply_direct_port_transition(
        &next_8443,
        &next_9443,
        &policy,
        &mut rt,
        &mut fw,
        |_| Err("no space left on flash".to_owned()),
    )
    .unwrap_err();
    assert!(matches!(err, DirectPortTransitionError::Commit { .. }));
    assert!(err.rollback_errors().is_empty());
    assert_eq!(fw.calls, vec![(9443, true), (8443, true)]);
    assert_eq!(rt.applied_port, 8443);

    // 8. B9, B51: сбой WAN-файрвола при закрытии (очистка direct_host / переход на cdn_http / stop)
    //    НЕ блокирует операцию, сохраняет конфиг и отражается в direct_wan_error;
    //    следующая успешная событийная сверка очищает ошибку.
    fw.calls.clear();
    fw.fail_always = Some(WanFirewallError::CleanupFailed {
        details: "xtables lock".to_owned(),
    });
    let cleared_host = direct_cfg(true, Scenario::DirectFakeTls, "", 8443);
    let mut saved_cleared = false;
    let rep_close = apply_direct_port_transition(
        &next_8443,
        &cleared_host,
        &policy,
        &mut rt,
        &mut fw,
        |_| {
            saved_cleared = true;
            Ok(())
        },
    )
    .unwrap();
    assert!(saved_cleared);
    assert!(rep_close.wan_outcome.is_none());
    assert!(
        rep_close
            .direct_wan_error
            .as_deref()
            .is_some_and(|m| m.contains("xtables lock"))
    );

    fw.fail_always = None;
    let rep_reconciled = reconcile_direct_wan(&cleared_host, &mut fw);
    assert_eq!(
        rep_reconciled.wan_outcome,
        Some(WanFirewallSyncOutcome::Closed)
    );
    assert!(rep_reconciled.direct_wan_error.is_none());
}

// B44, B51, B106, B107, B109: сходимость на старте, откат при сбое готовности на старте,
// неблокирующий сбой WAN на загрузке и явное снятие при сбросе/удалении.
#[test]
fn b44_b51_b106_b107_b109_startup_convergence_reconcile_and_teardown() {
    let log = Rc::new(RefCell::new(Vec::new()));

    // 1. B44, B106: выключенный конфиг на старте не запускает исполнителей и снимает остаточный WAN.
    let mut rt = MockRuntime::new(log.clone());
    let mut fw = MockFirewall::new(log.clone());
    let disabled = direct_cfg(false, Scenario::Dual, "203.0.113.10", 8443);
    let rep = converge_direct_on_start(&disabled, &mut rt, &mut fw).unwrap();
    assert_eq!(rep.wan_outcome, Some(WanFirewallSyncOutcome::Closed));
    assert!(!rt.state.any_running());
    assert_eq!(fw.calls, vec![(0, false)]);

    // 2. B107: при сбое готовности на старте поднятые исполнители останавливаются, а WAN закрывается.
    let enabled = direct_cfg(true, Scenario::DirectFakeTls, "203.0.113.10", 8443);
    fw.calls.clear();
    rt.fail_readiness = Some("direct socket dead".to_owned());
    let err = converge_direct_on_start(&enabled, &mut rt, &mut fw).unwrap_err();
    assert!(matches!(err, DirectPortTransitionError::Readiness { .. }));
    assert!(!rt.state.any_running());
    assert_eq!(fw.calls, vec![(0, false)]);

    // 3. B51: на загрузке WAN ещё не поднят -> старт проходит, ошибка видна в direct_wan_error;
    //    последующая событийная сверка (iface.changed) открывает порт и очищает ошибку.
    rt.fail_readiness = None;
    fw.calls.clear();
    fw.fail_always = Some(WanFirewallError::HookExecFailed {
        reason: "нет активного WAN-интерфейса".to_owned(),
        rollback_error: None,
    });
    let boot_rep = converge_direct_on_start(&enabled, &mut rt, &mut fw).unwrap();
    assert!(rt.state.direct_running);
    assert!(
        boot_rep
            .direct_wan_error
            .as_deref()
            .is_some_and(|m| m.contains("нет активного WAN-интерфейса"))
    );

    fw.fail_always = None;
    let recovered = reconcile_direct_wan(&enabled, &mut fw);
    assert_eq!(
        recovered.wan_outcome,
        Some(WanFirewallSyncOutcome::Opened { port: 8443 })
    );
    assert!(recovered.direct_wan_error.is_none());

    // 4. B109: явное снятие при сбросе или удалении модуля.
    fw.calls.clear();
    assert_eq!(
        teardown_direct_wan(&mut fw).unwrap(),
        WanFirewallSyncOutcome::Closed
    );
    assert_eq!(fw.calls, vec![(0, false)]);
}

// B45, B46, B47, B48, B52: сквозной прогон реального SystemCommandRunner в изолированном temp dir
// с fake `iptables` (без обращения к хостовому `/opt/etc/ndm/netfilter.d` и реальному `iptables`).
#[cfg(unix)]
#[test]
fn b45_b46_b47_b48_system_runner_end_to_end_isolated_lifecycle() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new("e2e-sys");
    let nf_dir = tmp.path().join("netfilter.d");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&nf_dir).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();

    let pub_state = tmp.path().join("pub.rules");
    let input_state = tmp.path().join("input.rules");
    let fail_port_flag = tmp.path().join("fail_10443.flag");
    let fake_ipt = bin_dir.join("iptables");

    fs::write(
        &input_state,
        "-P INPUT DROP\n\
         -A INPUT -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n\
         -A INPUT -p tcp -m tcp --dport 2053 -m comment --comment AWGM_REALITY_WAN -j ACCEPT\n",
    )
    .unwrap();
    fs::write(
        &pub_state,
        "-P _NDM_IP_PUBLIC RETURN\n\
         -A _NDM_IP_PUBLIC -p tcp -m tcp --dport 9009 -m comment --comment AWGM_INGRESS_WAN -j ACCEPT\n",
    )
    .unwrap();

    // Изолированный fake iptables с состоянием цепочек на файлах в temp dir.
    let fake_ipt_script = format!(
        r#"#!/bin/sh
PUB="{pub_state}"
INP="{input_state}"
FAIL_FLAG="{fail_flag}"

if [ "$1" = "-w" ]; then
    shift
    case "$1" in
        [0-9]*) shift ;;
    esac
fi

case "$1" in
    -L)
        [ "$2" = "_NDM_IP_PUBLIC" ] && exit 0
        exit 1
        ;;
    -S)
        case "$2" in
            _NDM_INPUT)
                cat <<'EOF'
-N _NDM_INPUT
-A _NDM_INPUT -i eth3 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i ppp0 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
-A _NDM_INPUT -i br0 -m ndmslin --slin 1 (private) -j _NDM_IP_PRIVATE
-A _NDM_INPUT -i opkgtun10 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC
EOF
                exit 0
                ;;
            _NDM_IP_PUBLIC)
                cat "$PUB"
                exit 0
                ;;
            INPUT)
                cat "$INP"
                exit 0
                ;;
        esac
        echo "iptables: No chain/target/match by that name." >&2
        exit 1
        ;;
    -C)
        shift
        rule="-A $*"
        grep -Fxq -e "$rule" "$PUB"
        exit $?
        ;;
    -I)
        shift
        chain="$1"
        shift
        case "$1" in
            [0-9]*) shift ;;
        esac
        if [ -f "$FAIL_FLAG" ]; then
            case " $* " in
                *" --dport 10443 "*)
                    case " $* " in
                        *" -i ppp0 "*) exit 1 ;;
                    esac
                    ;;
            esac
        fi
        rule="-A $chain $*"
        if [ "$chain" = "_NDM_IP_PUBLIC" ]; then
            echo "$rule" >> "$PUB"
            exit 0
        fi
        exit 1
        ;;
    -D)
        shift
        chain="$1"
        shift
        rule="-A $chain $*"
        target="$PUB"
        [ "$chain" = "INPUT" ] && target="$INP"
        tmpf="${{target}}.tmp"
        grep -Fxv -e "$rule" "$target" > "$tmpf" || true
        mv "$tmpf" "$target"
        exit 0
        ;;
esac
exit 1
"#,
        pub_state = pub_state.display(),
        input_state = input_state.display(),
        fail_flag = fail_port_flag.display(),
    );
    fs::write(&fake_ipt, fake_ipt_script).unwrap();
    fs::set_permissions(&fake_ipt, fs::Permissions::from_mode(0o755)).unwrap();

    // Заглушки для insmod и logger в изолированном bin_dir, чтобы тест не касался syslog/модулей ядра.
    for stub_name in ["insmod", "logger"] {
        let stub_path = bin_dir.join(stub_name);
        fs::write(&stub_path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&stub_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Обёртка для /bin/sh, перехватывающая только запуск нашего хука и подставляющая
    // изолированный PATH/IPTABLES без обращения к хостовому /opt/sbin/iptables.
    let fake_sh = bin_dir.join("isolated-sh");
    let fake_sh_script = format!(
        r##"#!/bin/sh
export PATH="{bin_dir}:/usr/bin:/bin:/opt/bin:/opt/usr/bin"
hook="$1"
tmp_hook="{tmp_dir}/exec-hook.sh"
sed -e 's#^IPTABLES=/opt/sbin/iptables$#IPTABLES="{ipt}"#' -e 's#^\[ -x "\$IPTABLES" \] || IPTABLES=iptables$##' "$hook" > "$tmp_hook"
exec /bin/sh "$tmp_hook"
"##,
        bin_dir = bin_dir.display(),
        tmp_dir = tmp.path().display(),
        ipt = fake_ipt.display(),
    );
    fs::write(&fake_sh, fake_sh_script).unwrap();
    fs::set_permissions(&fake_sh, fs::Permissions::from_mode(0o755)).unwrap();

    let layout = WanFirewallLayout::isolated(&nf_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, &fake_ipt)
        .unwrap()
        .with_sh_bin(&fake_sh);
    let mgr = WanFirewallManager::with_system_runner(layout.clone(), PortPolicy::default());

    // 1. Открыть 8443 -> хук 0755, правила на eth3 и ppp0, старое правило в INPUT удалено,
    //    чужие AWGM_REALITY_WAN и AWGM_INGRESS_WAN сохранены.
    assert_eq!(
        mgr.sync(8443, true).unwrap(),
        WanFirewallSyncOutcome::Opened { port: 8443 }
    );
    assert_eq!(mgr.probe_port(8443).unwrap(), DirectWanFirewallState::Open);
    assert_eq!(mgr.probe_port(9443).unwrap(), DirectWanFirewallState::Closed);
    let inp_after_open = fs::read_to_string(&input_state).unwrap();
    assert!(!inp_after_open.contains(DIRECT_WAN_RULE_LABEL));
    assert!(inp_after_open.contains("AWGM_REALITY_WAN"));

    // 2. Сменить порт 8443 -> 9443 -> 9443 открыт, 8443 закрыт.
    assert_eq!(
        mgr.sync(9443, true).unwrap(),
        WanFirewallSyncOutcome::Opened { port: 9443 }
    );
    assert_eq!(mgr.probe_port(9443).unwrap(), DirectWanFirewallState::Open);
    assert_eq!(mgr.probe_port(8443).unwrap(), DirectWanFirewallState::Closed);

    // 3. Провал смены порта 9443 -> 10443 (eth3 вставился, ppp0 упал):
    //    хук откатывается на 9443, частичное правило 10443 на eth3 удалено, 9443 остаётся Open!
    fs::write(&fail_port_flag, "1").unwrap();
    assert!(matches!(
        mgr.sync(10443, true),
        Err(WanFirewallError::HookExecFailed {
            rollback_error: None,
            ..
        })
    ));
    assert!(
        fs::read_to_string(layout.hook_path())
            .unwrap()
            .contains(r#"PORT="9443""#)
    );
    assert_eq!(mgr.probe_port(9443).unwrap(), DirectWanFirewallState::Open);
    assert_eq!(
        mgr.probe_port(10443).unwrap(),
        DirectWanFirewallState::Closed
    );

    // 4. Закрыть WAN -> хук удалён, все правила AWGM_TG_MTPROTO_WAN сняты, чужие не тронуты.
    assert_eq!(mgr.sync(0, false).unwrap(), WanFirewallSyncOutcome::Closed);
    assert!(!layout.hook_path().exists());
    assert_eq!(mgr.probe_port(9443).unwrap(), DirectWanFirewallState::Closed);
    assert!(
        fs::read_to_string(&pub_state)
            .unwrap()
            .contains("AWGM_INGRESS_WAN")
    );
}

// Регрессии B46, B48: утрата владения хуком или каталогом между проверкой и записью/откатом,
// симлинки в родительских каталогах и гарантированная очистка частичных правил при сбое восстановления хука.
#[test]
fn b46_b48_rollback_rejects_lost_ownership_and_cleans_partial_rules() {
    let tmp = TempDir::new("lost-ownership");
    let nf_dir = tmp.path().join("netfilter.d");
    fs::create_dir_all(&nf_dir).unwrap();
    let layout =
        WanFirewallLayout::isolated(&nf_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
            .unwrap();
    let hook_path = layout.hook_path();

    // 1. Смена порта 8443 -> 9443: во время падающего exec_hook хук подменён чужим файлом.
    //    Откат обязан отклонить утрату владения, НЕ затирать чужой файл, но ВСЁ РАВНО удалить частичное правило 9443.
    fs::write(&hook_path, render_direct_wan_hook(8443)).unwrap();
    let foreign_body = "#!/bin/sh\necho admin-took-over\n";
    let dels_foreign = Rc::new(RefCell::new(Vec::<String>::new()));
    let dels_foreign_ref = dels_foreign.clone();
    let hp_foreign = hook_path.clone();

    let mgr_foreign_mid = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(move |cmd| {
            if cmd.program == Path::new("/bin/sh") {
                fs::write(&hp_foreign, foreign_body).unwrap();
                return fail_out(1, "failed on ppp0", "");
            }
            let core = strip_iptables_wait(&cmd.args);
            match core.first().map(String::as_str) {
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                    ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n-A _NDM_INPUT -i ppp0 -j _NDM_IP_PUBLIC\n")
                }
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                    ok_out(
                        "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n\
                         -A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                    )
                }
                Some("-S") => ok_out("-P INPUT DROP\n"),
                Some("-D") => {
                    dels_foreign_ref.borrow_mut().push(core.join(" "));
                    ok_out("")
                }
                _ => ok_out(""),
            }
        }),
        PortPolicy::default(),
    );

    let err = mgr_foreign_mid.sync(9443, true).unwrap_err();
    assert!(matches!(
        err,
        WanFirewallError::HookExecFailed {
            rollback_error: Some(ref msg),
            ..
        } if msg.contains("не принадлежит модулю telegram")
    ));
    assert_eq!(
        fs::read_to_string(&hook_path).unwrap(),
        foreign_body,
        "чужой файл, подменивший хук, не должен перезаписываться при откате"
    );
    assert_eq!(dels_foreign.borrow().len(), 1);
    assert!(dels_foreign.borrow()[0].contains("--dport 9443"));
    assert!(!dels_foreign.borrow()[0].contains("--dport 8443"));
    fs::remove_file(&hook_path).unwrap();

    // 2. Свежая установка (closed -> 8443): во время падающего exec_hook хук подменён чужим файлом.
    //    Чужой файл НЕ удаляется, но частичное правило 8443 ВСЁ РАВНО удаляется.
    let dels_fresh = Rc::new(RefCell::new(Vec::<String>::new()));
    let dels_fresh_ref = dels_fresh.clone();
    let hp_fresh = hook_path.clone();
    let mgr_fresh_foreign = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(move |cmd| {
            if cmd.program == Path::new("/bin/sh") {
                fs::write(&hp_fresh, foreign_body).unwrap();
                return fail_out(1, "failed on ppp0", "");
            }
            let core = strip_iptables_wait(&cmd.args);
            match core.first().map(String::as_str) {
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                    ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n")
                }
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                    ok_out("-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n")
                }
                Some("-S") => ok_out("-P INPUT DROP\n"),
                Some("-D") => {
                    dels_fresh_ref.borrow_mut().push(core.join(" "));
                    ok_out("")
                }
                _ => ok_out(""),
            }
        }),
        PortPolicy::default(),
    );

    let err = mgr_fresh_foreign.sync(8443, true).unwrap_err();
    assert!(matches!(
        err,
        WanFirewallError::HookExecFailed {
            rollback_error: Some(_),
            ..
        }
    ));
    assert_eq!(fs::read_to_string(&hook_path).unwrap(), foreign_body);
    assert_eq!(dels_fresh.borrow().len(), 1);
    assert!(dels_fresh.borrow()[0].contains("--dport 8443"));
    fs::remove_file(&hook_path).unwrap();

    // 3. Смена порта 8443 -> 9443: во время exec_hook хук изменён на другое содержимое (PORT="10443")
    //    либо удалён извне -> откат отказывает (OwnershipLost), не затирает 10443 и не воскрешает удалённый,
    //    но ВСЁ РАВНО чистит частичное правило 9443.
    for external_delete in [false, true] {
        fs::write(&hook_path, render_direct_wan_hook(8443)).unwrap();
        let dels_mod = Rc::new(RefCell::new(Vec::<String>::new()));
        let dels_mod_ref = dels_mod.clone();
        let hp_mod = hook_path.clone();
        let other_owned = render_direct_wan_hook(10443);
        let other_owned_clone = other_owned.clone();

        let mgr_mod = WanFirewallManager::new(
            layout.clone(),
            FakeRunner::new(move |cmd| {
                if cmd.program == Path::new("/bin/sh") {
                    if external_delete {
                        fs::remove_file(&hp_mod).unwrap();
                    } else {
                        fs::write(&hp_mod, &other_owned_clone).unwrap();
                    }
                    return fail_out(1, "failed on ppp0", "");
                }
                let core = strip_iptables_wait(&cmd.args);
                match core.first().map(String::as_str) {
                    Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                        ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n")
                    }
                    Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                        ok_out(
                            "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n\
                             -A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                        )
                    }
                    Some("-S") => ok_out("-P INPUT DROP\n"),
                    Some("-D") => {
                        dels_mod_ref.borrow_mut().push(core.join(" "));
                        ok_out("")
                    }
                    _ => ok_out(""),
                }
            }),
            PortPolicy::default(),
        );

        let err = mgr_mod.sync(9443, true).unwrap_err();
        assert!(matches!(
            err,
            WanFirewallError::HookExecFailed {
                rollback_error: Some(ref msg),
                ..
            } if msg.contains("утрачено владение хуком")
        ));
        if external_delete {
            assert!(
                !hook_path.exists(),
                "удалённый извне хук не должен молча пересоздаваться откатом"
            );
        } else {
            assert_eq!(fs::read_to_string(&hook_path).unwrap(), other_owned);
            fs::remove_file(&hook_path).unwrap();
        }
        assert_eq!(dels_mod.borrow().len(), 1);
        assert!(dels_mod.borrow()[0].contains("--dport 9443"));
    }

    // 4. Подмена хука чужим файлом между начальной проверкой и записью (во время чтения _NDM_INPUT):
    //    запись отказывает до переименования и /bin/sh не запускается.
    let hp_race = hook_path.clone();
    let mgr_before_write = WanFirewallManager::new(
        layout.clone(),
        FakeRunner::new(move |cmd| {
            assert_ne!(
                cmd.program,
                Path::new("/bin/sh"),
                "/bin/sh не должен запускаться при подмене хука до записи"
            );
            let core = strip_iptables_wait(&cmd.args);
            if core == ["-S", "_NDM_INPUT"] {
                fs::write(&hp_race, foreign_body).unwrap();
                return ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n");
            }
            ok_out("")
        }),
        PortPolicy::default(),
    );
    assert!(matches!(
        mgr_before_write.sync(8443, true),
        Err(WanFirewallError::ForeignHookFile { .. })
    ));
    assert_eq!(fs::read_to_string(&hook_path).unwrap(), foreign_body);
    fs::remove_file(&hook_path).unwrap();

    // 5. Подмена пути хука каталогом во время exec_hook -> восстановление падает безопасно,
    //    каталог не тронут, частичное правило 9443 удалено.
    fs::write(&hook_path, render_direct_wan_hook(8443)).unwrap();
    let dels_dir = Rc::new(RefCell::new(Vec::<String>::new()));
    let dels_dir_ref = dels_dir.clone();
    let hp_dir = hook_path.clone();
    let mgr_dir_mid = WanFirewallManager::new(
        layout,
        FakeRunner::new(move |cmd| {
            if cmd.program == Path::new("/bin/sh") {
                fs::remove_file(&hp_dir).unwrap();
                fs::create_dir(&hp_dir).unwrap();
                return fail_out(1, "failed on ppp0", "");
            }
            let core = strip_iptables_wait(&cmd.args);
            match core.first().map(String::as_str) {
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                    ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n")
                }
                Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                    ok_out(
                        "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n\
                         -A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                    )
                }
                Some("-S") => ok_out("-P INPUT DROP\n"),
                Some("-D") => {
                    dels_dir_ref.borrow_mut().push(core.join(" "));
                    ok_out("")
                }
                _ => ok_out(""),
            }
        }),
        PortPolicy::default(),
    );
    let err = mgr_dir_mid.sync(9443, true).unwrap_err();
    assert!(matches!(
        err,
        WanFirewallError::HookExecFailed {
            rollback_error: Some(ref msg),
            ..
        } if msg.contains("directory")
    ));
    assert!(hook_path.is_dir());
    assert_eq!(dels_dir.borrow().len(), 1);
    assert!(dels_dir.borrow()[0].contains("--dport 9443"));
    fs::remove_dir(&hook_path).unwrap();

    // 6. Unix-регрессии: симлинк в родительском каталоге (сразу и при подмене перед откатом)
    //    и симлинк по пути хука при откате.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        // 6а. Симлинк в родительском каталоге <tmp>/parent_link/netfilter.d отклоняется до любых операций.
        let real_parent = tmp.path().join("real-parent");
        let real_nf = real_parent.join("netfilter.d");
        fs::create_dir_all(&real_nf).unwrap();
        let parent_link = tmp.path().join("parent-link");
        symlink(&real_parent, &parent_link).unwrap();
        let via_parent_link = parent_link.join("netfilter.d");
        let parent_link_layout = WanFirewallLayout::isolated(
            &via_parent_link,
            DEFAULT_DIRECT_WAN_HOOK_NAME,
            "/fake/iptables",
        )
        .unwrap();
        let mgr_parent_link = WanFirewallManager::new(
            parent_link_layout,
            FakeRunner::new(|_| panic!("при симлинке родительского каталога команды не запускаются")),
            PortPolicy::default(),
        );
        assert!(matches!(
            mgr_parent_link.sync(8443, true),
            Err(WanFirewallError::InvalidNetfilterDir { ref reason, .. })
                if reason.contains("родительский каталог") && reason.contains("символической ссылкой")
        ));
        assert!(matches!(
            mgr_parent_link.sync(0, false),
            Err(WanFirewallError::InvalidNetfilterDir { .. })
        ));
        assert!(matches!(
            mgr_parent_link.probe_port(8443),
            Err(WanFirewallError::ProbeFailed { .. })
        ));
        assert!(!real_nf.join(DEFAULT_DIRECT_WAN_HOOK_NAME).exists());

        // 6б. Подмена родительского каталога на симлинк между установкой и откатом:
        //     откат не пишет в целевой каталог симлинка, сообщает ошибку и ВСЁ РАВНО удаляет частичное правило 9443.
        let swap_parent = tmp.path().join("swap-parent");
        let swap_nf = swap_parent.join("netfilter.d");
        fs::create_dir_all(&swap_nf).unwrap();
        let moved_parent = tmp.path().join("moved-parent");
        let decoy_parent = tmp.path().join("decoy-parent");
        let decoy_nf = decoy_parent.join("netfilter.d");
        fs::create_dir_all(&decoy_nf).unwrap();

        let swap_layout = WanFirewallLayout::isolated(
            &swap_nf,
            DEFAULT_DIRECT_WAN_HOOK_NAME,
            "/fake/iptables",
        )
        .unwrap();
        fs::write(swap_layout.hook_path(), render_direct_wan_hook(8443)).unwrap();

        let dels_swap = Rc::new(RefCell::new(Vec::<String>::new()));
        let dels_swap_ref = dels_swap.clone();

        let mgr_swap_parent = WanFirewallManager::new(
            swap_layout,
            FakeRunner::new(move |cmd| {
                if cmd.program == Path::new("/bin/sh") {
                    fs::rename(&swap_parent, &moved_parent).unwrap();
                    symlink(&decoy_parent, &swap_parent).unwrap();
                    return fail_out(1, "failed on ppp0", "");
                }
                let core = strip_iptables_wait(&cmd.args);
                match core.first().map(String::as_str) {
                    Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                        ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n")
                    }
                    Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                        ok_out(
                            "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n\
                             -A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                        )
                    }
                    Some("-S") => ok_out("-P INPUT DROP\n"),
                    Some("-D") => {
                        dels_swap_ref.borrow_mut().push(core.join(" "));
                        ok_out("")
                    }
                    _ => ok_out(""),
                }
            }),
            PortPolicy::default(),
        );

        let err = mgr_swap_parent.sync(9443, true).unwrap_err();
        assert!(matches!(
            err,
            WanFirewallError::HookExecFailed {
                rollback_error: Some(ref msg),
                ..
            } if msg.contains("символической ссылкой")
        ));
        assert!(
            !decoy_nf.join(DEFAULT_DIRECT_WAN_HOOK_NAME).exists(),
            "откат не должен писать файл через подменённый симлинк родительского каталога"
        );
        assert_eq!(dels_swap.borrow().len(), 1);
        assert!(dels_swap.borrow()[0].contains("--dport 9443"));

        // 6в. Подмена файла хука симлинком во время exec_hook: цель симлинка не тронута,
        //     сам симлинк не затёрт, частичное правило 9443 удалено.
        let sym_nf = tmp.path().join("sym-rollback-nf");
        fs::create_dir_all(&sym_nf).unwrap();
        let sym_layout = WanFirewallLayout::isolated(
            &sym_nf,
            DEFAULT_DIRECT_WAN_HOOK_NAME,
            "/fake/iptables",
        )
        .unwrap();
        let sym_hook = sym_layout.hook_path();
        fs::write(&sym_hook, render_direct_wan_hook(8443)).unwrap();
        let decoy_file = tmp.path().join("rollback-decoy");
        fs::write(&decoy_file, "decoy-intact").unwrap();

        let dels_sym = Rc::new(RefCell::new(Vec::<String>::new()));
        let dels_sym_ref = dels_sym.clone();
        let sh_clone = sym_hook.clone();
        let df_clone = decoy_file.clone();

        let mgr_sym_mid = WanFirewallManager::new(
            sym_layout,
            FakeRunner::new(move |cmd| {
                if cmd.program == Path::new("/bin/sh") {
                    fs::remove_file(&sh_clone).unwrap();
                    symlink(&df_clone, &sh_clone).unwrap();
                    return fail_out(1, "failed on ppp0", "");
                }
                let core = strip_iptables_wait(&cmd.args);
                match core.first().map(String::as_str) {
                    Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_INPUT") => {
                        ok_out("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n")
                    }
                    Some("-S") if core.get(1).map(String::as_str) == Some("_NDM_IP_PUBLIC") => {
                        ok_out(
                            "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n\
                             -A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 9443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
                        )
                    }
                    Some("-S") => ok_out("-P INPUT DROP\n"),
                    Some("-D") => {
                        dels_sym_ref.borrow_mut().push(core.join(" "));
                        ok_out("")
                    }
                    _ => ok_out(""),
                }
            }),
            PortPolicy::default(),
        );

        let err = mgr_sym_mid.sync(9443, true).unwrap_err();
        assert!(matches!(
            err,
            WanFirewallError::HookExecFailed {
                rollback_error: Some(ref msg),
                ..
            } if msg.contains("symlink")
        ));
        assert_eq!(fs::read_to_string(&decoy_file).unwrap(), "decoy-intact");
        assert!(
            fs::symlink_metadata(&sym_hook)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(dels_sym.borrow().len(), 1);
        assert!(dels_sym.borrow()[0].contains("--dport 9443"));
    }
}
