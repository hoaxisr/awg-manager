//! Атомарное JSON-хранилище с задачей-владельцем (storage B1–B8, ADR-0010).
//! Правки идут строго по одной через очередь задачи; снимок читается из `watch`
//! без ожидания, поэтому `get` не зависит от жизни задачи.

use serde::{Serialize, de::DeserializeOwned};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot, watch};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{}: строка {line}, колонка {column}: {msg}", path.display())]
    Parse { path: PathBuf, line: usize, column: usize, msg: String },
    /// `raw` — значение поля, если оно есть, но не u32 (`"1"`, `1.0`, `-1`): человеку, правящему
    /// файл руками, нужен текст «что не так», а не «нет поля».
    #[error("{}: {}, ожидалась schema {want}", path.display(), schema_text(*found, raw.as_deref()))]
    Schema { path: PathBuf, found: Option<u32>, raw: Option<String>, want: u32 },
    /// Состояние не сериализуется — ошибка программы, а не диска: файл не тронут.
    #[error("{}: кодирование: {msg}", path.display())]
    Encode { path: PathBuf, msg: String },
}

fn schema_text(found: Option<u32>, raw: Option<&str>) -> String {
    match (found, raw) {
        (Some(f), _) => format!("schema {f}"),
        (None, Some(r)) => format!("schema {r} — не целое 0…{}", u32::MAX),
        (None, None) => "нет поля schema".to_owned(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum UpdateError<E> {
    #[error("правка отклонена: {0}")]
    Rejected(E),
    #[error(transparent)]
    Io(StoreError),
    /// Задача-владелец завершена: рантайм останавливается.
    #[error("хранилище закрыто")]
    Closed,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Changed {
    Written,
    Unchanged,
}

/// Работа для задачи-владельца: выполняется в `spawn_blocking` над текущим снимком.
/// `&mut Vec<u8>` — байты текущего состояния: правка сравнивается с ними без повторной сериализации.
type Job<T> = Box<dyn FnOnce(&Arc<T>, &mut Vec<u8>, &Path, &watch::Sender<Arc<T>>) + Send>;

/// Куда сообщить о сбое, не отменяющем правку (fsync каталога): у ядра и модуля журналы свои.
type Warn = fn(&dyn std::fmt::Display);

pub struct StoreHandle<T> {
    jobs: mpsc::UnboundedSender<Job<T>>,
    snap: watch::Receiver<Arc<T>>,
    /// Задан один раз в `load`; job берёт его из `update`, задача-владелец о нём не знает.
    warn: Warn,
}

impl<T> Clone for StoreHandle<T> {
    fn clone(&self) -> Self {
        Self { jobs: self.jobs.clone(), snap: self.snap.clone(), warn: self.warn }
    }
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> StoreError + '_ {
    move |source| StoreError::Io { path: path.to_owned(), source }
}

fn encode_err(path: &Path) -> impl FnOnce(serde_json::Error) -> StoreError + '_ {
    move |e| StoreError::Encode { path: path.to_owned(), msg: e.to_string() }
}

fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    s.into()
}

/// Читает файл и запускает задачу-владельца (нужен tokio-рантайм). Файла нет —
/// `T::default()`, файл не создаётся. Любой другой сбой — ошибка, файл не трогаем.
pub fn load<T>(path: PathBuf, schema: u32, warn: Warn) -> Result<StoreHandle<T>, StoreError>
where
    T: Serialize + DeserializeOwned + Default + Clone + Send + Sync + 'static,
{
    // Недописанный `.part` — след оборванной записи; настоящий файл при этом цел.
    match std::fs::remove_file(part_path(&path)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&part_path(&path))(e)),
    }
    let state = match std::fs::read(&path) {
        Ok(bytes) => parse::<T>(&path, &bytes, schema)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => T::default(),
        Err(e) => return Err(io_err(&path)(e)),
    };
    let mut bytes = serde_json::to_vec_pretty(&state).map_err(encode_err(&path))?;
    let (snap_tx, snap) = watch::channel(Arc::new(state));
    let (jobs, mut rx) = mpsc::unbounded_channel::<Job<T>>();
    tokio::spawn(async move {
        let snap_tx = Arc::new(snap_tx);
        while let Some(job) = rx.recv().await {
            let (cur, p, tx) = (snap_tx.borrow().clone(), path.clone(), snap_tx.clone());
            let mut b = std::mem::take(&mut bytes);
            // Паника мутатора: в debug/тестах роняет только эту правку (вызывающий получит `Closed`);
            // в release `panic = "abort"` завершает процесс. Байты при панике теряются —
            // следующая правка просто не найдёт совпадения и запишется.
            if let Ok(b) = tokio::task::spawn_blocking(move || {
                job(&cur, &mut b, &p, &tx);
                b
            })
            .await
            {
                bytes = b;
            }
        }
    });
    Ok(StoreHandle { jobs, snap, warn })
}

fn parse<T: DeserializeOwned>(path: &Path, bytes: &[u8], want: u32) -> Result<T, StoreError> {
    let parse_err = |e: serde_json::Error| StoreError::Parse {
        path: path.to_owned(),
        line: e.line(),
        column: e.column(),
        msg: e.to_string(),
    };
    // Map, а не структура-проба: serde принимает массив как struct (visit_seq) и обошёл бы
    // deny_unknown_fields; корень обязан быть объектом.
    let probe: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(bytes).map_err(parse_err)?;
    let field = probe.get("schema");
    let found = field.and_then(|v| v.as_u64()).and_then(|v| u32::try_from(v).ok());
    if found != Some(want) {
        let raw = field.filter(|_| found.is_none()).map(|v| v.to_string());
        return Err(StoreError::Schema { path: path.to_owned(), found, raw, want });
    }
    serde_json::from_slice(bytes).map_err(parse_err)
}

impl<T> StoreHandle<T>
where
    T: Serialize + Clone + Send + Sync + 'static,
{
    /// Снимок состояния; не ждёт задачу и не отказывает.
    pub fn get(&self) -> Arc<T> {
        self.snap.borrow().clone()
    }

    /// Поток снимков: новое значение приходит только после записи на диск (`Written`).
    /// Текущий снимок считается уже виденным — `changed()` ждёт следующей записи.
    pub fn subscribe(&self) -> watch::Receiver<Arc<T>> {
        // Свой приёмник `get` версий не отмечает: клон без отметки сразу сообщил бы о старой записи.
        let mut rx = self.snap.clone();
        rx.mark_unchanged();
        rx
    }

    /// Мутатор получает клон. `Err` мутатора — `Rejected`, ничего не меняется.
    /// Равные байты сериализации — `Unchanged`, диск не трогается.
    pub async fn update<E>(
        &self,
        f: impl FnOnce(&mut T) -> Result<(), E> + Send + 'static,
    ) -> Result<Changed, UpdateError<E>>
    where
        E: Send + 'static,
    {
        let (reply, answer) = oneshot::channel();
        let warn = self.warn;
        let job: Job<T> = Box::new(move |cur, bytes_cur, path, tx| {
            let r = apply(cur, bytes_cur, path, tx, warn, f);
            let _ = reply.send(r);
        });
        self.jobs.send(job).map_err(|_| UpdateError::Closed)?;
        answer.await.map_err(|_| UpdateError::Closed)?
    }
}

fn apply<T: Serialize + Clone, E>(
    cur: &Arc<T>,
    cur_bytes: &mut Vec<u8>,
    path: &Path,
    tx: &watch::Sender<Arc<T>>,
    warn: Warn,
    f: impl FnOnce(&mut T) -> Result<(), E>,
) -> Result<Changed, UpdateError<E>> {
    let mut next = (**cur).clone();
    f(&mut next).map_err(UpdateError::Rejected)?;
    let bytes = serde_json::to_vec_pretty(&next).map_err(|e| UpdateError::Io(encode_err(path)(e)))?;
    // Байты, а не PartialEq: у T нет такого требования, а байты — то, что реально лежит на диске.
    if *cur_bytes == bytes {
        return Ok(Changed::Unchanged);
    }
    write_atomic(path, &bytes).map_err(UpdateError::Io)?;
    // Память и watch меняются только после rename: ошибка записи оставляет прежнее состояние.
    tx.send_replace(Arc::new(next));
    *cur_bytes = bytes;
    sync_dir(path, warn);
    Ok(Changed::Written)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let part = part_path(path);
    match std::fs::remove_file(&part) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&part)(e)),
    }
    let r = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&part)
            .map_err(io_err(&part))?;
        f.write_all(bytes).map_err(io_err(&part))?;
        f.sync_all().map_err(io_err(&part))?;
        std::fs::rename(&part, path).map_err(io_err(path))
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// Сбой fsync каталога после rename не отменяет правку (Р4): файл уже виден и состояние заменено.
fn sync_dir(path: &Path, warn: Warn) {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        warn(&format_args!("store: fsync каталога {}: {e}", dir.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};
    use std::ops::Deref;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Временный каталог теста, удаляется при Drop (харнесс ядра сюда не тянется).
    struct TmpDir(PathBuf);

    impl TmpDir {
        fn new(name: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let d = std::env::temp_dir().join(format!(
                "awgm-store-{}-{}-{name}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            TmpDir(d)
        }
    }

    impl Deref for TmpDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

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

    #[tokio::test]
    async fn storage_b1_write_is_atomic_part_then_rename() {
        let d = TmpDir::new("b1");
        let p = d.join("core.json");
        std::fs::write(&p, br#"{"schema":1,"n":0}"#).unwrap();
        let before = ino(&p);
        let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
        assert!(matches!(h.update(inc).await, Ok(Changed::Written)));
        assert!(!part(&p).exists());
        assert_eq!(std::fs::read(&p).unwrap(), serde_json::to_vec_pretty(&*h.get()).unwrap());
        assert_ne!(ino(&p), before);
    }

    #[tokio::test]
    async fn storage_b1_stale_part_is_ignored_on_load() {
        let d = TmpDir::new("stale");
        let p = d.join("core.json");
        std::fs::write(&p, br#"{"schema":1,"n":7}"#).unwrap();
        std::fs::write(part(&p), b"garbage{").unwrap();
        let before = ino(&p);
        let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
        assert_eq!(h.get().n, 7);
        assert!(!part(&p).exists());
        assert_eq!(ino(&p), before);
    }

    #[tokio::test]
    async fn storage_b1_failed_write_keeps_memory_and_file() {
        let d = TmpDir::new("failw");
        let p = d.join("core.json");
        std::fs::write(&p, br#"{"schema":1,"n":0}"#).unwrap();
        let (bytes, before) = (std::fs::read(&p).unwrap(), ino(&p));
        let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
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
        let d = TmpDir::new("b2");
        let p = d.join("core.json");
        std::fs::write(&p, br#"{"schema":1,"n":5}"#).unwrap();
        let before = ino(&p);
        let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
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
        let d = TmpDir::new("b3err");
        let p = d.join("core.json");
        std::fs::write(&p, br#"{"schema":1,"n":0}"#).unwrap();
        let before = ino(&p);
        let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
        let r = h.update(|c| { c.n = 9; Err("no") }).await;
        assert!(matches!(r, Err(UpdateError::Rejected("no"))));
        assert_eq!(h.get().n, 0);
        assert_eq!(ino(&p), before);
    }

    #[tokio::test]
    async fn storage_b4_no_change_is_ok_and_not_written() {
        let d = TmpDir::new("b4");
        let p = d.join("core.json");
        std::fs::write(&p, br#"{"schema":1,"n":0}"#).unwrap();
        let before = ino(&p);
        let h = load::<Counter>(p.clone(), 1, no_warn).unwrap();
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
    async fn storage_b1_stale_part_undeletable_is_io_error() {
        let d = TmpDir::new("partdir");
        let p = d.join("core.json");
        std::fs::create_dir_all(part(&p).join("x")).unwrap();
        let r = load::<Counter>(p, 1, no_warn);
        assert!(matches!(r, Err(StoreError::Io { .. })), "{:?}", r.err());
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

    #[tokio::test]
    async fn storage_b6_schema_mismatch_is_error_file_untouched() {
        let d = TmpDir::new("b6s");
        let p = d.join("core.json");
        std::fs::write(&p, br#"{"schema": 2}"#).unwrap();
        let r = load::<Counter>(p.clone(), 1, no_warn);
        let e = r.err().unwrap();
        assert!(matches!(e, StoreError::Schema { found: Some(2), want: 1, .. }), "{e:?}");
        assert!(e.to_string().ends_with(": schema 2, ожидалась schema 1"), "{e}");
        assert_eq!(std::fs::read(&p).unwrap(), br#"{"schema": 2}"#);
    }

    #[tokio::test]
    async fn storage_b6_schema_missing_is_error_file_untouched() {
        let d = TmpDir::new("b6m");
        let p = d.join("core.json");
        std::fs::write(&p, b"{}").unwrap();
        let r = load::<Counter>(p.clone(), 1, no_warn);
        let e = r.err().unwrap();
        assert!(matches!(e, StoreError::Schema { found: None, want: 1, .. }), "{e:?}");
        assert!(e.to_string().ends_with(": нет поля schema, ожидалась schema 1"), "{e}");
        assert_eq!(std::fs::read(&p).unwrap(), b"{}");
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
}
