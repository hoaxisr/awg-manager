//! Тесты каталога, места, проверки архива и раскладки.

use super::*;

fn catalog_json(version: &str, url: &str) -> String {
    let h = "0".repeat(64);
    serde_json::json!({"version": version, "modules": [{
        "name": "aa", "title": {"ru": "А", "en": "A"}, "description": {"ru": "", "en": ""}, "group": "system", "requires": [],
        "archives": {"mipsel": {"url": url, "size": 1, "unpackedSize": 1, "sha256": h}}
    }]})
    .to_string()
}

fn load(t: &TmpDir, body: &str) -> (usize, Vec<String>) {
    std::fs::write(t.join("catalog.json"), body).unwrap();
    crate::log::take_lines();
    let c = load_catalog(&t.join("catalog.json"));
    (c.modules.len(), crate::log::take_lines())
}

// П10. Мутации: отсутствие файла — `E`; битый — молча; версия не сверяется; годный не
// отдаётся; чтение каталога вместо файла — молча → красный.
#[test]
fn catalog_missing_empty_broken_p10() {
    let t = TmpDir::new("cat");
    crate::log::take_lines();
    assert_eq!(load_catalog(&t.join("catalog.json")).modules.len(), 0);
    assert_eq!(crate::log::take_lines(), Vec::<String>::new());

    let (n, lines) = load(&t, &catalog_json(crate::VERSION, "https://h/a.tar.zst"));
    assert_eq!((n, lines), (1, vec![]));

    let (n, lines) = load(&t, "{");
    assert_eq!(n, 0);
    assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("catalog.json"), "{lines:?}");

    let (n, lines) = load(&t, &catalog_json("0.0.1", "https://h/a.tar.zst"));
    assert_eq!(n, 0);
    assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("0.0.1"), "{lines:?}");

    std::fs::remove_file(t.join("catalog.json")).unwrap();
    std::fs::create_dir(t.join("catalog.json")).unwrap();
    crate::log::take_lines();
    assert_eq!(load_catalog(&t.join("catalog.json")).modules.len(), 0);
    let lines = crate::log::take_lines();
    assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска "), "{lines:?}");
}

// П3: выпускное ядро отвергает каталог с `file:///` целиком, и ссылки в журнале нет.
// Мутация: проверка снята → каталог принят, красный.
#[cfg(not(feature = "dev"))]
#[test]
fn catalog_file_url_refused_in_release() {
    let t = TmpDir::new("cat");
    let (n, lines) = load(&t, &catalog_json(crate::VERSION, "file:///opt/secret/a.tar.zst"));
    assert_eq!(n, 0);
    assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("aa"), "{lines:?}");
    // По концу строки отказ узнаёт `awgm-devkit up`.
    assert!(lines[0].ends_with(FILE_URL_DEV_ONLY), "{lines:?}");
    assert!(!lines[0].contains("secret"), "{lines:?}");

    // То же у облегчённого архива (R152). Мутация: `light` не смотреть → красный.
    let mut c: serde_json::Value = serde_json::from_str(&catalog_json(crate::VERSION, "https://h/a.tar.zst")).unwrap();
    let h = "0".repeat(64);
    let a = &mut c["modules"][0]["archives"]["mipsel"];
    a["unpackedSize"] = 2.into();
    a["light"] = serde_json::json!({"url": "file:///opt/l", "size": 1, "unpackedSize": 1, "sha256": h, "reuse": {"bin/e": h}});
    let (n, lines) = load(&t, &c.to_string());
    assert_eq!(n, 0);
    assert!(lines.len() == 1 && lines[0].ends_with(FILE_URL_DEV_ONLY), "{lines:?}");

    // То же у стороннего из списка (B29). Мутация: `external` не смотреть → красный.
    let mut c: serde_json::Value = serde_json::from_str(&catalog_json(crate::VERSION, "https://h/a.tar.zst")).unwrap();
    c["external"] = serde_json::json!([{"name": "x-bb", "title": {"ru": "т", "en": "t"}, "description": {"ru": "", "en": ""},
        "group": "system", "author": "a", "archives": {"mipsel": "file:///opt/secret/b.tar.zst"}}]);
    let (n, lines) = load(&t, &c.to_string());
    assert_eq!(n, 0);
    assert!(lines.len() == 1 && lines[0].contains("x-bb") && lines[0].ends_with(FILE_URL_DEV_ONLY), "{lines:?}");
    assert!(!lines[0].contains("secret"), "{lines:?}");
}

// Мутация: `file:///` отвергается и в dev-сборке → красный.
#[cfg(feature = "dev")]
#[test]
fn catalog_file_url_accepted_in_dev() {
    let t = TmpDir::new("cat");
    let (n, lines) = load(&t, &catalog_json(crate::VERSION, "file:///opt/a.tar.zst"));
    assert_eq!((n, lines), (1, vec![]));
}

// B9, П8. Мутации: запас не прибавлен; архив на ubifs тоже делится; `manifest.json` входит в
// срез; вложенные файлы не считаются; имена вниз по пути не ищутся → красный.
#[test]
fn space_need_freed_and_nearest_parent_b9() {
    assert_eq!(need(10, 100, false), 110 + SPACE_RESERVE);
    assert_eq!(need(10, 100, true), 60 + SPACE_RESERVE);
    let t = TmpDir::new("space");
    std::fs::create_dir_all(t.join("a/v/ui")).unwrap();
    for (f, n) in [("a/v/manifest.json", 500), ("a/v/bin", 30), ("a/v/ui/manifest.json", 70)] {
        std::fs::write(t.join(f), vec![0; n]).unwrap();
    }
    symlink(t.join("a/v/bin"), t.join("link")).unwrap();
    assert_eq!((freed(&t.join("a/v"), false), freed(&t.join("a/v"), true)), (100, 50));
    assert_eq!(freed(&t.join("none"), false), 0);
    let (n, ubifs) = free_space(&t.join("a/b/c")).unwrap();
    assert!(n > 0 && !ubifs);
    assert_eq!(free_space(&t.join("a/v/bin/x")), None);
}

// П8. Мутации: без вложенных → 400; без деления на ubifs → 1000 — красный.
#[test]
fn occupied_counts_tree_and_halves_on_ubifs() {
    let t = TmpDir::new("occupied");
    std::fs::create_dir_all(t.join("v/ui/_app")).unwrap();
    for (f, n) in [("v/manifest.json", 100), ("v/bin", 300), ("v/ui/_app/a.js", 600)] {
        std::fs::write(t.join(f), vec![0; n]).unwrap();
    }
    assert_eq!((occupied(&t.join("v"), false), occupied(&t.join("v"), true)), (1000, 500));
    assert_eq!(occupied(&t.join("none"), false), 0);
}

/// Каталог с манифестом `aa` (`bin` и исполнитель `sub/ex`) и копиями `/bin/true` без права
/// на запуск.
fn unpacked(t: &TmpDir) -> PathBuf {
    let d = t.join("new");
    std::fs::create_dir_all(d.join("sub")).unwrap();
    let mut m = crate::grant::manifest(&[]);
    m.name = "aa".parse().unwrap();
    m.executors = vec![awgm_proto::manifest::Executor { name: "ex".into(), path: "sub/ex".into() }];
    std::fs::write(d.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    for b in [d.join(&m.bin), d.join("sub/ex")] {
        std::fs::copy("/bin/true", &b).unwrap();
        std::fs::set_permissions(b, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    d
}

// B8. Мутации: не смотреть `e_machine`, `EI_DATA`, `EI_CLASS`; исполнителей не проверять;
// права не ставить → красный.
#[test]
fn accept_checks_binaries_b8() {
    let t = TmpDir::new("accept");
    let aa: ModuleName = "aa".parse().unwrap();
    for bin in ["awgm-mod-hello", "sub/ex"] {
        let d = unpacked(&t);
        let p = d.join(bin);
        let elf = std::fs::read(&p).unwrap();
        let refused = |why: &str| {
            let e = accept(&d, Some(&aa), ARCH).expect_err(why);
            assert!(e.code == Code::BadArchive && e.why.contains(&p.display().to_string()), "{why}: {e:?}");
        };
        let with = |at: usize, x: u8| {
            let mut b = elf.clone();
            b[at] ^= x;
            std::fs::write(&p, b).unwrap();
        };
        std::fs::remove_file(&p).unwrap();
        refused("нет");
        std::fs::create_dir(&p).unwrap();
        refused("каталог");
        std::fs::remove_dir(&p).unwrap();
        symlink("/bin/true", &p).unwrap();
        refused("ссылка");
        std::fs::remove_file(&p).unwrap();
        std::fs::write(&p, "").unwrap();
        refused("0 байт");
        std::fs::write(&p, "#!/bin/sh\nexit 0 # длиннее заголовка\n").unwrap();
        refused("текст");
        for (at, x) in [(0, 1), (4, 3), (5, 3), (18, 1), (19, 1)] {
            with(at, x);
            refused(&format!("байт {at}"));
        }
        with(0, 0);
        let m = accept(&d, Some(&aa), ARCH).unwrap();
        assert_eq!(m.name, aa);
        let mode = |f: &Path| std::fs::metadata(f).unwrap().permissions().mode() & 0o7777;
        assert_eq!((mode(&p), mode(&d.join("manifest.json"))), (0o755, 0o644));
        assert!(accept(&d, Some(&aa), "mipsel").is_err() && accept(&d, Some(&aa), "sparc").is_err());
    }
}

// Q11, Q14: `None` — сторонний. Мутации: предел манифеста не проверяется → «манифест: EOF»;
// чужой контракт у модуля каталога — `version_mismatch` → красный.
#[test]
fn accept_third_party() {
    let t = TmpDir::new("accept");
    let d = unpacked(&t);
    let mf = d.join("manifest.json");
    let aa: ModuleName = "aa".parse().unwrap();
    let own = std::fs::read(&mf).unwrap();
    let e = accept(&d, None, ARCH).unwrap_err();
    assert!(e.code == Code::BadArchive && e.why.contains("имя aa"), "{e:?}");
    let mut m = Manifest::parse(&own).unwrap();
    (m.name, m.version, m.contract, m.author) = ("x-foo".parse().unwrap(), "0.4.1".into(), Some(1), Some("a".into()));
    let put = |m: &Manifest, pad: usize| {
        let mut b = serde_json::to_vec(m).unwrap();
        b.resize(pad.max(b.len()), b' ');
        std::fs::write(&mf, b).unwrap();
    };
    put(&m, MANIFEST_MAX as usize);
    assert_eq!(accept(&d, None, ARCH).unwrap(), m);
    put(&m, MANIFEST_MAX as usize + 1);
    let e = accept(&d, None, ARCH).unwrap_err();
    assert!(e.code == Code::BadArchive && e.why.contains("больше 65536 байт"), "{e:?}");
    m.requires.kmod = true;
    put(&m, 0);
    let e = accept(&d, None, ARCH).unwrap_err();
    assert_eq!((e.code, e.why.as_str(), e.name.as_ref()), (Code::BadArchive, "компоненту нужен модуль ядра роутера: это не поддерживается", Some(&m.name)));
    m.requires.kmod = false;
    // Имя известно и у негодных файлов, и у чужого контракта — раньше, чем смотрятся бинари.
    std::fs::remove_file(d.join("sub/ex")).unwrap();
    put(&m, 0);
    let e = accept(&d, None, ARCH).unwrap_err();
    assert_eq!((e.code, e.name.as_ref()), (Code::BadArchive, Some(&m.name)), "{e:?}");
    m.contract = Some(2);
    put(&m, 0);
    let e = accept(&d, None, ARCH).unwrap_err();
    assert_eq!((e.code, e.why, e.name.as_ref()), (Code::VersionMismatch, misfit_text(&Misfit::Contract), Some(&m.name)));
    let loose = r#"{"name": "x-foo", "contract": 2, "colour": 1}"#;
    std::fs::write(&mf, loose).unwrap();
    assert_eq!(accept(&d, None, ARCH).unwrap_err().code, Code::VersionMismatch);
    // Ждали другой модуль: дело не в контракте.
    assert_eq!(accept(&d, Some(&aa), ARCH).unwrap_err().code, Code::BadArchive);
    // Модуль каталога — тем же правилом, и целиком прочитанный, и нет. Мутация: мерить только сторонних → красный.
    let mut m = Manifest::parse(&own).unwrap();
    m.contract = None;
    put(&m, 0);
    let e = accept(&d, Some(&aa), ARCH).unwrap_err();
    assert_eq!((e.code, e.why), (Code::VersionMismatch, misfit_text(&Misfit::Contract)));
    std::fs::write(&mf, r#"{"name": "aa", "contract": 1, "requires": {"core": "99.0"}, "colour": 1}"#).unwrap();
    let e = accept(&d, Some(&aa), ARCH).unwrap_err();
    assert_eq!((e.code, e.why.as_str()), (Code::VersionMismatch, "нужен AWG Manager не старее 99.0"));
}

// Заголовки роутерных архитектур. Мутация: перепутан порядок байт у `mips` → красный.
#[test]
fn accept_elf_header_per_arch() {
    let hdr = |class: u8, data: u8, machine: [u8; 2]| {
        let mut h = [0u8; 20];
        h[..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', class, data]);
        h[18..].copy_from_slice(&machine);
        h
    };
    let all = [("mipsel", hdr(1, 1, [8, 0])), ("mips", hdr(1, 2, [0, 8])), ("aarch64", hdr(2, 1, [183, 0])), ("x86_64", hdr(2, 1, [62, 0]))];
    for (a, _) in all {
        for (b, h) in all {
            assert_eq!(is_elf(&h, a), a == b, "{a} {b}");
        }
    }
}

// Мутации: оставшаяся `.current` не убирается → `EEXIST`; ссылка пишется на место `current`
// удалением → при помехе её нет — красный.
#[test]
fn swap_current_replaces_link_atomically() {
    let t = TmpDir::new("swap");
    let aa: ModuleName = "aa".parse().unwrap();
    link(&t, "aa", "1.0");
    symlink("0.1", t.join("aa/.current")).unwrap();
    swap_current(&t, &aa, "2.0").unwrap();
    assert_eq!(tree(&t), [t.join("aa"), t.join("aa/current")]);
    assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("2.0"));
    std::fs::create_dir(t.join("aa/.current")).unwrap();
    assert!(swap_current(&t, &aa, "3.0").unwrap_err().to_string().contains(".current"));
    assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("2.0"));
}

// Каталог не открыть — до `fsync` дело не дошло. Та же версия уже на месте: `W`, она остаётся.
// Другая: ссылка не менялась, новый каталог убран. Мутация: отказ и при той же версии → годный
// каталог удалён, красный. Под root прав не отнять: тест пуст.
#[test]
fn place_sync_failure_keeps_same_version() {
    let aa: ModuleName = "aa".parse().unwrap();
    for v in ["1.0", "2.0"] {
        let t = TmpDir::new("place");
        put(&t, "aa", "aa", "1.0", false);
        link(&t, "aa", "1.0");
        let home = t.join("aa");
        std::fs::create_dir(home.join(NEW)).unwrap();
        std::fs::write(home.join(NEW).join("fresh"), "").unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o300)).unwrap();
        let denied = std::fs::File::open(&home).is_err();
        crate::log::take_lines();
        let r = place(&t, &aa, v, &t.join("aa").join(NEW));
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        if denied {
            assert_eq!((r.is_ok(), home.join(v).join("fresh").exists()), (v == "1.0", v == "1.0"), "{v}: {r:?}");
            assert_eq!(std::fs::read_link(home.join("current")).unwrap(), Path::new("1.0"));
            assert_eq!(home.join("1.0/manifest.json").exists(), v == "2.0");
            let warned = crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("fsync"));
            assert_eq!(warned, v == "1.0");
        }
    }
}

// Та же версия. Новый каталог не встал (его нет) — прежний цел. Встал — отложенный стёрт. Мутации:
// прежний стереть раньше или не вернуть; не стирать отложенный → красный.
#[test]
fn place_same_version_failure_keeps_old_dir() {
    let t = TmpDir::new("place");
    let aa: ModuleName = "aa".parse().unwrap();
    put(&t, "aa", "aa", "1.0", true);
    link(&t, "aa", "1.0");
    let (home, before) = (t.join("aa"), tree(&t));
    let e = place(&t, &aa, "1.0", &home.join(NEW)).unwrap_err();
    assert!(e.kind() == ErrorKind::NotFound && e.to_string().contains("aa/1.0"), "{e}");
    assert_eq!(tree(&t), before);
    std::fs::create_dir(home.join(NEW)).unwrap();
    std::fs::write(home.join(NEW).join("fresh"), "").unwrap();
    place(&t, &aa, "1.0", &home.join(NEW)).unwrap();
    assert_eq!(tree(&home), [home.join("1.0"), home.join("1.0/fresh"), home.join("current")]);
}

// Срез обрывается на `bin` (не удалить): остальное цело. Так обрыв питания посреди среза не
// оставляет модуль, который `find` счёл бы целым. Мутация: удалять в порядке каталога →
// `ui` стёрт, красный.
#[test]
fn strip_removes_bin_first() {
    let t = TmpDir::new("strip");
    put(&t, "aa", "aa", crate::VERSION, true);
    let v = t.join("aa").join(crate::VERSION);
    std::fs::create_dir(v.join("ui")).unwrap();
    strip(&v).unwrap();
    assert_eq!(tree(&v), [v.join("manifest.json")]);
    std::fs::create_dir_all(v.join("awgm-mod-hello/x")).unwrap();
    for i in 0..8 {
        std::fs::write(v.join(format!("f{i}")), "").unwrap();
    }
    let before = tree(&v);
    assert!(strip(&v).is_err());
    assert_eq!(tree(&v), before);
}
