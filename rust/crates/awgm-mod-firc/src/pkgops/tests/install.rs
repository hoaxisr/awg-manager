//! Отказы шагов и исход установки.

use super::*;

// B31, B34: негодная запись — отказ с причиной до загрузки.
#[test]
fn b31_bad_record_is_refused_before_download() {
    let good = entry(VERSION, FILENAME, SHA, MAX_IPK);
    for (entry, why) in [
        (entry(VERSION, "../firc_1.ipk", SHA, 5), "недопустимое имя файла"),
        (entry(VERSION, "firc_1.txt", SHA, 5), "недопустимое имя файла"),
        (entry(VERSION, "firc2_1_all.ipk", SHA, 5), "недопустимое имя файла"),
        (entry("", FILENAME, SHA, 5), "версия пакета пуста"),
        (entry(VERSION, FILENAME, "abc", 5), "SHA256sum пакета в списке фида awgm — не 64"),
        (entry(VERSION, FILENAME, SHA, MAX_IPK + 1), "больше предела"),
        (good.replace("SHA256sum", "MD5Sum"), "SHA256sum пакета в списке фида awgm — не 64"),
        (good.replace("Size: ", "Size: x"), "не является числом"),
        (good.replace("Package: firc\n", "Package: firc2\n"), "нет пакета firc"),
    ] {
        let fx = Fx::new("record");
        publish(&fx, &entry);
        let e = fx.install().unwrap_err().to_string();
        assert!(e.contains(why), "{e}, а не {why}");
        assert_eq!(calls(&fx), LOOKUP, "{why}");
    }
    // Размер ровно в предел — годен; размера нет — предел держит загрузчик.
    for (entry, size) in [(good.clone(), Some(MAX_IPK)), (good.replace("Size", "Installed-Size"), None)] {
        let fx = Fx::new("size");
        publish(&fx, &entry);
        fx.install().unwrap();
        assert_eq!((fx.requests()[0].size, fx.requests()[0].max), (size, MAX_IPK));
    }
}

// B31, B33: негодное состояние пакета и неизвестный загрузчик — отказ до команд; негодная
// версия в фиде — после update и info, до загрузки.
#[test]
fn b31_state_and_version_refusals() {
    let state = |version: Option<&str>, binary: bool, upgrade: bool, why: &str| {
        let fx = Fx::new("state");
        if let Some(version) = version {
            fx.install_control(version);
        }
        if binary {
            fx.d.file("root/opt/sbin/fircd", "x");
        }
        let (ops, op) = (fx.ops(), op());
        let e = if upgrade { ops.prepare_upgrade(&op) } else { ops.prepare_install(&op) }.unwrap_err().to_string();
        assert!(e.contains(why), "{e}, а не {why}");
        assert!(calls(&fx).is_empty(), "{why}: {:?}", calls(&fx));
    };
    state(Some(VERSION), false, false, "уже установлен");
    state(Some("0.9.1-1"), false, false, "уже присутствует");
    state(None, true, false, "уже присутствует");
    state(None, false, true, "не установлен");
    state(None, true, true, "без пакета");
    state(Some(""), false, true, "версия установленного пакета firc не определена");

    let fx = Fx::new("no-fetch");
    let e = install(&ops_with(&fx, None, ReadyCancel::new().unwrap())).unwrap_err().to_string();
    assert!(e.contains("AWGM_FETCH") && calls(&fx).is_empty(), "{e}");

    for (installed, offered, why) in [
        (None, "0.9.3-1", "ниже минимальной 0.11.0"),
        (Some("0.9.1-1"), "0.9.3-1", "ниже минимальной 0.11.0"),
        (Some(VERSION), VERSION, "в репозитории 0.11.0-1, установлена 0.11.0-1"),
        (Some("0.11.1-1"), VERSION, "в репозитории 0.11.0-1, установлена 0.11.1-1"),
    ] {
        let fx = Fx::new("version");
        publish(&fx, &entry(offered, FILENAME, SHA, 5));
        let (ops, op) = (fx.ops(), op());
        let r = match installed {
            Some(version) => {
                fx.install_control(version);
                ops.prepare_upgrade(&op)
            }
            None => ops.prepare_install(&op),
        };
        let e = r.unwrap_err().to_string();
        assert!(e.contains(why), "{e}, а не {why}");
        assert_eq!(calls(&fx), LOOKUP);
    }
}

// B31: неудачный update операцию не срывает; его вывод — в следующем отказе этой операции,
// на каком бы шаге тот ни был, и только в нём.
#[test]
fn b31_update_failure_goes_on_and_explains_next_refusal() {
    const DEAD: &str = "echo 'Failed to download http://dead.example/x?token=1, wget returned 4' >&2; exit 1";
    let fx = Fx::new("update");
    hook(&fx, "update", DEAD);
    fx.install().unwrap();
    assert_eq!(calls(&fx), fx.whole());

    for step in ["info", "fetch", "install"] {
        let fx = Fx::new(step);
        hook(&fx, "update", DEAD);
        hook(&fx, step, "echo причина >&2; exit 1");
        let e = fx.install().unwrap_err().to_string();
        assert!(e.contains("причина; до этого не удался opkg update: Failed to download [url] wget returned 4"), "{e}");
        // Следующая операция с удачным update прежний вывод не поминает.
        hook(&fx, "update", ":");
        let e = fx.install().unwrap_err().to_string();
        assert!(e.ends_with("причина"), "{e}");
    }

    // Молчаливый отказ — хотя бы код. Не запустить opkg совсем — отказ сразу.
    let fx = Fx::new("silent");
    hook(&fx, "update", "exit 3");
    hook(&fx, "info", "exit 4");
    let e = fx.install().unwrap_err();
    assert_eq!(e, PackageOpError::Info("код 4; до этого не удался opkg update: код 3".into()));
    fs::remove_file(fx.d.join("root/opt/bin/opkg")).unwrap();
    assert!(matches!(fx.install(), Err(PackageOpError::Update(_))));
}

// B31: «новее нет» — свой ответ, но не по спискам, которые обновить не вышло.
#[test]
fn b31_up_to_date_needs_fresh_lists() {
    let fx = Fx::new("latest");
    fx.install_control(VERSION);
    let (ops, op) = (fx.ops(), op());
    assert!(matches!(ops.prepare_upgrade(&op), Err(PackageOpError::UpToDate(_))));
    hook(&fx, "update", "echo причина >&2; exit 1");
    assert!(matches!(ops.prepare_upgrade(&op), Err(PackageOpError::Refused(m)) if m.ends_with("до этого не удался opkg update: причина")));
}

// B31: коды загрузчика различимы, его stderr — в тексте, ход из stdout — нет. Недокачанное
// остаётся для докачки, готового ipk нет, установки нет.
#[test]
fn b31_fetch_refusals() {
    for (code, what) in [
        (exit::USAGE, "запрос отклонён (код 2)"),
        (exit::DOWNLOAD, "загрузка не удалась (код 10)"),
        (exit::HASH, "файл не тот, что записан в фиде (код 11)"),
        (exit::NO_SPACE, "нет места (код 13)"),
        (exit::TLS, "сертификат узла не принят (код 14)"),
        (1, "сбой загрузчика (код 1)"),
    ] {
        let fx = Fx::new("fetch");
        let part = format!("firc.ipk.{}.part", &SHA[..16]);
        hook(&fx, "fetch", &format!("echo download 5 9; echo x > \"${{out%/*}}/{part}\"; echo x > \"$out\"; echo 'repo.hoaxisr.ru: причина' >&2; exit {code}"));
        let e = fx.install().unwrap_err();
        assert_eq!(e, PackageOpError::Fetch(format!("{what}: repo.hoaxisr.ru: причина")));
        assert_eq!((calls(&fx), fx.left()), (fx.whole()[..3].to_vec(), vec![part]));
    }
    let fx = Fx::new("mute");
    hook(&fx, "fetch", "echo download 5 9; kill -KILL $$");
    assert_eq!(fx.install(), Err(PackageOpError::Fetch("сбой загрузчика (сигнал 9)".into())));
}

// B31, B34: версия внутри ipk сверяется до установки.
#[test]
fn b31_version_inside_ipk_is_checked() {
    for (ipk, why) in [
        (ipk_bytes("0.11.1-1"), "версия в ipk 0.11.1-1, ожидалась 0.11.0-1"),
        (b"not an ipk".to_vec(), "пакет не разобран"),
    ] {
        let fx = Fx::new("inside");
        fx.d.file("source.ipk", ipk);
        let e = fx.install().unwrap_err();
        assert!(matches!(e, PackageOpError::Verify(_)) && e.to_string().contains(why), "{e}");
        assert_eq!((calls(&fx), fx.left()), (fx.whole()[..3].to_vec(), vec![]));
    }
}

// B31: после install верен только `ready` ожидаемой версии. Код 0 без установки — отказ с
// выводом opkg: другой причины нет нигде.
#[test]
fn b31_install_outcome() {
    let missing = "echo Installing firc; echo ' * satisfy_dependencies_for: cannot find socat' >&2";
    for (body, why) in [
        (missing.to_owned(), "не установлен"),
        (format!("{}; {missing}", installs("0.8.0")), "не поддерживается: версия firc 0.8.0"),
        (format!("{}; {missing}", installs("0.11.2-1")), "версия 0.11.2-1, ожидалась 0.11.0-1"),
    ] {
        let fx = Fx::new("outcome");
        hook(&fx, "install", &body);
        let e = fx.install().unwrap_err();
        let text = e.to_string();
        assert!(matches!(e, PackageOpError::State(_)) && text.contains(why), "{text}");
        assert!(text.ends_with("; вывод opkg: * satisfy_dependencies_for: cannot find socat"), "{text}");
        assert_eq!((calls(&fx), fx.left()), (fx.whole(), vec![]));
    }
    let fx = Fx::new("mute");
    hook(&fx, "install", ":");
    assert!(fx.install().unwrap_err().to_string().ends_with("не установлен"));
}
