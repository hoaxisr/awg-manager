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
    #[error("{}: {}, ожидалась schema {want}", path.display(), found.map_or("нет поля schema".to_owned(), |f| format!("schema {f}")))]
    Schema { path: PathBuf, found: Option<u32>, want: u32 },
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

pub struct StoreHandle<T> {
    jobs: mpsc::UnboundedSender<Job<T>>,
    snap: watch::Receiver<Arc<T>>,
}

impl<T> Clone for StoreHandle<T> {
    fn clone(&self) -> Self {
        Self { jobs: self.jobs.clone(), snap: self.snap.clone() }
    }
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> StoreError + '_ {
    move |source| StoreError::Io { path: path.to_owned(), source }
}

fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    s.into()
}

/// Читает файл и запускает задачу-владельца (нужен tokio-рантайм). Файла нет —
/// `T::default()`, файл не создаётся. Любой другой сбой — ошибка, файл не трогаем.
pub fn load<T>(path: PathBuf, schema: u32) -> Result<StoreHandle<T>, StoreError>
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
    let mut bytes = serde_json::to_vec_pretty(&state)
        .map_err(|e| StoreError::Io { path: path.clone(), source: e.into() })?;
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
    Ok(StoreHandle { jobs, snap })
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
    let found = probe.get("schema").and_then(|v| v.as_u64()).and_then(|v| u32::try_from(v).ok());
    if found != Some(want) {
        return Err(StoreError::Schema { path: path.to_owned(), found, want });
    }
    serde_json::from_slice(bytes).map_err(parse_err)
}

impl<T> StoreHandle<T>
where
    T: Serialize + Clone + Send + Sync + 'static,
{
    /// Снимок состояния; не ждёт задачу и не отказывает.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребители core.json — P3/P4"))]
    pub fn get(&self) -> Arc<T> {
        self.snap.borrow().clone()
    }

    /// Мутатор получает клон. `Err` мутатора — `Rejected`, ничего не меняется.
    /// Равные байты сериализации — `Unchanged`, диск не трогается.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребители core.json — P3/P4"))]
    pub async fn update<E>(
        &self,
        f: impl FnOnce(&mut T) -> Result<(), E> + Send + 'static,
    ) -> Result<Changed, UpdateError<E>>
    where
        E: Send + 'static,
    {
        let (reply, answer) = oneshot::channel();
        let job: Job<T> = Box::new(move |cur, bytes_cur, path, tx| {
            let r = apply(cur, bytes_cur, path, tx, f);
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
    f: impl FnOnce(&mut T) -> Result<(), E>,
) -> Result<Changed, UpdateError<E>> {
    let mut next = (**cur).clone();
    f(&mut next).map_err(UpdateError::Rejected)?;
    let bytes = serde_json::to_vec_pretty(&next).map_err(|e| {
        UpdateError::Io(StoreError::Io { path: path.to_owned(), source: e.into() })
    })?;
    // Байты, а не PartialEq: у T нет такого требования, а байты — то, что реально лежит на диске.
    if *cur_bytes == bytes {
        return Ok(Changed::Unchanged);
    }
    write_atomic(path, &bytes).map_err(UpdateError::Io)?;
    // Память и watch меняются только после rename: ошибка записи оставляет прежнее состояние.
    tx.send_replace(Arc::new(next));
    *cur_bytes = bytes;
    sync_dir(path);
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
fn sync_dir(path: &Path) {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        crate::log::warn(format_args!("store: fsync каталога {}: {e}", dir.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{CORE_SCHEMA, CoreData};
    use crate::testutil::TmpDir;
    use serde::{Deserialize, Serialize};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Counter {
        schema: u32,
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
        let h = load::<Counter>(p.clone(), 1).unwrap();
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
        let h = load::<Counter>(p.clone(), 1).unwrap();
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
        let h = load::<Counter>(p.clone(), 1).unwrap();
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
        let h = load::<Counter>(p.clone(), 1).unwrap();
        let r = h.update(|c| -> Result<(), ()> { c.n = 5; Ok(()) }).await;
        assert!(matches!(r, Ok(Changed::Unchanged)));
        assert_eq!(ino(&p), before);
    }

    #[tokio::test]
    async fn storage_b3_updates_are_serialized() {
        let d = TmpDir::new("b3");
        let p = d.join("core.json");
        let h = load::<Counter>(p.clone(), 1).unwrap();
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
        let h = load::<Counter>(p.clone(), 1).unwrap();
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
        let h = load::<Counter>(p.clone(), 1).unwrap();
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
        let r = load::<Counter>(p.clone(), 1);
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
        let r = load::<CoreData>(p.clone(), CORE_SCHEMA);
        assert!(matches!(r, Err(StoreError::Parse { .. })), "{:?}", r.err());
        assert_eq!(std::fs::read(&p).unwrap(), b"[1]");
        assert_eq!(ino(&p), before);
    }

    #[tokio::test]
    async fn storage_b1_stale_part_undeletable_is_io_error() {
        let d = TmpDir::new("partdir");
        let p = d.join("core.json");
        std::fs::create_dir_all(part(&p).join("x")).unwrap();
        let r = load::<Counter>(p, 1);
        assert!(matches!(r, Err(StoreError::Io { .. })), "{:?}", r.err());
    }

    #[tokio::test]
    async fn storage_b1_part_removed_after_failed_rename() {
        let d = TmpDir::new("rnfail");
        let p = d.join("core.json");
        let h = load::<Counter>(p.clone(), 1).unwrap();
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
        let r = load::<Counter>(p.clone(), 1);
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
        let r = load::<Counter>(p.clone(), 1);
        let e = r.err().unwrap();
        assert!(matches!(e, StoreError::Schema { found: None, want: 1, .. }), "{e:?}");
        assert!(e.to_string().ends_with(": нет поля schema, ожидалась schema 1"), "{e}");
        assert_eq!(std::fs::read(&p).unwrap(), b"{}");
    }

    #[tokio::test]
    async fn storage_b6_unknown_field_is_error_naming_field() {
        let d = TmpDir::new("b6u");
        let p = d.join("core.json");
        let body = br#"{"schema":1,"bogus":true}"#;
        std::fs::write(&p, body).unwrap();
        match load::<CoreData>(p.clone(), CORE_SCHEMA) {
            Err(StoreError::Parse { msg, .. }) => assert!(msg.contains("bogus"), "{msg}"),
            other => panic!("{:?}", other.err()),
        }
        assert_eq!(std::fs::read(&p).unwrap(), body);
    }

    #[tokio::test]
    async fn storage_b7_file_mode_0600() {
        let d = TmpDir::new("b7");
        let p = d.join("core.json");
        let h = load::<Counter>(p.clone(), 1).unwrap();
        h.update(inc).await.unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o600);
    }

    #[tokio::test]
    async fn storage_b8_unreadable_is_error_not_default() {
        let d = TmpDir::new("b8");
        let p = d.join("core.json");
        std::fs::create_dir(&p).unwrap();
        let r = load::<Counter>(p, 1);
        assert!(matches!(r, Err(StoreError::Io { .. })), "{:?}", r.err());
    }

    #[tokio::test]
    async fn storage_missing_file_is_default() {
        let d = TmpDir::new("miss");
        let p = d.join("core.json");
        let h = load::<Counter>(p.clone(), 1).unwrap();
        assert_eq!(*h.get(), Counter::default());
        assert!(!p.exists());
        let r = h.update(|_| -> Result<(), ()> { Ok(()) }).await;
        assert!(matches!(r, Ok(Changed::Unchanged)));
        assert!(!p.exists());
    }

    #[test]
    fn storage_get_works_after_owner_task_ended() {
        let d = TmpDir::new("ended");
        let p = d.join("core.json");
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let h = rt.block_on(async {
            let h = load::<Counter>(p, 1).unwrap();
            h.update(inc).await.unwrap();
            h
        });
        drop(rt);
        assert_eq!(h.get().n, 1);
    }
}
