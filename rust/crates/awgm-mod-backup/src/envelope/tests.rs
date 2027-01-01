use super::*;
use serde_json::{Value, json};

/// С отступами и переводами строк: файл могли открыть и сохранить.
const COPY: &[u8] = include_bytes!("../../testdata/copy.json");
/// Каким пишет файл код тега `v3.0.0-beta4`: порядок полей — его типов, значения — его тестов.
const BETA4: &str = include_str!("../../../awgm-proto/testdata/backup_beta4.json");

fn sample() -> Value {
    serde_json::from_slice(COPY).unwrap()
}

fn bytes(v: &Value) -> Bytes {
    serde_json::to_vec(v).unwrap().into()
}

/// Отказ в том порядке, в каком файл читает проверка.
fn refused(file: Bytes) -> String {
    core(&file).and_then(|_| parse(&file)).err().expect("принят")
}

// Мутация: снять `rename_all` с `File` → красный.
#[test]
fn envelope_roundtrip_keeps_bytes() {
    let file = Bytes::from_static(COPY);
    let e = parse(&file).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((e.exported_at, e.core_version.as_str()), (1798723800, "3.0.0~beta3"));
    let skipped = serde_json::from_value(sample()["skipped"].clone()).unwrap();
    let made = assemble(e.exported_at, &e.core, &e.modules, skipped).unwrap();
    let mut want = sample();
    want["coreVersion"] = json!(CORE_VERSION);
    assert_eq!(serde_json::from_slice::<Value>(&made).unwrap(), want);
    // Буфер сразу нужного размера. Мутация: `serde_json::to_vec` → красный.
    assert_eq!(made.capacity(), made.len());
    // Части — теми же байтами, с их пробелами.
    for part in e.modules.values().chain([&e.core]) {
        assert!(made.windows(part.len()).any(|w| w == part));
    }
    assert!(e.modules.values().any(|p| p.windows(5).any(|w| w == b":   \"")));
    // Пустого `skipped` в файле нет.
    let made = assemble(1, b"{}", &BTreeMap::new(), Vec::new()).unwrap();
    assert_eq!(made, format!(r#"{{"type":"awgm-backup","version":1,"exportedAt":1,"coreVersion":"{CORE_VERSION}","core":{{}},"modules":{{}}}}"#).as_bytes());
}

// Прочитан и собран байт в байт, кроме версии ядра. Мутация: другой порядок полей `File` → красный.
#[test]
fn beta4_file_is_read_and_written_alike() {
    let e = parse(&Bytes::from_static(BETA4.as_bytes())).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(e.core_version, "3.0.0~beta4");
    let skipped = serde_json::from_str::<Value>(BETA4).unwrap()["skipped"].clone();
    let made = assemble(e.exported_at, &e.core, &e.modules, serde_json::from_value(skipped).unwrap()).unwrap();
    assert_eq!(String::from_utf8(made).unwrap(), BETA4.replace("3.0.0~beta4", CORE_VERSION));
}

// Мутация: часть копируется (`Bytes::copy_from_slice`) → красный.
#[test]
fn parts_are_not_copied() {
    let file = Bytes::from(COPY.to_vec());
    let e = parse(&file).unwrap_or_else(|e| panic!("{e}"));
    for part in e.modules.values().chain([&e.core, &core(&file).unwrap()]) {
        assert!(file.as_ptr_range().contains(&part.as_ptr()));
    }
}

// Тип и версия — раньше незнакомых полей. Мутация: строгий разбор первым → красный.
#[test]
fn envelope_versions_refused() {
    const NOT_OURS: &str = "это не резервная копия AWG Manager";
    for (at, value, want) in [("type", json!("другое"), NOT_OURS), ("type", json!("S3CRET-MARK"), NOT_OURS), ("version", json!(2), NEWER)] {
        let mut v = sample();
        v["новое"] = json!(1);
        v[at] = value;
        assert_eq!(refused(bytes(&v)), want, "{at}");
    }
    assert_eq!(refused(bytes(&json!([]))), NOT_OURS);
    assert_eq!(refused(Bytes::from_static(b"{\n  \"type\": ")), "копия не читается: строка 2, столбец 10");
    assert_eq!(refused(Bytes::new()), "копия не читается: строка 1, столбец 0");
}

// Мутации: снять `deny_unknown_fields` с `File` или `Skipped`; текст serde в отказе; имя компонента — любая строка → красный.
#[test]
fn unknown_field_in_envelope_refused() {
    for at in ["", "/skipped/0"] {
        let mut v = sample();
        v.pointer_mut(at).unwrap()["bogusField"] = json!("S3CRET-MARK");
        let e = refused(bytes(&v));
        assert!(e.contains("«bogusField»") && e.contains("строка 1") && !e.contains("S3CRET"), "{at}: {e}");
    }
    for (at, value) in [("/exportedAt", json!("S3CRET-MARK")), ("/modules", json!({"S3CRET MARK": {}})), ("/skipped/0/module", json!("S3CRET MARK"))] {
        let mut v = sample();
        *v.pointer_mut(at).unwrap() = value;
        let e = refused(bytes(&v));
        assert!(e.starts_with("копия не читается: строка ") && !e.contains("S3CRET"), "{at}: {e}");
    }
}
