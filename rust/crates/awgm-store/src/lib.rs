//! Атомарное JSON-хранилище с задачей-владельцем (storage B1–B8, ADR-0010).
//! Правки идут строго по одной через очередь задачи; снимок читается из `watch`
//! без ожидания, поэтому `get` не зависит от жизни задачи.

use serde::{Serialize, de::DeserializeOwned};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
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
    /// Шаги прошли, но поднятое — не состояние модуля: места в файле нет, строка и колонка были бы чужие.
    #[error("{}: подъём со schema {found} до {want}: {msg}", path.display())]
    Upgrade { path: PathBuf, found: u32, want: u32, msg: String },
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
/// Пути нет — состояние живёт только в памяти.
type Job<T> = Box<dyn FnOnce(&Arc<T>, &mut Vec<u8>, Option<&Path>, &watch::Sender<Arc<T>>) + Send>;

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

/// Шаг подъёма схемы: правит корень файла. `schema` ставит [`load_upgrading`]; чего шаг не узнал, то
/// оставляет — откажет разбор состояния.
pub type Step = fn(&mut serde_json::Map<String, serde_json::Value>);

/// Читает файл и запускает задачу-владельца (нужен tokio-рантайм). Файла нет —
/// `T::default()`, файл не создаётся. Любой другой сбой — ошибка, файл не трогаем.
pub fn load<T>(path: PathBuf, schema: u32, warn: Warn) -> Result<StoreHandle<T>, StoreError>
where
    T: Serialize + DeserializeOwned + Default + Clone + Send + Sync + 'static,
{
    open(path, schema, &[], warn)
}

/// [`load`] для файла, схема которого менялась: `steps[n - 1]` поднимает схему n до n + 1, своя схема —
/// `steps.len() + 1`. Поднятое сразу записывается. Записать нельзя — предупреждение, а файл заменит первая
/// правка: из-за полного диска модуль не остаётся без настроек.
pub fn load_upgrading<T>(path: PathBuf, steps: &[Step], warn: Warn) -> Result<StoreHandle<T>, StoreError>
where
    T: Serialize + DeserializeOwned + Default + Clone + Send + Sync + 'static,
{
    open(path, steps.len() as u32 + 1, steps, warn)
}

fn open<T>(path: PathBuf, schema: u32, steps: &[Step], warn: Warn) -> Result<StoreHandle<T>, StoreError>
where
    T: Serialize + DeserializeOwned + Default + Clone + Send + Sync + 'static,
{
    // Файл `.part` не наш: след оборванной записи (его снимет первая правка) или запись другого
    // процесса в эту минуту.
    let (state, upgraded) = match std::fs::read(&path) {
        Ok(bytes) => parse::<T>(&path, &bytes, schema, steps)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (T::default(), false),
        Err(e) => return Err(io_err(&path)(e)),
    };
    let mut bytes = serde_json::to_vec_pretty(&state).map_err(encode_err(&path))?;
    if upgraded
        && let Err(e) = write_atomic(&path, &bytes, warn)
    {
        warn(&format_args!("store: поднятая схема {schema} не записана: {e}"));
        // На диске не это: равные байты первую правку не остановят.
        bytes.clear();
    }
    Ok(spawn(state, bytes, Some(path), warn))
}

/// Без файла: правки меняют только снимок, на диск не попадает ничего.
pub fn in_memory<T: Send + Sync + 'static>(state: T) -> StoreHandle<T> {
    spawn(state, Vec::new(), None, |_| {})
}

fn spawn<T: Send + Sync + 'static>(state: T, mut bytes: Vec<u8>, path: Option<PathBuf>, warn: Warn) -> StoreHandle<T> {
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
                job(&cur, &mut b, p.as_deref(), &tx);
                b
            })
            .await
            {
                bytes = b;
            }
        }
    });
    StoreHandle { jobs, snap, warn }
}

/// Второе — поднято ли: такое состояние ещё не на диске.
fn parse<T: DeserializeOwned>(path: &Path, bytes: &[u8], want: u32, steps: &[Step]) -> Result<(T, bool), StoreError> {
    let parse_err = |e: serde_json::Error| StoreError::Parse {
        path: path.to_owned(),
        line: e.line(),
        column: e.column(),
        msg: without_values(e.to_string()),
    };
    // Map, а не структура-проба: serde принимает массив как struct (visit_seq) и обошёл бы
    // deny_unknown_fields; корень обязан быть объектом.
    let mut root: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(bytes).map_err(parse_err)?;
    let field = root.get("schema");
    let found = field.and_then(|v| v.as_u64()).and_then(|v| u32::try_from(v).ok());
    if found == Some(want) {
        return Ok((serde_json::from_slice(bytes).map_err(parse_err)?, false));
    }
    let ahead = found.and_then(|n| steps.get(n.checked_sub(1)? as usize..)).filter(|s| !s.is_empty());
    let (Some(found), Some(ahead)) = (found, ahead) else {
        let raw = field.filter(|_| found.is_none()).map(|v| v.to_string());
        return Err(StoreError::Schema { path: path.to_owned(), found, raw, want });
    };
    for step in ahead {
        step(&mut root);
    }
    root.insert("schema".to_owned(), want.into());
    let state = T::deserialize(serde_json::Value::Object(root)).map_err(|e| StoreError::Upgrade {
        path: path.to_owned(),
        found,
        want,
        msg: without_values(e.to_string()),
    })?;
    Ok((state, true))
}

/// Текст serde без процитированной строки: отказ идёт в журнал, а в файлах лежат ключи и пароли.
/// Имя неизвестного поля и неизвестное слово перечисления остаются: это не секреты, а что править.
fn without_values(mut msg: String) -> String {
    const BEFORE: &str = "string \"";
    if let (Some(from), Some(to)) = (msg.find(BEFORE), msg.rfind("\", expected"))
        && from + BEFORE.len() <= to
    {
        msg.replace_range(from + BEFORE.len()..to, "…");
    }
    msg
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
    path: Option<&Path>,
    tx: &watch::Sender<Arc<T>>,
    warn: Warn,
    f: impl FnOnce(&mut T) -> Result<(), E>,
) -> Result<Changed, UpdateError<E>> {
    let mut next = (**cur).clone();
    f(&mut next).map_err(UpdateError::Rejected)?;
    let bytes = serde_json::to_vec_pretty(&next).map_err(|e| UpdateError::Io(encode_err(path.unwrap_or(Path::new("память")))(e)))?;
    // Байты, а не PartialEq: у T нет такого требования, а байты — то, что реально лежит на диске.
    if *cur_bytes == bytes {
        return Ok(Changed::Unchanged);
    }
    if let Some(path) = path {
        write_atomic(path, &bytes, warn).map_err(UpdateError::Io)?;
    }
    // Память и watch меняются только после rename: ошибка записи оставляет прежнее состояние.
    tx.send_replace(Arc::new(next));
    *cur_bytes = bytes;
    Ok(Changed::Written)
}

/// Заменить файл целиком: `<путь>.part` с правами 0600 → fsync → rename → fsync каталога. `Err` — прежний файл цел.
/// Блокирующее.
pub fn write_atomic(path: &Path, bytes: &[u8], warn: Warn) -> Result<(), StoreError> {
    let part = part_path(path);
    write_part(&part, bytes, 0o600)?;
    let r = std::fs::rename(&part, path).map_err(io_err(path));
    match &r {
        Ok(()) => sync_dir(path, warn),
        Err(_) => drop(std::fs::remove_file(&part)),
    }
    r
}

/// Новый файл с правами `mode` и fsync; что лежало на его месте, стирается, симлинк — тоже. `Err` — файла нет.
/// Встаёт на место своим `rename` вызвавшего, за ним — `sync_dir`. Блокирующее.
pub fn write_part(part: &Path, bytes: &[u8], mode: u32) -> Result<(), StoreError> {
    match std::fs::remove_file(part) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(part)(e)),
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(part).map_err(io_err(part))?;
    // `mode` у `open` режется umask.
    let r = f.set_permissions(std::fs::Permissions::from_mode(mode)).and_then(|()| f.write_all(bytes)).and_then(|()| f.sync_all());
    r.inspect_err(|_| drop(std::fs::remove_file(part))).map_err(io_err(part))
}

/// fsync каталога, где лежит `path`. Сбой после rename не отменяет правку (Р4): файл уже виден и состояние заменено.
pub fn sync_dir(path: &Path, warn: Warn) {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        warn(&format_args!("store: fsync каталога {}: {e}", dir.display()));
    }
}

#[cfg(test)]
mod tests;
