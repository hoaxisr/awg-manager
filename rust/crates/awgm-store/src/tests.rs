use super::*;
use serde::{Deserialize, Serialize};
use awgm_devkit::TmpDir;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Тестам предупреждения не нужны: сбой fsync каталога без рута не воспроизвести.
fn no_warn(_: &dyn std::fmt::Display) {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Counter {
    schema: u32,
    // default: `[1]` разбирается в Counter как последовательность — так тест корня-массива
    // ловит пробу структурой вместо Map (как было с `CoreData.tunnels`).
    #[serde(default)]
    n: u32,
}
impl Default for Counter {
    fn default() -> Self {
        Self { schema: 1, n: 0 }
    }
}

fn part(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".part");
    s.into()
}
fn ino(p: &Path) -> u64 {
    std::fs::metadata(p).unwrap().ino()
}
fn inc(c: &mut Counter) -> Result<(), ()> {
    c.n += 1;
    Ok(())
}

/// Хранилище над готовым файлом с `n`; третье — inode до правок.
fn seeded(dir: &str, n: u32) -> (TmpDir, PathBuf, u64, StoreHandle<Counter>) {
    let d = TmpDir::new(dir);
    let p = d.join("core.json");
    std::fs::write(&p, format!(r#"{{"schema":1,"n":{n}}}"#)).unwrap();
    let before = ino(&p);
    let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
    (d, p, before, h)
}

#[tokio::test]
async fn storage_b1_write_is_atomic_part_then_rename() {
    let (_d, p, before, h) = seeded("b1", 0);
    assert!(matches!(h.update(inc).await, Ok(Changed::Written)));
    assert!(!part(&p).exists());
    assert_eq!(std::fs::read(&p).unwrap(), serde_json::to_vec_pretty(&*h.get()).unwrap());
    assert_ne!(ino(&p), before);
}

// Мутация: снимать остаток в `load` → его нет сразу после чтения, красный.
#[tokio::test]
async fn storage_b1_stale_part_is_ignored_on_load() {
    let d = TmpDir::new("stale");
    let p = d.join("core.json");
    std::fs::write(&p, br#"{"schema":1,"n":7}"#).unwrap();
    std::fs::write(part(&p), b"garbage{").unwrap();
    let before = ino(&p);
    let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
    assert_eq!(h.get().n, 7);
    assert_eq!(std::fs::read(part(&p)).unwrap(), b"garbage{");
    assert_eq!(ino(&p), before);
    assert!(matches!(h.update(inc).await, Ok(Changed::Written)));
    assert!(!part(&p).exists());
}

#[tokio::test]
async fn storage_b1_failed_write_keeps_memory_and_file() {
    let (_d, p, before, h) = seeded("failw", 0);
    let bytes = std::fs::read(&p).unwrap();
    let snap = h.get();
    std::fs::create_dir_all(part(&p).join("x")).unwrap();
    std::fs::write(part(&p).join("x/f"), b"1").unwrap();
    let r = h.update(inc).await;
    assert!(matches!(r, Err(UpdateError::Io(StoreError::Io { .. }))), "{r:?}");
    assert_eq!(*h.get(), *snap);
    assert_eq!(std::fs::read(&p).unwrap(), bytes);
    assert_eq!(ino(&p), before);
}

#[tokio::test]
async fn storage_b2_unchanged_bytes_not_written() {
    let (_d, p, before, h) = seeded("b2", 5);
    let r = h.update(|c| -> Result<(), ()> { c.n = 5; Ok(()) }).await;
    assert!(matches!(r, Ok(Changed::Unchanged)));
    assert_eq!(ino(&p), before);
}

#[tokio::test]
async fn storage_b3_updates_are_serialized() {
    let d = TmpDir::new("b3");
    let p = d.join("core.json");
    let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
    let tasks: Vec<_> = (0..100)
        .map(|_| {
            let h = h.clone();
            tokio::spawn(async move { h.update(inc).await })
        })
        .collect();
    for t in tasks {
        assert!(t.await.unwrap().is_ok());
    }
    assert_eq!(h.get().n, 100);
    let on_disk: Counter = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    assert_eq!(on_disk.n, 100);
}

#[tokio::test]
async fn storage_b3_mutator_error_writes_nothing() {
    let (_d, p, before, h) = seeded("b3err", 0);
    let r = h.update(|c| { c.n = 9; Err("no") }).await;
    assert!(matches!(r, Err(UpdateError::Rejected("no"))));
    assert_eq!(h.get().n, 0);
    assert_eq!(ino(&p), before);
}

#[tokio::test]
async fn storage_b4_no_change_is_ok_and_not_written() {
    let (_d, p, before, h) = seeded("b4", 0);
    let r = h.update(|_| -> Result<(), ()> { Ok(()) }).await;
    assert!(matches!(r, Ok(Changed::Unchanged)));
    assert_eq!(ino(&p), before);
}

fn dir_listing(p: &Path) -> Vec<String> {
    let mut v: Vec<_> = std::fs::read_dir(p.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn storage_b6_parse_error_has_line_and_column() {
    let d = TmpDir::new("b6p");
    let p = d.join("core.json");
    let body = "{\n  \"schema\": 1,\n  oops\n}";
    std::fs::write(&p, body).unwrap();
    let before = ino(&p);
    let r = load::<Counter>(p.clone(), 1, no_warn);
    assert!(matches!(r, Err(StoreError::Parse { line: 3, column: 3, .. })), "{:?}", r.err());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), body);
    assert_eq!(ino(&p), before);
    assert_eq!(dir_listing(&p), ["core.json"]);
}

#[tokio::test]
async fn storage_b6_non_object_is_error() {
    let d = TmpDir::new("b6arr");
    let p = d.join("core.json");
    std::fs::write(&p, b"[1]").unwrap();
    let before = ino(&p);
    let r = load::<Counter>(p.clone(), 1, no_warn);
    assert!(matches!(r, Err(StoreError::Parse { .. })), "{:?}", r.err());
    assert_eq!(std::fs::read(&p).unwrap(), b"[1]");
    assert_eq!(ino(&p), before);
}

#[tokio::test]
async fn storage_b1_part_removed_after_failed_rename() {
    let d = TmpDir::new("rnfail");
    let p = d.join("core.json");
    let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
    // Цель rename — непустой каталог: запись .part проходит, rename падает.
    std::fs::create_dir_all(p.join("x")).unwrap();
    let r = h.update(inc).await;
    assert!(matches!(r, Err(UpdateError::Io(_))), "{r:?}");
    assert!(!part(&p).exists());
    assert_eq!(h.get().n, 0);
}

/// Отказ `load` на файле с `body`: файл не тронут.
fn refused(dir: &str, body: &[u8]) -> StoreError {
    let d = TmpDir::new(dir);
    let p = d.join("core.json");
    std::fs::write(&p, body).unwrap();
    let e = load::<Counter>(p.clone(), 1, no_warn).err().unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), body);
    e
}

#[tokio::test]
async fn storage_b6_schema_mismatch_is_error_file_untouched() {
    let e = refused("b6s", br#"{"schema": 2}"#);
    assert!(matches!(e, StoreError::Schema { found: Some(2), want: 1, .. }), "{e:?}");
    assert!(e.to_string().ends_with(": schema 2, ожидалась schema 1"), "{e}");
}

#[tokio::test]
async fn storage_b6_schema_missing_is_error_file_untouched() {
    let e = refused("b6m", b"{}");
    assert!(matches!(e, StoreError::Schema { found: None, want: 1, .. }), "{e:?}");
    assert!(e.to_string().ends_with(": нет поля schema, ожидалась schema 1"), "{e}");
}

// Поле есть, но не u32: текст называет значение, а не «нет поля».
#[tokio::test]
async fn storage_b6_schema_wrong_type_names_value() {
    let d = TmpDir::new("b6t");
    let p = d.join("core.json");
    for (body, shown) in [
        (r#"{"schema": "1"}"#, r#""1""#),
        (r#"{"schema": 1.0}"#, "1.0"),
        (r#"{"schema": -1}"#, "-1"),
        (r#"{"schema": 4294967296}"#, "4294967296"),
    ] {
        std::fs::write(&p, body).unwrap();
        let e = load::<Counter>(p.clone(), 1, no_warn).err().unwrap();
        assert!(matches!(e, StoreError::Schema { found: None, want: 1, .. }), "{e:?}");
        let t = e.to_string();
        assert!(t.ends_with(&format!(": schema {shown} — не целое 0…4294967295, ожидалась schema 1")), "{t}");
        assert_eq!(std::fs::read(&p).unwrap(), body.as_bytes());
    }
}

/// Счётчик после двух смен схемы: `count` → `m` (1 → 2), `m` → `n` (2 → 3).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Third {
    schema: u32,
    n: u32,
}
const STEPS: [Step; 2] = [|r| rename(r, "count", "m"), |r| rename(r, "m", "n")];
/// Не со своей схемы шаг портит файл: `from` в нём нет.
fn rename(root: &mut serde_json::Map<String, serde_json::Value>, from: &str, to: &str) {
    let v = root.remove(from).unwrap_or_default();
    root.insert(to.to_owned(), v);
}

// Мутации: шаги не с той схемы; только первый шаг; без записи; запись и у своей схемы → красный.
#[tokio::test]
async fn storage_older_schema_is_upgraded_once() {
    let d = TmpDir::new("up");
    let p = d.join("core.json");
    for body in [r#"{"schema":1,"count":7}"#, r#"{"schema":2,"m":7}"#] {
        std::fs::write(&p, body).unwrap();
        let h = load_upgrading::<Third>(p.clone(), &STEPS, no_warn).unwrap();
        assert_eq!(*h.get(), Third { schema: 3, n: 7 });
        let written = std::fs::read(&p).unwrap();
        assert_eq!(serde_json::from_slice::<Third>(&written).unwrap(), *h.get(), "{body}");
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o600);

        let before = ino(&p);
        let h = load_upgrading::<Third>(p.clone(), &STEPS, no_warn).unwrap();
        assert_eq!((h.get().n, ino(&p)), (7, before));
        assert_eq!(std::fs::read(&p).unwrap(), written);
        assert!(matches!(h.update(|_| Ok::<(), ()>(())).await, Ok(Changed::Unchanged)));
    }
}

// Мутация: записать до разбора → красный.
#[tokio::test]
async fn storage_failed_upgrade_leaves_the_file() {
    let d = TmpDir::new("upbad");
    let p = d.join("core.json");
    for (body, shown) in [
        (r#"{"schema":1,"count":7,"bogus":1}"#, "подъём со schema 1 до 3: unknown field `bogus`"),
        (r#"{"schema":2}"#, "подъём со schema 2 до 3: invalid type: null"),
        (r#"{"schema":0,"n":7}"#, "schema 0, ожидалась schema 3"),
        (r#"{"schema":4,"n":7}"#, "schema 4, ожидалась schema 3"),
    ] {
        std::fs::write(&p, body).unwrap();
        let before = ino(&p);
        let e = load_upgrading::<Third>(p.clone(), &STEPS, no_warn).err().unwrap().to_string();
        assert!(e.contains(shown), "{e}");
        assert_eq!((std::fs::read_to_string(&p).unwrap().as_str(), ino(&p)), (body, before));
        assert_eq!(dir_listing(&p), ["core.json"]);
    }
}

// Мутации: отказ записи — отказ загрузки; байты не сброшены → красный.
#[tokio::test]
async fn storage_unwritten_upgrade_is_written_by_the_next_edit() {
    let d = TmpDir::new("upio");
    let p = d.join("core.json");
    let body = r#"{"schema":2,"m":7}"#;
    std::fs::write(&p, body).unwrap();
    std::fs::create_dir_all(part(&p).join("x")).unwrap();
    let h = load_upgrading::<Third>(p.clone(), &STEPS, no_warn).unwrap();
    assert_eq!(h.get().n, 7);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), body);
    std::fs::remove_dir_all(part(&p)).unwrap();
    assert!(matches!(h.update(|_| Ok::<(), ()>(())).await, Ok(Changed::Written)));
    assert_eq!(serde_json::from_slice::<Third>(&std::fs::read(&p).unwrap()).unwrap(), *h.get());
}

// Мутация: текст serde как есть, в разборе или в подъёме → красный.
#[tokio::test]
async fn storage_refusals_quote_no_value() {
    let d = TmpDir::new("quote");
    let p = d.join("core.json");
    for (schema, field) in [(3, "n"), (1, "count")] {
        std::fs::write(&p, format!(r#"{{"schema":{schema},"{field}":"s3\"cret\", expected"}}"#)).unwrap();
        let e = load_upgrading::<Third>(p.clone(), &STEPS, no_warn).err().unwrap().to_string();
        assert!(e.contains("invalid type: string \"…\", expected u32") && !e.contains("cret"), "{e}");
    }
    assert_eq!(without_values("unknown variant `s3cret`, expected `a` or `b`".into()), "unknown variant `…`, expected `a` or `b`");
}

/// Сериализация отказывает, когда `poison`: ошибка кодирования, а не диска.
#[derive(Debug, Clone, Default, Deserialize)]
struct Poison {
    poison: bool,
}
impl Serialize for Poison {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.poison {
            return Err(serde::ser::Error::custom("poison"));
        }
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("Poison", 2)?;
        st.serialize_field("schema", &1)?;
        st.serialize_field("poison", &false)?;
        st.end()
    }
}

// Мутация: Encode → Io в load или в update → красный.
#[tokio::test]
async fn storage_b1_encode_error_is_not_io() {
    let d = TmpDir::new("enc");
    let p = d.join("core.json");
    std::fs::write(&p, br#"{"schema":1,"poison":true}"#).unwrap();
    let e = load::<Poison>(p.clone(), 1, no_warn).err().unwrap();
    assert!(matches!(&e, StoreError::Encode { msg, .. } if msg.contains("poison")), "{e:?}");
    assert!(e.to_string().contains("кодирование"), "{e}");

    std::fs::remove_file(&p).unwrap();
    let h = load::<Poison>(p.clone(), 1, no_warn).unwrap();
    let r = h.update(|c| -> Result<(), ()> {
        c.poison = true;
        Ok(())
    })
    .await;
    assert!(matches!(&r, Err(UpdateError::Io(StoreError::Encode { .. }))), "{r:?}");
    assert!(!p.exists() && !part(&p).exists(), "файл тронут");
}

#[tokio::test]
async fn storage_b6_unknown_field_is_error_naming_field() {
    let d = TmpDir::new("b6u");
    let p = d.join("core.json");
    let body = br#"{"schema":1,"bogus":true}"#;
    std::fs::write(&p, body).unwrap();
    match load::<Counter>(p.clone(), 1, no_warn) {
        Err(StoreError::Parse { msg, .. }) => assert!(msg.contains("bogus"), "{msg}"),
        other => panic!("{:?}", other.err()),
    }
    assert_eq!(std::fs::read(&p).unwrap(), body);
}

#[tokio::test]
async fn storage_b7_file_mode_0600() {
    let d = TmpDir::new("b7");
    let p = d.join("core.json");
    let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
    h.update(inc).await.unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn storage_b8_unreadable_is_error_not_default() {
    let d = TmpDir::new("b8");
    let p = d.join("core.json");
    std::fs::create_dir(&p).unwrap();
    let r = load::<Counter>(p, 1, no_warn);
    assert!(matches!(r, Err(StoreError::Io { .. })), "{:?}", r.err());
}

#[tokio::test]
async fn storage_missing_file_is_default() {
    let d = TmpDir::new("miss");
    let p = d.join("core.json");
    let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
    assert_eq!(*h.get(), Counter::default());
    assert!(!p.exists());
    let r = h.update(|_| -> Result<(), ()> { Ok(()) }).await;
    assert!(matches!(r, Ok(Changed::Unchanged)));
    assert!(!p.exists());
}

// Мутация: слать в watch и при Unchanged → красный; без mark_unchanged → красный.
#[tokio::test]
async fn store_subscribe_sees_written_snapshot() {
    let d = TmpDir::new("sub");
    let p = d.join("core.json");
    let h = load::<Counter>(p, 1, no_warn).unwrap();
    // Запись до подписки — не новость для подписчика.
    assert_eq!(h.update(inc).await.unwrap(), Changed::Written);
    let mut rx = h.subscribe();
    assert!(!rx.has_changed().unwrap());
    assert_eq!(rx.borrow().n, 1);
    assert_eq!(h.update(inc).await.unwrap(), Changed::Written);
    rx.changed().await.unwrap();
    assert_eq!(rx.borrow_and_update().n, 2);
    let r = h.update(|c| -> Result<(), ()> { c.n = 2; Ok(()) }).await;
    assert_eq!(r.unwrap(), Changed::Unchanged);
    assert!(!rx.has_changed().unwrap());
}

#[test]
fn storage_get_works_after_owner_task_ended() {
    let d = TmpDir::new("ended");
    let p = d.join("core.json");
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let h = rt.block_on(async {
        let h = load::<Counter>(p, 1, no_warn).unwrap();
        h.update(inc).await.unwrap();
        h
    });
    drop(rt);
    assert_eq!(h.get().n, 1);
}

// Состояние без файла правится, но на диске не появляется ничего: пути у него нет. Мутация: правка без снимка →
// красный.
#[tokio::test]
async fn store_in_memory_keeps_edits() {
    let h = in_memory(Counter::default());
    assert!(matches!(h.update(inc).await, Ok(Changed::Written)));
    assert!(matches!(h.update(inc).await, Ok(Changed::Written)));
    assert_eq!(h.get().n, 2);
}
