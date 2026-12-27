use super::*;

#[tokio::test]
async fn file_out_must_be_regular_in_existing_dir() {
    let (p, d) = (pki(Validity::Ok), Dir::new("out"));
    std::fs::create_dir(d.at("dir")).unwrap();
    std::os::unix::fs::symlink(d.at("a.bin"), d.at("link")).unwrap();
    for (out, code) in [("dir", 2), ("link", 2), ("none/f", 1), ("a.bin/f", 1)] {
        assert_eq!(refused(&d.job(1, json!({"out": d.at(out)})), &p).await.0, code, "{out}");
    }
    assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned(), "dir".to_owned(), "link".to_owned()], b"old".to_vec()));
    assert!(d.at("link").is_symlink());
}

// B19: перед началом — и когда до узла не дошло. Мутации: не убирать чужие суммы; убирать всё, что
// кончается на `.part`; идти по ссылке → красный.
#[tokio::test]
async fn file_sweeps_only_its_old_parts() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("sweep"), body(10));
    let foreign = ["a.bin.tar.part", "a.bin.0123456789ABCDEF.part", "a.bin.0123456789abcdef0.part", "a.bin2.0123456789abcdef.part", "b.part"];
    for f in foreign.iter().copied().chain(["a.bin.part", "a.bin.0123456789abcdef.part", &part(&b)]) {
        std::fs::write(d.at(f), "x").unwrap();
    }
    let with = |more: &[&str]| {
        let mut l: Vec<String> = foreign.iter().chain(&["a.bin"]).chain(more).map(|s| (*s).to_owned()).collect();
        l.sort();
        l
    };
    assert_eq!(refused(&d.job(1, json!({"sha256": sha(&b)})), &p).await.0, 10);
    assert_eq!(d.ls(), with(&[&part(&b)]));
    assert_eq!(refused(&d.job(1, json!({})), &p).await.0, 10);
    assert_eq!(d.ls(), with(&[]));
    // Ссылка под именем временного файла: её цель не пишется.
    std::os::unix::fs::symlink(d.at("b.part"), d.at(&part(&b))).unwrap();
    let (port, _) = serve_once(p.server.clone(), ok(&b)).await;
    assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await.0, 1);
    assert_eq!((d.ls(), d.read("b.part")), (with(&[]), b"x".to_vec()));
}

// B3, B8, B11, B13. Мутации: убрать `deny_unknown_fields`; не проверять `Range`, `sha256`, `max` → красный.
#[test]
fn file_bad_request_is_2_without_values() {
    let good = json!({"url": "https://h/p?k=SECRET", "out": "/d/a", "max": 10, "sha256": "0".repeat(64), "size": 10, "headers": {"X-T": "SECRET"}, "interface": "wg0", "dns": ["10.2.0.1"]});
    let j = parse(good.to_string().as_bytes()).unwrap();
    assert_eq!((j.out, j.part), (PathBuf::from("/d/a"), PathBuf::from("/d/a.0000000000000000.part")));
    for (k, v) in [
        ("x", json!(1)),
        ("url", json!("http://h/SECRET")),
        ("url", json!("https://u:SECRET@h/")),
        ("url", json!("https:///SECRET")),
        ("out", json!("/")),
        ("out", json!("")),
        ("out", json!("/d/..")),
        ("max", json!(9)),
        ("max", Value::Null),
        ("sha256", json!("0".repeat(63))),
        ("sha256", json!("A".repeat(64))),
        ("headers", json!({"Range": "SECRET"})),
        ("headers", json!({"if-range": "SECRET"})),
        ("headers", json!({"Host": "SECRET"})),
        ("headers", json!({"X-T": "SECRET\r\nA: b"})),
        ("dns", Value::Null),
        ("interface", json!("a/b")),
    ] {
        let mut bad = good.clone();
        bad[k] = v.clone();
        let e = parse(bad.to_string().as_bytes()).err().unwrap_or_else(|| panic!("{k}: {v}"));
        assert!(e.code() == 2 && !e.to_string().contains("SECRET"), "{k} {v}: {e}");
    }
    assert_eq!(parse(br#"{"url":"https://h/","out":"/d/a","max":0}"#).err().unwrap().code(), 2);
    let two = format!("{good}\n{good}");
    assert_eq!(parse(two.as_bytes()).err().unwrap().code(), 2);
}

// B12: на прямой путь не переходит. Мутация: терять `interface` в `parse` → запрос ушёл, красный.
