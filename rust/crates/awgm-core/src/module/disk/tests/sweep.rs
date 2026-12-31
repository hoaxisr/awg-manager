//! Тесты уборки остатков и файлов хуков.

use super::*;
// B16. Мутация на каждый вид мусора (в `remove` пропуск пути по имени): `.new`, `.archive`,
// `0.9`, `origin.json`, `.staging`, `junk`, `Bad-Name`; `bb` — без удаления каталога без
// `current` → красный.
#[test]
fn sweep_removes_garbage_b16() {
    let t = TmpDir::new("sweep");
    put(&t, "aa", "aa", "1.0", false);
    link(&t, "aa", "1.0");
    for dir in ["aa/.new", "aa/0.9", ".staging", "bb/1.0", "Bad-Name"] {
        std::fs::create_dir_all(t.join(dir)).unwrap();
        std::fs::write(t.join(dir).join("x"), "x").unwrap();
    }
    for f in ["aa/.archive", "aa/origin.json", "junk"] {
        std::fs::write(t.join(f), "x").unwrap();
    }
    sweep(&t);
    let want = ["aa", "aa/1.0", "aa/1.0/manifest.json", "aa/current"];
    let got: Vec<_> = tree(&t).iter().map(|p| p.strip_prefix(&*t).unwrap().to_str().unwrap().to_owned()).collect();
    assert_eq!(got, want);
    assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("1.0"));
}

// B14, не B16: ссылка есть — модуль установлен, пусть и цель пропала. Мутация: `stat` вместо
// `lstat` у `current` → каталог снесён целиком, красный.
#[test]
fn sweep_keeps_dangling_link() {
    let t = TmpDir::new("sweep");
    link(&t, "aa", "2.0");
    std::fs::create_dir_all(t.join("aa/0.9")).unwrap();
    sweep(&t);
    assert_eq!(tree(&t), [t.join("aa"), t.join("aa/current")]);
    assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("2.0"));
}

// Остатки установки — и у модуля с необычным `current`; прочее у него цело. Мутация: без
// `discard` → `.new` и `.archive` на месте, красный.
#[test]
fn sweep_clears_leftovers_of_unfit_current_b16() {
    let t = TmpDir::new("sweep");
    link(&t, "aa", "../zz/1.0");
    std::fs::create_dir_all(t.join("bb/current")).unwrap();
    link(&t, "cc", "1.0");
    symlink("1.0-real", t.join("cc/1.0")).unwrap();
    for d in ["aa", "bb", "cc"] {
        std::fs::write(t.join(d).join("junk"), "x").unwrap();
    }
    let before = tree(&t);
    for d in ["aa", "bb", "cc"] {
        std::fs::create_dir_all(t.join(d).join(".new/half")).unwrap();
        std::fs::write(t.join(d).join(".archive"), "x").unwrap();
        std::fs::write(t.join(d).join(".archive.0123456789abcdef.part"), "x").unwrap();
    }
    sweep(&t);
    assert_eq!(tree(&t), before);
}

// Цель — имя целиком: `1`, `1.0.1`, `10` рядом с `1.0` — мусор. Мутация: сравнение по
// префиксу имени → остаются `1.0.1` и `1.0.old`, красный.
#[test]
fn sweep_keeps_exactly_the_target() {
    let t = TmpDir::new("sweep");
    link(&t, "aa", "1.0");
    for v in ["1", "1.0", "1.0.1", "10", "1.0.old"] {
        std::fs::create_dir_all(t.join("aa").join(v)).unwrap();
    }
    sweep(&t);
    assert_eq!(tree(&t), [t.join("aa"), t.join("aa/1.0"), t.join("aa/current")]);
}

// Наружу уборка не заходит: ссылка удаляется как ссылка. Мутация: `remove` идёт по
// `canonicalize` → содержимое `out` стёрто, красный.
#[test]
fn sweep_does_not_follow_links() {
    let t = TmpDir::new("sweep");
    std::fs::create_dir_all(t.join("out/sub")).unwrap();
    std::fs::write(t.join("out/sub/keep"), "k").unwrap();
    std::fs::create_dir_all(t.join("modules")).unwrap();
    let m = t.join("modules");
    symlink("../out", m.join("ev")).unwrap();
    symlink("../out", m.join("Bad-Name")).unwrap();
    put(&m, "aa", "aa", "1.0", false);
    link(&m, "aa", "1.0");
    symlink("../../out", m.join("aa/dir")).unwrap();
    symlink("../../out/sub/keep", m.join("aa/file")).unwrap();
    sweep(&m);
    assert_eq!(std::fs::read(t.join("out/sub/keep")).unwrap(), b"k");
    let got: Vec<_> = tree(&m).iter().map(|p| p.strip_prefix(&m).unwrap().to_str().unwrap().to_owned()).collect();
    assert_eq!(got, ["aa", "aa/1.0", "aa/1.0/manifest.json", "aa/current"]);
}

// `current` не ссылка или цель не каталог рядом — что цело, неизвестно: каталог не трогается.
// Мутации: без проверки «не ссылка» → у `cc` стёрт `junk`; без проверки одного компонента →
// стёрты `junk` у `aa` и `bb`, красный.
#[test]
fn sweep_leaves_unfit_current_alone() {
    let t = TmpDir::new("sweep");
    std::fs::create_dir_all(t.join("zz/1.0")).unwrap();
    link(&t, "zz", "1.0");
    link(&t, "aa", "../zz/1.0");
    link(&t, "bb", "/nowhere/1.0");
    link(&t, "dd", "./1.0");
    std::fs::create_dir_all(t.join("cc/current")).unwrap();
    for d in ["aa", "bb", "cc", "dd"] {
        std::fs::write(t.join(d).join("junk"), "x").unwrap();
    }
    // Негодность этих модулей уже в журнале от `find` (B14): уборка молчит.
    sweep_silently_keeps(&t);
}

/// Уборка ничего не тронула и ничего не сказала.
fn sweep_silently_keeps(t: &TmpDir) {
    let before = tree(t);
    crate::log::take_lines();
    sweep(t);
    assert_eq!(tree(t), before);
    assert_eq!(crate::log::take_lines(), Vec::<String>::new());
}

// Не `ENOENT` от `lstat` — не «без ссылки»: каталог цел, отказ в журнале. Мутация:
// любая ошибка `lstat` — снос каталога → красный. Под root прав не отнять: тест пуст.
#[test]
fn sweep_lstat_failure_keeps_dir() {
    use std::os::unix::fs::PermissionsExt;
    let t = TmpDir::new("sweep");
    link(&t, "aa", "1.0");
    std::fs::write(t.join("aa/junk"), "x").unwrap();
    std::fs::set_permissions(t.join("aa"), std::fs::Permissions::from_mode(0o600)).unwrap();
    let denied = std::fs::symlink_metadata(t.join("aa/current")).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied);
    crate::log::take_lines();
    if denied {
        sweep(&t);
    }
    std::fs::set_permissions(t.join("aa"), std::fs::Permissions::from_mode(0o755)).unwrap();
    if denied {
        assert_eq!(tree(&t), [t.join("aa"), t.join("aa/current"), t.join("aa/junk")]);
        let lines = crate::log::take_lines();
        assert!(lines.iter().any(|l| l.starts_with("E уборка ") && l.contains("aa/current")), "{lines:?}");
    }
}

// Отказ удаления одного пути пишется в журнал и не прерывает остальное. Мутация: `return`
// после первого отказа → строк `E` одна вместо трёх, красный (при любом порядке readdir).
// Под root прав не отнять: тест выходит до `sweep`.
#[test]
fn sweep_removal_failure_logged_and_continues() {
    use std::os::unix::fs::PermissionsExt;
    let t = TmpDir::new("sweep");
    link(&t, "aa", "1.0");
    std::fs::create_dir_all(t.join("aa/1.0")).unwrap();
    let ro: Vec<_> = (0..3).map(|i| t.join(format!("aa/ro{i}"))).collect();
    for d in &ro {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("x"), "x").unwrap();
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o500)).unwrap();
    }
    if std::fs::File::create(ro[0].join("y")).is_ok() {
        for d in &ro {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        return;
    }
    for i in 0..2 {
        std::fs::write(t.join(format!("aa/j{i}")), "x").unwrap();
    }
    crate::log::take_lines();
    sweep(&t);
    let lines = crate::log::take_lines();
    for d in &ro {
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert_eq!(tree(&t).iter().filter(|p| p.file_name().is_some_and(|n| n.to_str().unwrap().starts_with('j'))).count(), 0);
    let e: Vec<_> = lines.iter().filter(|l| l.starts_with("E уборка ")).collect();
    assert_eq!(e.len(), 3, "{lines:?}");
    for d in &ro {
        assert!(e.iter().any(|l| l.contains(&d.display().to_string())), "{lines:?}");
    }
}

// Корень уборки — ссылка на чужой каталог: не разыменовывается, `W`, чужое цело. Мутация:
// проверка корня снята → чужие файлы и каталоги стёрты, красный.
#[test]
fn sweep_root_link_untouched() {
    let t = TmpDir::new("sweep");
    std::fs::create_dir_all(t.join("out/Bad-Name")).unwrap();
    std::fs::write(t.join("out/junk"), "x").unwrap();
    symlink("out", t.join("modules")).unwrap();
    crate::log::take_lines();
    sweep(&t.join("modules"));
    assert_eq!(tree(&t.join("out")), [t.join("out/Bad-Name"), t.join("out/junk")]);
    let lines = crate::log::take_lines();
    assert!(lines.len() == 1 && lines[0].starts_with("W уборка "), "{lines:?}");
}

// Цель `current` — ссылка или она сама: стирать нечем, не разыменовывая, — каталог цел.
// Мутация: `lstat` цели снят → стёрт `1.0-real` у `aa`, все версии у `bb`, красный.
#[test]
fn sweep_target_is_link_leaves_dir_alone() {
    let t = TmpDir::new("sweep");
    link(&t, "aa", "1.0");
    std::fs::create_dir_all(t.join("aa/1.0-real")).unwrap();
    symlink("1.0-real", t.join("aa/1.0")).unwrap();
    link(&t, "bb", "current");
    std::fs::create_dir_all(t.join("bb/1.0")).unwrap();
    sweep_silently_keeps(&t);
}

// Иной отказ `lstat` цели (имя длиннее NAME_MAX) — `E` и каталог цел. Мутация: любой отказ
// как `ENOENT` → `junk` стёрт, красный.
#[test]
fn sweep_target_lstat_failure_keeps_dir() {
    let t = TmpDir::new("sweep");
    link(&t, "aa", &"x".repeat(300));
    std::fs::write(t.join("aa/junk"), "x").unwrap();
    let before = tree(&t);
    crate::log::take_lines();
    sweep(&t);
    assert_eq!(tree(&t), before);
    let lines = crate::log::take_lines();
    assert!(lines.len() == 1 && lines[0].starts_with("E уборка "), "{lines:?}");
}

// Каталога модулей нет — тихо. Мутация: `NotFound` как отказ → строка `E`, красный.
#[test]
fn sweep_missing_dir_is_silent() {
    let t = TmpDir::new("sweep");
    crate::log::take_lines();
    sweep(&t.join("none"));
    assert_eq!(crate::log::take_lines(), Vec::<String>::new());
}

// Q3. Мутации: без сверки цифр → `5-` или `ab-`; без `-` после имени → `aab`; любой каталог, не
// только `*.d` → `keep`; каталог с таким именем как файл → отказ — красный.
#[test]
fn remove_hook_files_exact_prefix() {
    let t = TmpDir::new("ndm");
    let aa: ModuleName = "aa".parse().unwrap();
    assert_eq!(remove_hook_files(&t.join("none"), Some(&aa)).unwrap(), Vec::<PathBuf>::new());
    for d in ["netfilter.d", "wan.d", "keep", "wan.d/50-awgm-aa-dir"] {
        std::fs::create_dir_all(t.join(d)).unwrap();
    }
    std::fs::write(t.join("file.d"), "").unwrap();
    let ours = ["netfilter.d/50-awgm-aa-x.sh", "wan.d/07-awgm-aa-y.sh"];
    let others = ["50-awgm-aab-x.sh", "50-awgm-core.sh", "5-awgm-aa-x.sh", "ab-awgm-aa-x.sh", "500-awgm-aa-x.sh", "50-awgm-aa.sh"];
    for f in ours.iter().map(|f| t.join(f)).chain(others.iter().map(|f| t.join("netfilter.d").join(f))).chain([t.join("keep/50-awgm-aa-x.sh")]) {
        std::fs::write(f, "x").unwrap();
    }
    let before = tree(&t);
    let mut gone = remove_hook_files(&t, Some(&aa)).unwrap();
    gone.sort();
    assert_eq!(gone, ours.map(|f| t.join(f)));
    let want: Vec<PathBuf> = before.into_iter().filter(|p| !gone.contains(p)).collect();
    assert_eq!(tree(&t), want);
    // Любой модуль: скрипт ядра `50-awgm-core.sh` — не модульный.
    assert_eq!(remove_hook_files(&t, None).unwrap(), [t.join("netfilter.d/50-awgm-aab-x.sh")]);
    assert_eq!(tree(&t).len(), want.len() - 1);
}

// Q14: дефис в имени стороннего модуля. Мутации: имя до первого `-` → свои файлы целы; имя по
// префиксу строки → `x-foo2` снесён — красный.
#[test]
fn remove_hook_files_third_party() {
    let t = TmpDir::new("ndm");
    std::fs::create_dir(t.join("wan.d")).unwrap();
    let f = |n: &str| t.join("wan.d").join(n);
    let all = ["50-awgm-x-foo-a.sh", "51-awgm-x-foo-b-c.sh", "50-awgm-x-foo2-a.sh", "50-awgm-foo-a.sh", "50-awgm-x-foo.sh", "50-awgm-x-.sh", "50-awgm-x.sh"];
    all.iter().for_each(|n| std::fs::write(f(n), "x").unwrap());
    let sorted = |m: Option<&str>| {
        let mut v = remove_hook_files(&t, m.map(|m| m.parse().unwrap()).as_ref()).unwrap();
        v.sort();
        v
    };
    assert_eq!(sorted(Some("x-foo")), [f(all[0]), f(all[1])]);
    assert_eq!(sorted(Some("foo")), [f("50-awgm-foo-a.sh")]);
    assert_eq!(sorted(None), [f("50-awgm-x-foo2-a.sh")]);
    assert_eq!(tree(&t).len(), 1 + 3);
}

// Отказ называет путь и остальное не держит. Мутация: выход на первом отказе → файл второго
// каталога цел (порядок чтения каталогов случаен: закрыты два из трёх); отказ проглочен →
// `Ok` — красный. Под root прав не отнять: тест пуст.
#[test]
fn remove_hook_files_failure_named_and_continues() {
    use std::os::unix::fs::PermissionsExt;
    let t = TmpDir::new("ndm");
    for d in ["a.d", "b.d", "c.d"] {
        std::fs::create_dir(t.join(d)).unwrap();
        std::fs::write(t.join(d).join("50-awgm-aa-x"), "").unwrap();
    }
    let mode = |m| ["a.d", "c.d"].iter().for_each(|d| std::fs::set_permissions(t.join(d), std::fs::Permissions::from_mode(m)).unwrap());
    mode(0o500);
    let root = std::fs::File::create(t.join("a.d/y")).is_ok();
    let r = remove_hook_files(&t, Some(&"aa".parse().unwrap()));
    mode(0o700);
    if !root {
        assert!(r.unwrap_err().to_string().contains(".d/50-awgm-aa-x"));
        assert!(!t.join("b.d/50-awgm-aa-x").exists() && t.join("a.d/50-awgm-aa-x").exists());
    }
}
