//! Тесты команд devkit.

use super::*;
use awgm_devkit::{TmpDir, executable};
use awgm_proto::manifest::ShellSection;

fn hello() -> ModuleName {
    "hello".parse().unwrap()
}

fn up_args(dir: &Path) -> UpArgs {
    UpArgs { what: What::Module(hello()), dir: Some(dir.to_owned()), listen: DEFAULT_LISTEN.to_owned(), auth: NDW4 }
}

// В1. Мутация: порт фейка RCI вместо порта `/auth` → красный.
#[tokio::test]
async fn up_fake_rci_answers_auth_address() {
    let d = TmpDir::new("up-rci");
    let (ndms, auth) = start_fakes(d.join("root"), NDW4).await;
    let (_, list) = http(ndms.addr(), "GET", "/rci/show/interface/", "").await.unwrap();
    let list: Value = serde_json::from_str(&list).unwrap();
    let bridge = list.as_object().unwrap().values().find(|e| e["id"] == "Bridge0").unwrap();
    assert_eq!(bridge["address"], "127.0.0.1");
    let (_, rc) = http(ndms.addr(), "GET", "/rci/show/rc/ip/http", "").await.unwrap();
    let rc: Value = serde_json::from_str(&rc).unwrap();
    let port = auth.addr().port();
    assert_eq!((&rc["port"], &rc["lockout-policy"]["threshold"]), (&json!(port), &json!(5)), "{rc}");
    let (h, _) = http(SocketAddr::from(([127, 0, 0, 1], port)), "GET", "/auth", "").await.unwrap();
    assert!(h.starts_with("HTTP/1.1 401 "), "{h}");
    assert!(h.lines().any(|l| l.starts_with("X-NDM-Challenge: ")), "{h}");
}

// В13. Мутация: без хука в `on_created` → строки в spool нет, красный.
#[tokio::test]
async fn up_created_iface_gets_device_and_hook() {
    let d = TmpDir::new("up-created");
    let root = d.join("root");
    // Каталог spool создаёт читатель ядра.
    std::fs::create_dir_all(spool_file(&root).parent().unwrap()).unwrap();
    let (ndms, _auth) = start_fakes(root.clone(), NDW4).await;
    let (_, r) = http(ndms.addr(), "POST", "/rci/", &json!({"interface": {"Wireguard5": {}}}).to_string()).await.unwrap();
    assert!(r.contains("\\\"Wireguard5\\\" interface created"), "{r}");
    let uevent = std::fs::read_to_string(root.join("sys/class/net/nwg5/uevent")).unwrap();
    assert!(uevent.lines().any(|l| l == "DEVTYPE=wireguard"), "{uevent}");
    let spool = std::fs::read_to_string(spool_file(&root)).unwrap();
    assert!(spool.starts_with("type=ifcreated&id=Wireguard5&system_name=nwg5&"), "{spool}");
    assert_eq!(spool.lines().count(), 1, "{spool}");
}

// Мутация: `--dir`/`--module` необязательны (каталог по умолчанию) → не usage, красный.
#[test]
fn hook_requires_module_or_dir() {
    assert_eq!(hook(&["ifcreated", "Wireguard2"]), Err(USAGE.to_owned()));
    assert_eq!(parse_target(&[]), Err(USAGE.to_owned()));
}

/// Репозиторий-заготовка: `rust/Cargo.toml`, по желанию манифест hello и бинари.
fn fake_repo(manifest: bool, bins: bool) -> TmpDir {
    let r = TmpDir::new("repo");
    std::fs::create_dir_all(r.join("rust/crates/awgm-mod-hello")).unwrap();
    std::fs::write(r.join("rust/Cargo.toml"), "").unwrap();
    if manifest {
        std::fs::write(r.join("rust/crates/awgm-mod-hello/manifest.json"), "{}").unwrap();
    }
    if bins {
        std::fs::create_dir_all(r.join("rust/target/debug")).unwrap();
        for b in ["awgm-core", "awgm-mod-hello"] {
            std::fs::write(r.join("rust/target/debug").join(b), "").unwrap();
        }
    }
    r
}

/// Заглушка `awgm-core` в `fake_repo`.
fn stub_core(repo: &Path, body: &str) {
    executable(&repo.join("rust/target/debug/awgm-core"), &format!("#!/bin/sh\n{body}\n"));
}

// Мутация: не смотреть на `usage:` → «ядро вышло» без команды сборки, красный.
#[tokio::test]
async fn up_core_without_dev_refused() {
    let repo = fake_repo(true, true);
    stub_core(&repo, "echo 'usage: awgm-core serve' >&2\nexit 1");
    let e = up(&repo, up_args(&repo.join("dev"))).await.unwrap_err();
    assert!(e.contains("без feature dev") && e.contains(&build_cmd("awgm-mod-hello")), "{e}");
}

// Мутация: чтение строками UTF-8 → первая строка обрывает чтение, `usage:` не увидена, красный.
#[tokio::test]
async fn up_reads_stderr_past_non_utf8() {
    let repo = fake_repo(true, true);
    stub_core(&repo, "printf '\\377\\nusage: x\\n' >&2\nexit 1");
    let e = up(&repo, up_args(&repo.join("dev"))).await.unwrap_err();
    assert!(e.contains("без feature dev"), "{e}");
}

// Мутации: без ссылки; ссылка прошлого запуска не снята → красный.
#[tokio::test]
async fn up_links_panel_build() {
    let repo = fake_repo(true, true);
    std::fs::create_dir_all(repo.join("frontend/build")).unwrap();
    std::fs::write(repo.join("frontend/build/index.html"), "INDEX").unwrap();
    stub_core(&repo, "exit 0");
    let ui = repo.join("dev/root/opt/share/awgm/ui");
    std::fs::create_dir_all(ui.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("old", &ui).unwrap();
    up(&repo, up_args(&repo.join("dev"))).await.unwrap();
    assert_eq!(std::fs::read_to_string(ui.join("index.html")).unwrap(), "INDEX");
}

// Мутация: не чистить `sys/class/net` → устройство прошлого запуска на месте, красный.
#[tokio::test]
async fn up_drops_devices_of_previous_run() {
    let repo = fake_repo(true, true);
    stub_core(&repo, "exit 0");
    let net = repo.join("dev/root/sys/class/net");
    std::fs::create_dir_all(net.join("nwg5")).unwrap();
    std::fs::write(net.join("nwg5/uevent"), "DEVTYPE=wireguard\n").unwrap();
    up(&repo, up_args(&repo.join("dev"))).await.unwrap();
    assert_eq!(std::fs::read_dir(&net).unwrap().count(), 0);
}

// Мутация: не снимать `.up.json` до запуска → ядро-заглушка его видит, красный.
#[tokio::test]
async fn up_removes_stale_up_file_before_core() {
    let repo = fake_repo(true, true);
    let dir = repo.join("dev");
    let (stale, seen) = (dir.join(UP_FILE), repo.join("seen"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&stale, "{}").unwrap();
    stub_core(&repo, &format!("[ -e '{}' ] && echo stale >'{seen}' || echo none >'{seen}'\nexit 0", stale.display(), seen = seen.display()));
    up(&repo, up_args(&dir)).await.unwrap();
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), "none\n");
}

// Мутация: без замка → манифест переписан, `.up.json` удалён, красный.
#[tokio::test]
async fn up_busy_dir_refused_untouched() {
    let repo = fake_repo(true, true);
    stub_core(&repo, "exit 0");
    let dir = repo.join("dev");
    let _held = lock_dir(&dir).unwrap();
    let files = [dir.join(UP_FILE), dir.join("module/manifest.json"), dir.join("root/sys/class/net/nwg5/uevent")];
    for f in &files {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "чужое").unwrap();
    }
    let e = up(&repo, up_args(&dir)).await.unwrap_err();
    assert!(e.contains(&dir.display().to_string()) && e.contains("занят"), "{e}");
    for f in &files {
        assert_eq!(std::fs::read_to_string(f).unwrap(), "чужое", "{}", f.display());
    }
    assert_eq!(std::fs::read_dir(dir.join("module")).unwrap().count(), 1, "ссылка на бинарь создана");
}

// Review Focus 2. Мутации: проверка длины после проверки бинарей → отказ «нет бинаря»;
// предел 109 или 107 → красный.
#[tokio::test]
async fn up_long_dir_refused() {
    let repo = fake_repo(false, false);
    let sock = |dir: &Path| dir.join("root/var/run/awgm-core/mod-hello.sock").as_os_str().len();
    let dir = repo.join("d".repeat(1 + 108 - sock(&repo.join("d"))));
    assert_eq!(sock(&dir), 108);
    let e = up(&repo, up_args(&dir)).await.unwrap_err();
    assert!(e.contains("108 байт") && e.contains("--dir"), "{e}");
    assert!(!dir.exists(), "каталог создан до отказа");
    // На байт короче длина проходит: отказ — следующий, по манифесту.
    let dir = repo.join("d".repeat(108 - sock(&repo.join("d"))));
    assert_eq!(sock(&dir), 107);
    let e = up(&repo, up_args(&dir)).await.unwrap_err();
    assert!(e.contains("нет манифеста"), "{e}");
}

// F23. Мутация: не проверять манифест → отказ по бинарю без пути манифеста, красный.
#[tokio::test]
async fn up_missing_manifest_refused() {
    let repo = fake_repo(false, true);
    let dir = repo.join("dev");
    let e = up(&repo, up_args(&dir)).await.unwrap_err();
    assert!(e.contains(&repo.join("rust/crates/awgm-mod-hello/manifest.json").display().to_string()), "{e}");
    assert!(!dir.exists());
}

// Мутация: не проверять бинари → дальше `up` создаёт каталог, красный.
#[tokio::test]
async fn up_missing_binary_refused() {
    let repo = fake_repo(true, false);
    let dir = repo.join("dev");
    let e = up(&repo, up_args(&dir)).await.unwrap_err();
    assert!(e.contains(&repo.join("rust/target/debug/awgm-core").display().to_string()), "{e}");
    assert!(e.contains(&build_cmd("awgm-mod-hello")), "{e}");
    assert!(!dir.exists());
}

/// Архив-заглушка модуля `name` под `arch`: манифест и `.meta` — как у `pack-modules.sh`.
/// Группа — `home` у `aa`, `rules` у прочих.
fn put_archive(dir: &Path, name: &str, arch: &str, requires: &[&str]) {
    let group = if name == "aa" { "home" } else { "rules" };
    let mut src = json!({"name": name, "title": {"ru": "М", "en": "M"}, "description": {"ru": "О", "en": "D"}, "bin": "b",
        "executors": [], "requires": {"modules": requires, "kmod": false}, "group": group, "capabilities": [], "resources": [],
        "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1});
    if group == "rules" {
        src["exclusive"] = json!({"group": "routing"});
        src["ui"]["routes"] = json!(["/bb"]);
    }
    let raw = dir.join("src.json");
    std::fs::write(&raw, src.to_string()).unwrap();
    std::fs::write(dir.join(format!("{name}.manifest.json")), stamp(&raw, VERSION).unwrap()).unwrap();
    std::fs::remove_file(&raw).unwrap();
    std::fs::write(dir.join(format!("{name}-{arch}.tar.zst")), name).unwrap();
    std::fs::write(dir.join(format!("{name}-{arch}.meta")), format!("{} 70 {}\n", name.len(), "ab".repeat(32))).unwrap();
}

// Мутации: вывод `stamp` не разбирать → негодный исходник принят; версию не вписать → красный.
#[test]
fn stamp_adds_version_and_parses() {
    let d = TmpDir::new("stamp");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../awgm-mod-hello/manifest.json");
    let m = Manifest::parse(stamp(&src, "9.8.7").unwrap().as_bytes()).unwrap();
    assert_eq!((m.name.as_str(), m.version.as_str()), ("hello", "9.8.7"));
    let bad = d.join("m.json");
    std::fs::write(&bad, std::fs::read_to_string(&src).unwrap().replace("\"awgm-mod-hello\"", "\"../x\"")).unwrap();
    let e = stamp(&bad, "9.8.7").unwrap_err();
    assert!(e.starts_with(&bad.display().to_string()), "{e}");
}

// Q11: у стороннего версия своя — и в `stamp`, и в `up`. Мутации: `up` подставляет версию
// выпуска; версии нет — не отказ → красный.
#[tokio::test]
async fn third_party_version_from_source() {
    let repo = fake_repo(false, true);
    stub_core(&repo, "exit 0");
    std::fs::write(repo.join("rust/target/debug/awgm-mod-x-foo"), "").unwrap();
    let src = repo.join("rust/crates/awgm-mod-x-foo/manifest.json");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    let mut m = json!({"name": "x-foo", "version": "0.4.1", "contract": 1, "author": "a", "title": {"ru": "М", "en": "M"},
        "description": {"ru": "О", "en": "D"}, "bin": "awgm-mod-x-foo", "executors": [], "requires": {"modules": [], "kmod": false},
        "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1});
    std::fs::write(&src, m.to_string()).unwrap();
    let version = |b: &[u8]| Manifest::parse(b).unwrap().version;
    assert_eq!(version(stamp(&src, "9.8.7").unwrap().as_bytes()), "0.4.1");
    let dir = repo.join("dev");
    let args = |dir: &Path| UpArgs { what: What::Module("x-foo".parse().unwrap()), ..up_args(dir) };
    up(&repo, args(&dir)).await.unwrap();
    assert_eq!(version(&std::fs::read(dir.join("module/manifest.json")).unwrap()), "0.4.1");
    m.as_object_mut().unwrap().remove("version");
    std::fs::write(&src, m.to_string()).unwrap();
    // Каталог другой: замок первого ещё может держать копия дескриптора в чужом `fork` до `exec`.
    for e in [stamp(&src, "9.8.7").unwrap_err(), up(&repo, args(&repo.join("dev2"))).await.unwrap_err()] {
        assert!(e.starts_with(&src.display().to_string()) && e.contains("version"), "{e}");
    }
}

// Компонент без группы каталог выпуска не примет. Мутация: убрать `group` у одного из манифестов →
// красный.
#[test]
fn module_manifests_name_a_group() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut seen = Vec::new();
    for e in std::fs::read_dir(crates).unwrap() {
        let f = e.unwrap().path().join("manifest.json");
        if f.is_file() {
            let m = Manifest::parse(stamp(&f, VERSION).unwrap().as_bytes()).unwrap();
            assert!(m.group.is_some(), "{}: нет group", f.display());
            seen.push(m.name.to_string());
        }
    }
    assert!(seen.iter().any(|n| n == "firc"), "{seen:?}");
}

/// Правка готового манифеста в каталоге архивов.
fn edit(d: &Path, name: &str, f: impl FnOnce(&mut Value)) {
    let p = d.join(format!("{name}.manifest.json"));
    let mut m: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    f(&mut m);
    std::fs::write(p, m.to_string()).unwrap();
}

// B1. Мутации: второй архив заводит строку модуля заново → первый потерян; группа — константа, а не
// поле манифеста; `exclusive`, `core` или `routes` не взяты из манифеста → красный.
#[test]
fn catalog_from_archives() {
    let d = TmpDir::new("cat");
    put_archive(&d, "bb", "mipsel", &["aa"]);
    edit(&d, "bb", |m| m["requires"]["core"] = json!("0.1"));
    put_archive(&d, "aa", "mips", &[]);
    put_archive(&d, "aa", "x86_64", &[]);
    let c = catalog(VERSION, "https://h/r/", &d, None).unwrap();
    let ar = |f: &str| Archive { url: format!("https://h/r/{f}.tar.zst"), size: 2, unpacked_size: 70, sha256: "ab".repeat(32), light: None };
    let l = |ru: &str, en: &str| manifest::L10n { ru: ru.into(), en: en.into() };
    let entry = |name: &str, group: ShellSection, requires: Vec<ModuleName>, archs: &[&str]| Entry {
        name: name.parse().unwrap(),
        version: VERSION.to_owned(),
        contract: awgm_proto::CONTRACT,
        core: (name == "bb").then(|| "0.1".to_owned()),
        routes: if name == "bb" { vec!["/bb".to_owned()] } else { vec![] },
        notes: None,
        title: l("М", "M"),
        description: l("О", "D"),
        group,
        requires,
        exclusive: (group == ShellSection::Rules).then(|| "routing".to_owned()),
        archives: archs.iter().map(|a| ((*a).to_owned(), ar(&format!("{name}-{a}")))).collect(),
    };
    let modules = vec![entry("aa", ShellSection::Home, vec![], &["mips", "x86_64"]), entry("bb", ShellSection::Rules, vec!["aa".parse().unwrap()], &["mipsel"])];
    assert_eq!(c, Catalog { modules, external: vec![] });
}

// Мутация на правило: снять проверку → свой случай красный.
#[test]
fn catalog_refuses_bad_input() {
    type Case = (&'static str, &'static str, fn(&Path), &'static str);
    let cases: [Case; 13] = [
        ("версия", "0.0.1", |_| {}, "aa.manifest.json: модуль aa версии"),
        ("чужой манифест", VERSION, |d| {
            put_archive(d, "bb", "mips", &[]);
            std::fs::copy(d.join("bb.manifest.json"), d.join("aa.manifest.json")).unwrap();
        }, "aa.manifest.json: модуль bb версии"),
        ("нет манифеста", VERSION, |d| std::fs::remove_file(d.join("aa.manifest.json")).unwrap(), "aa.manifest.json: "),
        ("нет group", VERSION, |d| {
            edit(d, "aa", |m| drop(m.as_object_mut().unwrap().remove("group").unwrap()));
        }, "aa.manifest.json: нужно поле group"),
        ("нет contract", VERSION, |d| edit(d, "aa", |m| drop(m.as_object_mut().unwrap().remove("contract").unwrap())), "aa.manifest.json: нужно поле contract"),
        ("нужно новое ядро", VERSION, |d| edit(d, "aa", |m| m["requires"]["core"] = json!("99.0")), "не годится: Core(\"99.0\")"),
        ("нет .meta", VERSION, |d| std::fs::remove_file(d.join("aa-mips.meta")).unwrap(), "aa-mips.meta: "),
        ("битая .meta", VERSION, |d| std::fs::write(d.join("aa-mips.meta"), "2 70").unwrap(), "aa-mips.meta: нужно"),
        ("недописанный архив", VERSION, |d| std::fs::write(d.join("aa-mips.tar.zst"), "a").unwrap(), "aa-mips.tar.zst: 1 байт, а в .meta — 2"),
        ("имя без архитектуры", VERSION, |d| std::fs::write(d.join("aa.tar.zst"), "aa").unwrap(), "aa.tar.zst: нужно"),
        ("зависимости нет", VERSION, |d| put_archive(d, "bb", "mips", &["cc"]), "bb.requires"),
        // Q14: архитектура — после последнего дефиса.
        ("сторонний", VERSION, |d| {
            let mf = std::fs::read_to_string(d.join("aa.manifest.json")).unwrap();
            let mf = mf.replace("\"name\": \"aa\"", "\"name\": \"x-foo\", \"author\": \"a\"");
            std::fs::write(d.join("x-foo.manifest.json"), mf).unwrap();
            for e in ["tar.zst", "meta"] {
                std::fs::copy(d.join(format!("aa-mips.{e}")), d.join(format!("x-foo-mips.{e}"))).unwrap();
            }
        }, "\"x-foo\": имя стороннего модуля"),
        ("архивов нет", VERSION, |d| std::fs::remove_file(d.join("aa-mips.tar.zst")).unwrap(), "архивов"),
    ];
    for (what, version, f, want) in cases {
        let d = TmpDir::new("cat-bad");
        put_archive(&d, "aa", "mips", &[]);
        f(&d);
        let e = catalog(version, "https://h/r", &d, None).expect_err(what);
        assert!(e.contains(want), "{what}: {e}");
    }
    let d = TmpDir::new("cat-url");
    put_archive(&d, "aa", "mips", &[]);
    assert!(catalog(VERSION, "http://h/r", &d, None).unwrap_err().contains("нужен https://"));
    for bad in ["https://h/a b", "https://h/r?k=v", "https://h/r#x", "https://h/r\n"] {
        assert!(catalog(VERSION, bad, &d, None).unwrap_err().starts_with("--base-url: "), "{bad:?}");
    }
    // Путь файла — не адрес: в нём они обычные символы.
    assert!(catalog(VERSION, "file:///a b#?", &d, None).is_ok());
}

// B29. Мутации: файл не прочитан (пусто) → красный; правила каталога к нему не применены → красный.
#[test]
fn catalog_takes_external_file() {
    let d = TmpDir::new("cat-ext");
    put_archive(&d, "aa", "mips", &[]);
    let f = d.join("external.json");
    let entry = |name: &str| format!(r#"[{{"name":"{name}","title":{{"ru":"Т","en":"T"}},"description":{{"ru":"","en":""}},"group":"servers","author":"a","archives":{{"mips":"https://h/x"}}}}]"#);
    std::fs::write(&f, entry("x-foo")).unwrap();
    let c = catalog(VERSION, "https://h/r", &d, Some(&f)).unwrap();
    assert_eq!((c.external.len(), c.external[0].name.as_str()), (1, "x-foo"));
    std::fs::write(&f, entry("foo")).unwrap();
    assert!(catalog(VERSION, "https://h/r", &d, Some(&f)).unwrap_err().contains("\"foo\""));
    std::fs::write(&f, "{").unwrap();
    assert!(catalog(VERSION, "https://h/r", &d, Some(&f)).unwrap_err().contains("external.json: "));
    assert!(catalog(VERSION, "https://h/r", &d, Some(&d.join("нет"))).is_err());
    // Файл репозитория проходит те же правила.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../external.json");
    catalog(VERSION, "https://h/r", &d, Some(&repo)).unwrap();
}

// Мутации: `--module` и `--release` вместе приняты; ни одного — принято → красный.
#[test]
fn up_takes_module_or_release() {
    assert!(matches!(parse_up(&["--release", "a"]), Some(UpArgs { what: What::Release(p), .. }) if p == Path::new("a")));
    assert!(matches!(parse_up(&["--module", "hello"]), Some(UpArgs { what: What::Module(_), .. })));
    for bad in [&["--release", "a", "--module", "hello"][..], &["--module", "hello", "--release", "a"], &["--dir", "d"], &["--release"]] {
        assert!(parse_up(bad).is_none(), "{bad:?}");
    }
}

// Мутации: умолчание `ndw2`; `--auth ndw2` даёт ndw4 → красный.
#[test]
fn up_auth_scheme_flag() {
    let scheme = |args: &[&str]| parse_up(&[&["--module", "hello"], args].concat()).map(|a| a.auth);
    assert_eq!(scheme(&[]), Some(NDW4));
    assert_eq!(scheme(&["--auth", "ndw4"]), Some(NDW4));
    assert_eq!(scheme(&["--auth", "ndw2"]), Some(Scheme::Ndw2));
    assert_eq!(scheme(&["--auth", "none"]), None);
    assert_eq!(scheme(&["--auth", "ndw2", "--auth", "ndw4"]), None);
}

// Мутация: схема из флага до фейка не доходит → красный.
#[tokio::test]
async fn up_fake_auth_speaks_chosen_scheme() {
    let d = TmpDir::new("up-auth");
    for (scheme, ndw4) in [(NDW4, true), (Scheme::Ndw2, false)] {
        let (_ndms, auth) = start_fakes(d.join("root"), scheme).await;
        let (h, _) = http(auth.addr(), "GET", "/auth", "").await.unwrap();
        assert_eq!(h.contains("x-ndw4-interactive"), ndw4, "{h}");
    }
}

// Мутации: флаг `--module` ядру; каталог не под `--sys-root` → красный.
#[tokio::test]
async fn up_release_gives_core_catalog_only() {
    let repo = fake_repo(false, false);
    std::fs::create_dir_all(repo.join("rust/target/debug")).unwrap();
    let (pack, dir) = (repo.join("pack"), repo.join("dev"));
    std::fs::create_dir(&pack).unwrap();
    put_archive(&pack, "aa", "mips", &[]);
    let args = || UpArgs { what: What::Release(pack.clone()), ..up_args(&dir) };
    stub_core(&repo, &format!("echo \"$@\" >'{}'", repo.join("argv").display()));
    // Без помощника установщика — отказ до любых действий.
    let e = up(&repo, args()).await.unwrap_err();
    assert!(e.contains("rust/target/debug/awgm-fetch") && e.contains("-p awgm-core -p awgm-fetch "), "{e}");
    assert!(!dir.exists());
    std::fs::write(repo.join("rust/target/debug/awgm-fetch"), "").unwrap();
    up(&repo, args()).await.unwrap();
    let argv = std::fs::read_to_string(repo.join("argv")).unwrap();
    assert!(argv.contains(&format!("--sys-root {}", dir.join("root").display())) && !argv.contains("--module"), "{argv}");
    let c = Catalog::parse(&std::fs::read(dir.join("root/opt/lib/awgm/catalog.json")).unwrap()).unwrap();
    assert_eq!(c.modules[0].archives["mips"].url, format!("file://{}/aa-mips.tar.zst", pack.display()));
    assert!(!dir.join("module").exists());
}

// Строка — как в журнале ядра (`disk::load_catalog`); дальше ядро работает с пустым каталогом.
// Мутации: строку не смотреть → `up` не выходит сам; не остановить ядро → то же, красный.
#[tokio::test]
async fn up_release_core_without_dev_refused() {
    let repo = fake_repo(false, false);
    std::fs::create_dir_all(repo.join("rust/target/debug")).unwrap();
    std::fs::write(repo.join("rust/target/debug/awgm-fetch"), "").unwrap();
    put_archive(&repo, "aa", "mips", &[]);
    stub_core(&repo, &format!("echo 'E каталог выпуска /c: модуль aa: {FILE_URL_DEV_ONLY}' >&2\nexec tail -f /dev/null"));
    let a = UpArgs { what: What::Release(repo.to_path_buf()), ..up_args(&repo.join("dev")) };
    let r = tokio::time::timeout(std::time::Duration::from_secs(60), up(&repo, a)).await.expect("ядро не остановлено");
    let e = r.unwrap_err();
    assert!(e.contains("без feature dev") && e.contains(&build_cmd("awgm-fetch")), "{e}");
}

// Литерал — строка скрипта хука (`ndms/hook-script.sh`) при `t` из одних нулей. Мутация:
// другой порядок полей (или `system_name` не по типу id) → красный.
#[test]
fn hook_line_roundtrip() {
    let d = TmpDir::new("hook");
    std::fs::write(d.join(UP_FILE), json!({"dir": &*d}).to_string()).unwrap();
    std::fs::create_dir_all(spool_file(&d.join("root")).parent().unwrap()).unwrap();
    hook(&["--dir", d.to_str().unwrap(), "ifcreated", "Wireguard2", "level=running"]).unwrap();
    let got = std::fs::read_to_string(spool_file(&d.join("root"))).unwrap();
    assert_eq!(got, "type=ifcreated&id=Wireguard2&system_name=nwg2&layer=&level=running&address=&t=0.00\n");
}

// У хука часов нет интерфейса. Мутация: требовать у него id → usage, красный.
#[test]
fn hook_time_takes_no_interface() {
    let d = TmpDir::new("hook-time");
    std::fs::write(d.join(UP_FILE), json!({"dir": &*d}).to_string()).unwrap();
    std::fs::create_dir_all(spool_file(&d.join("root")).parent().unwrap()).unwrap();
    let dir = d.to_str().unwrap();
    hook(&["--dir", dir, "time"]).unwrap();
    let got = std::fs::read_to_string(spool_file(&d.join("root"))).unwrap();
    assert_eq!(got, "type=time&id=&system_name=&layer=&level=&address=&t=0.00\n");
    assert_eq!(hook(&["--dir", dir, "time", "Wireguard2"]), Err(USAGE.to_owned()));
}

// Мутация: без проверки (или проверка не всех полей) → строка в spool, красный.
#[test]
fn hook_field_separators_refused() {
    let d = TmpDir::new("hook-sep");
    std::fs::write(d.join(UP_FILE), json!({"dir": &*d}).to_string()).unwrap();
    let spool = spool_file(&d.join("root"));
    std::fs::create_dir_all(spool.parent().unwrap()).unwrap();
    for bad in ["a&level=up", "a\ntype=ifcreated", "a\r"] {
        for field in ["id", "system_name", "layer", "level", "address"] {
            let pair = format!("{field}={bad}");
            let args = match field {
                "id" => vec!["--dir", d.to_str().unwrap(), "ifcreated", bad, "system_name=nwg2"],
                _ => vec!["--dir", d.to_str().unwrap(), "ifcreated", "Wireguard2", &pair],
            };
            let e = hook(&args).unwrap_err();
            assert!(e.contains(&format!("{bad:?}")), "{pair:?}: {e}");
        }
    }
    assert!(!spool.exists());
}

#[test]
fn system_name_by_type() {
    assert_eq!(system_name("Wireguard5").as_deref(), Some("nwg5"));
    assert_eq!(system_name("OpkgTun12").as_deref(), Some("opkgtun12"));
    assert_eq!(system_name("Proxy0").as_deref(), Some("t2s0"));
    assert_eq!(system_name("Bridge0"), None);
    assert_eq!(system_name("Wireguard"), None);
}
