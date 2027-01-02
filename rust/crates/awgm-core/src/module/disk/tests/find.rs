//! Тесты поиска установленных модулей.

use super::*;

pub(super) fn tree(d: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(d).unwrap().map(|e| e.unwrap()) {
        if e.file_type().unwrap().is_dir() {
            out.extend(tree(&e.path()));
        }
        out.push(e.path());
    }
    out.sort();
    out
}

// Мутации: `find` удаляет ненайденное; каталог без `current` — `Broken`; файл с именем модуля
// — `Broken` (`ENOTDIR`) → красный.
#[test]
fn find_by_current_link() {
    let t = TmpDir::new("find");
    assert!(find(&t.join("none")).unwrap().is_empty());
    put(&t, "aa", "aa", crate::VERSION, true);
    link(&t, "aa", crate::VERSION);
    put(&t, "bb", "bb", "1.0", true);
    std::fs::write(t.join("junk"), "").unwrap();
    link(&t, "Bad-Name", "1.0");
    let before = tree(&t);
    assert_eq!(found(&t), BTreeMap::from([("aa".to_owned(), Ok(t.join("aa/current")))]));
    assert_eq!(tree(&t), before);
}

// Q11: своя версия, `bin` проверяется по номеру контракта; уборка каталог стороннего не трогает.
// Мутация: сверять версию у всех → `x-cut` исправен, красный.
#[test]
fn find_third_party_by_contract() {
    let t = TmpDir::new("find");
    for (n, contract, bin) in [("x-ok", 1, true), ("x-cut", 1, false), ("x-old", 2, false)] {
        put(&t, n, "aa", "0.4.1", bin);
        let mf = t.join(n).join("0.4.1/manifest.json");
        let mut m = Manifest::parse(&std::fs::read(&mf).unwrap()).unwrap();
        m.name = n.parse().unwrap();
        (m.contract, m.author) = (Some(contract), Some("a".into()));
        std::fs::write(&mf, serde_json::to_vec(&m).unwrap()).unwrap();
        link(&t, n, "0.4.1");
    }
    let before = tree(&t);
    sweep(&t);
    assert_eq!(tree(&t), before);
    let mut got = found(&t);
    assert_eq!(got.remove("x-ok"), Some(Ok(t.join("x-ok/current"))));
    assert_eq!(got.remove("x-old"), Some(Ok(t.join("x-old/current"))));
    let why = got.remove("x-cut").unwrap().unwrap_err();
    assert!(why.contains("awgm-mod-hello"), "{why}");
}

// Своя версия модулю каталога не мешает; его страницы из общей с оболочкой сборки — только под ядром того же выпуска.
// Мутации: сверять версию; `shell_pages` всегда `false`; всегда `true`; не смотреть `ui.routes` → красный.
#[test]
fn find_catalog_by_contract_and_pages() {
    let t = TmpDir::new("find");
    for (n, version, routes, entry) in [("aa", "1.0", false, false), ("bb", "1.0", true, false), ("cc", "1.0", true, true), ("dd", crate::VERSION, true, false)] {
        put(&t, n, n, version, true);
        let dir = t.join(n).join(version);
        let mut m = Manifest::parse(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        m.contract = Some(awgm_proto::CONTRACT);
        m.ui.routes.extend(routes.then(|| "/p".to_owned()));
        std::fs::write(dir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        std::fs::create_dir(dir.join("ui")).unwrap();
        if entry {
            std::fs::write(dir.join("ui/index.js.gz"), "").unwrap();
        }
        link(&t, n, version);
    }
    let fits: BTreeMap<_, _> = find(&t).unwrap().iter().map(|f| (f.name().to_string(), f.installed().unwrap().misfit())).collect();
    let want = [("aa", None), ("bb", Some(Misfit::Contract)), ("cc", None), ("dd", None)];
    assert_eq!(fits, want.map(|(n, w)| (n.to_owned(), w)).into());
}

// Q11: незнакомое поле чужого контракта — не порча, своего — порча; имя сверяется и здесь.
// Мутации: без `Foreign::read` → `x-new` повреждён; без сверки имени → `x-alias` чужой; имя поля в
// причине как есть — красный.
#[test]
fn find_foreign_contract_not_broken() {
    let t = TmpDir::new("find");
    for (home, name, contract) in [("x-new", "x-new", 2), ("x-own", "x-own", 1), ("x-alias", "x-new", 2)] {
        let v = t.join(home).join("2.0");
        std::fs::create_dir_all(&v).unwrap();
        let m = serde_json::json!({"name": name, "contract": contract, "version": "2.0", "colour\u{202e}": "red"});
        std::fs::write(v.join("manifest.json"), m.to_string()).unwrap();
        link(&t, home, "2.0");
    }
    let before = tree(&t);
    sweep(&t);
    let mut got = found(&t);
    assert_eq!(tree(&t), before);
    assert_eq!(got.remove("x-new"), Some(Err("чужой контракт, версия Some(\"2.0\")".to_owned())));
    assert_eq!(got.keys().collect::<Vec<_>>(), ["x-alias", "x-own"]);
    for (n, r) in got {
        let why = r.unwrap_err();
        assert!(why.starts_with("файлы компонента повреждены: ") && why.contains("colour\\u{202e}"), "{n}: {why}");
    }
}

// B14. Мутации: `metadata` вместо `symlink_metadata` у цели `current` → `ee` найден; проверять
// `bin` у любой версии → `old` повреждён; не проверять вовсе → `cut` исправен; один манифест — порча → `bare` повреждён; без сверки
// одного компонента или имени → `cc`, `dd`, `hh` исправны — красный.
#[test]
fn find_broken_forms_b14() {
    let t = TmpDir::new("find");
    put(&t, "ok", "ok", crate::VERSION, true);
    link(&t, "ok", crate::VERSION);
    link(&t, "bb", "2.0");
    put(&t, "Bad", "cc", "1.0", true);
    link(&t, "cc", "../Bad/1.0");
    put(&t, "dd/a", "dd", "1.0", true);
    link(&t, "dd", "a/1.0");
    put(&t, "ee", "ee", "1.0", true);
    symlink("1.0", t.join("ee/link")).unwrap();
    link(&t, "ee", "link");
    std::fs::create_dir_all(t.join("gg/1.0")).unwrap();
    std::fs::write(t.join("gg/1.0/manifest.json"), "{").unwrap();
    link(&t, "gg", "1.0");
    put(&t, "hh", "cc", "1.0", true);
    link(&t, "hh", "1.0");
    for n in ["cut", "bare"] {
        put(&t, n, n, crate::VERSION, false);
        link(&t, n, crate::VERSION);
    }
    std::fs::create_dir(t.join("cut").join(crate::VERSION).join("ui")).unwrap();
    put(&t, "old", "old", "0.9", false);
    link(&t, "old", "0.9");
    // Не ссылка: установлен, но негоден — не мусор.
    std::fs::create_dir_all(t.join("real/current")).unwrap();
    // Манифест разобран — версия известна. Мутации: `None` всем → `cut`, `hh`; версия — по имени
    // каталога → `gg` — красный.
    let versions: BTreeMap<_, _> = find(&t).unwrap().into_iter().filter_map(|f| if let Found::Broken(b) = f { Some((b.name.to_string(), b.version?)) } else { None }).collect();
    assert_eq!(versions, BTreeMap::from([("cut".to_owned(), crate::VERSION.to_owned()), ("hh".to_owned(), "1.0".to_owned())]));
    let mut got = found(&t);
    assert_eq!(got.remove("ok"), Some(Ok(t.join("ok/current"))));
    for n in ["old", "bare"] {
        assert_eq!(got.remove(n), Some(Ok(t.join(n).join("current"))), "{n}");
    }
    assert_eq!(got.keys().collect::<Vec<_>>(), ["bb", "cc", "cut", "dd", "ee", "gg", "hh", "real"]);
    for (n, r) in got {
        let why = r.expect_err(&n);
        assert!(why.starts_with("файлы компонента повреждены: "), "{n}: {why}");
    }
}

// Каталог не прочитался — не «модулей нет». Мутация: любой отказ — пусто → красный.
#[test]
fn find_unreadable_dir_is_error() {
    let t = TmpDir::new("find");
    std::fs::write(t.join("modules"), "").unwrap();
    assert_eq!(find(&t.join("modules")).unwrap_err().kind(), ErrorKind::NotADirectory);
}
