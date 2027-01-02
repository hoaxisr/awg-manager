use super::*;
use crate::tests::put_archive;
use awgm_devkit::TmpDir;

const LOG: &str = "# aa\n\n## 1.2.3\n\n### ru\nраз\n\nдва\n\n### en\none\n\n## 1.2.2\n\n### ru\nстарое\n\n### en\nold\n";

// Мутации: раздел соседней версии читается; порог строк; строки вне частей теряются молча → красный.
#[test]
fn notes_of_one_version() {
    let n = notes(LOG, "1.2.3").unwrap();
    assert_eq!((n.ru.as_str(), n.en.as_str()), ("раз\nдва", "one"));
    assert_eq!(notes(LOG, "1.2.2").unwrap().en, "old");
    let of = |body: &str| notes(&format!("## 1.0.0\n{body}"), "1.0.0").unwrap_err();
    for (body, want) in [
        ("### ru\nа\n", "`### en`: нужно"),
        ("### en\na\n", "`### ru`: нужно"),
        ("### ru\n1\n2\n3\n4\n### en\na\n", "`### ru`: нужно"),
        ("текст\n### ru\nа\n### en\na\n", "\"текст\""),
        ("### ru\nа\n### de\nb\n### en\na\n", "\"### de\""),
    ] {
        let e = of(body);
        assert!(e.contains(want), "{body:?}: {e}");
    }
    assert!(notes(LOG, "1.2").unwrap_err().contains("нет раздела `## 1.2`"));
}

// Версию в манифесте подняли, а «что нового» не написали — выпуск откажет; узнаётся это здесь.
#[test]
fn every_component_has_notes_for_its_version() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut seen = 0;
    for dir in std::fs::read_dir(crates).unwrap() {
        let dir = dir.unwrap().path();
        let Ok(src) = std::fs::read(dir.join("manifest.json")) else { continue };
        let m = Manifest::parse(&manifest::stamp(&src).unwrap()).unwrap();
        let text = std::fs::read_to_string(dir.join("CHANGELOG.md")).unwrap();
        notes(&text, &m.version).unwrap_or_else(|e| panic!("{}: {e}", m.name));
        seen += 1;
    }
    assert!(seen >= 10, "{seen}");
}

// Мутации: архивы чужой архитектуры в записи; `notes` не заполнены; правила записи не проверяются; два модуля приняты
// → красный.
#[test]
fn entry_of_one_component() {
    let d = TmpDir::new("entry");
    put_archive(&d, "aa", "mips", &[]);
    put_archive(&d, "aa", "x86_64", &[]);
    let log = d.join("CHANGELOG.md");
    std::fs::write(&log, LOG).unwrap();
    let of = || entry("mips", "https://h/c/aa/1.2.3/mips", &log, &d);
    let e = of().unwrap();
    assert_eq!(e.archives.keys().collect::<Vec<_>>(), ["mips"]);
    assert_eq!(e.archives["mips"].url, "https://h/c/aa/1.2.3/mips/aa-mips.tar.zst");
    assert_eq!(e.notes.unwrap().ru, "раз\nдва");

    std::fs::write(&log, LOG.replace("one", &"x".repeat(513))).unwrap();
    assert!(of().unwrap_err().contains("aa.notes"));
    std::fs::write(&log, LOG).unwrap();
    put_archive(&d, "bb", "mips", &[]);
    assert!(of().unwrap_err().contains("найдено 2"));
    assert!(entry("aarch64", "https://h/c", &log, &d).unwrap_err().contains("архивов"));
}

// Мутации: записи не по имени; незнакомое поле теряется; каталог не проверяется; сторонние не добавлены или файл не
// прочитан → красный. `external` здесь — файл репозитория: он проходит те же правила.
#[test]
fn index_from_entries() {
    let d = TmpDir::new("index");
    let write = |name: &str, requires: &[&str]| {
        let dir = d.join(name);
        std::fs::create_dir(&dir).unwrap();
        put_archive(&dir, name, "mips", requires);
        std::fs::write(dir.join("log"), LOG).unwrap();
        let mut v = json!(entry("mips", "https://h/c", &dir.join("log"), &dir).unwrap());
        v["later"] = json!(1);
        let file = d.join(format!("{name}.json"));
        std::fs::write(&file, v.to_string()).unwrap();
        file
    };
    let (bb, aa) = (write("bb", &["aa"]), write("aa", &[]));
    let external = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../external.json");
    let c = index(&[&bb, &aa], Some(&external)).unwrap();
    assert_eq!([&c["modules"][0]["name"], &c["modules"][1]["name"]], ["aa", "bb"]);
    assert_eq!(c["modules"][0]["later"], 1);
    assert_eq!(c["external"].as_array().unwrap().len(), serde_json::from_slice::<Vec<Value>>(&std::fs::read(&external).unwrap()).unwrap().len());
    assert!(index(&[&bb], None).unwrap_err().contains("bb.requires"));
    assert!(index(&[&aa, &aa], None).unwrap_err().contains("имя повторено"));
    assert!(index(&[&d.join("нет")], None).unwrap_err().contains("нет: "));
    let own = d.join("external.json");
    std::fs::write(&own, r#"[{"name":"foo","title":{"ru":"Т","en":"T"},"description":{"ru":"","en":""},"group":"servers","author":"a","archives":{"mips":"https://h/x"}}]"#).unwrap();
    assert!(index(&[&aa], Some(&own)).unwrap_err().contains("\"foo\""));
    std::fs::write(&own, "{").unwrap();
    assert!(index(&[&aa], Some(&own)).unwrap_err().contains("external.json: "));
    assert!(index(&[&aa], Some(&d.join("нет"))).is_err());
}
