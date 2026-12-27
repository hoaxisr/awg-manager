//! Читатель spool: замок `awgm-core`, inotify, ротация, разбор дописанных строк.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::{HOOKS_CAP, Hook, SPOOL_FILE, parse_line};

/// Порог ротации spool: файл ≥ этого размера переименовывается в `ndm-hooks.1`.
const SPOOL_CAP: u64 = 256 << 10;

/// Потолок недописанной строки. Строка хука ≈100 байт; хвост длиннее — порванная запись:
/// выбрасывается до следующего `\n`, иначе буфер рос бы без границы (PORTING §6).
const MAX_PENDING_LINE: usize = 64 << 10;

/// Читатель spool. `stop()` — упорядоченная остановка (дожидается задачи); брошенный без
/// `stop()` читатель (Drop) снимает задачу и так же синхронно сносит каталог spool.
pub struct SpoolReader {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
    /// Отпускается после сноса каталога spool (Drop).
    lock: Arc<SpoolLock>,
}

/// Замок `awgm-core`: пока он жив, `core.json`, каталог модулей, скрипты хуков, токены и spool
/// ведёт один процесс. Берётся до первого чтения и живёт дольше читателя: `cleanup` снимает
/// скрипты и токены уже без канала. Это `flock` на каталоге над spool.
pub struct SpoolLock {
    spool_dir: PathBuf,
    /// Каталог над spool создан здесь — и снимается вместе с замком.
    parent_created: bool,
    lock: File,
}

impl SpoolLock {
    /// Кроме каталога над spool, ничего не создаёт и не открывает; занят — отказ сразу.
    pub fn take(spool_dir: PathBuf) -> io::Result<SpoolLock> {
        let Some(parent) = spool_dir.parent().filter(|p| !p.as_os_str().is_empty()) else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("spool {}: нет каталога над ним", spool_dir.display())));
        };
        let parent_created = std::fs::symlink_metadata(parent).is_err();
        // 0700: в этом же каталоге `core.sock` (MODULES.md §8); замок создаёт его первым.
        let dir = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent);
        let lock = dir.and_then(|()| lock_exclusive(parent)).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", parent.display())))?;
        Ok(SpoolLock { spool_dir, parent_created, lock })
    }

    pub fn spool_dir(&self) -> &Path {
        &self.spool_dir
    }
}

impl Drop for SpoolLock {
    fn drop(&mut self) {
        // Каталог над spool (`/var/run/awgm-core`) снимается, только если создан здесь: иначе он
        // оставался бы пустым после каждой остановки. Существовавший до старта — не наш.
        // `remove_dir` снимает только пустой — чужое содержимое оставляет вместе с каталогом;
        // выше одного уровня не поднимаемся.
        if self.parent_created
            && let Some(parent) = self.spool_dir.parent()
            && let Err(e) = std::fs::remove_dir(parent)
            && !matches!(e.kind(), io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound)
        {
            crate::log::warn(format_args!("хуки ndm: удаление {}: {e}", parent.display()));
        }
        // Замок снимается явно, а не закрытием: flock — на открытом файле, а дочерний процесс,
        // порождённый в это время (ndmc), держит копию дескриптора до exec, и close не отпустил
        // бы замок — перезапуск сразу после stop получил бы «занят». LOCK_UN отпускает для всех.
        // SAFETY: fd открыт и принадлежит `self.lock`; flock не принимает указателей.
        unsafe { libc::flock(self.lock.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Запускает читателя spool: создаёт каталог (признак «ядро читает» для скрипта) и файл,
/// встаёт в конец файла — пропущенное до старта покрывает полный список интерфейсов.
/// Spool — у одного читателя: второй (`ndms watch` рядом с `serve`) отказывает на замке, иначе его
/// остановка снесла бы каталог работающего.
pub fn spawn_reader(lock: Arc<SpoolLock>) -> io::Result<(SpoolReader, mpsc::Receiver<Hook>)> {
    spawn_reader_with(lock, SPOOL_CAP)
}

fn spawn_reader_with(lock: Arc<SpoolLock>, cap: u64) -> io::Result<(SpoolReader, mpsc::Receiver<Hook>)> {
    let spool_dir = lock.spool_dir.clone();
    match std::fs::DirBuilder::new().mode(0o755).create(&spool_dir) {
        // Остался после SIGKILL прежнего читателя: замок отпущен вместе с процессом.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        r => r?,
    }
    let path = spool_dir.join(SPOOL_FILE);
    let mut f = open_spool(&path)?;
    let pos = f.seek(SeekFrom::End(0))?;
    // Каталог, а не файл: после ротации запись в `.1` и новый файл — события того же watch.
    // IN_DELETE и IN_DELETE_SELF — чтобы снос каталога снаружи разбудил читателя: удаление
    // файла внутри будит, читатель отпускает удалённый файл (см. `drain`), после чего ядро
    // доставляет IN_DELETE_SELF (пока файл внутри открыт, удаление каталога отложено).
    let fd = inotify_watch(&spool_dir, libc::IN_MODIFY | libc::IN_CREATE | libc::IN_DELETE | libc::IN_DELETE_SELF)?;
    // SAFETY: fd — открытый OwnedFd, переданный AsyncFd во владение: он не закрывается и не
    // подменяется, пока жив AsyncFd, а `as_raw_fd` у OwnedFd всегда возвращает один и тот же fd.
    let ino = unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }?;
    let (tx, rx) = mpsc::channel(HOOKS_CAP);
    let (stop, stopped) = oneshot::channel();
    let mut r = Reader { dir: spool_dir, path, cap, cur: Some(SpoolFile::new(f, pos)), prev: None, rotate_warned: false, tx };
    let task = tokio::spawn(async move {
        tokio::select! {
            _ = stopped => {}
            _ = r.run(ino) => {}
        }
    });
    Ok((SpoolReader { stop: Some(stop), task: Some(task), lock }, rx))
}

/// `flock(LOCK_EX|LOCK_NB)` на каталоге над spool. Замок на нём, а не на самом spool:
/// открытый дескриптор каталога откладывает IN_DELETE_SELF до своего закрытия (проверено
/// inotifywait), и снос spool снаружи не дошёл бы до читателя. Упавший процесс отпускает
/// замок сам — оставшийся после SIGKILL каталог перезапуску не мешает.
fn lock_exclusive(dir: &Path) -> io::Result<File> {
    let f = File::open(dir)?;
    // SAFETY: fd открыт и принадлежит `f` на время вызова; flock не принимает указателей.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::WouldBlock {
            return Err(io::Error::new(e.kind(), "занят другим процессом awgm-core: ядром, `cleanup` или `ndms watch`"));
        }
        return Err(e);
    }
    locked_at(f, dir)
}

/// Сверка после flock: замок на иноде, который ещё лежит по пути. Каталог, снесённый и
/// созданный заново между open и flock (третий процесс), дал бы замок на мёртвом иноде —
/// и два читателя одного spool рядом.
fn locked_at(f: File, dir: &Path) -> io::Result<File> {
    let (held, at) = (f.metadata()?, std::fs::metadata(dir)?);
    if (held.dev(), held.ino()) != (at.dev(), at.ino()) {
        return Err(io::Error::other("каталог заменён во время захвата"));
    }
    Ok(f)
}

impl SpoolReader {
    /// Останавливает чтение и сносит каталог spool: скрипт пишет, только пока каталог есть,
    /// так что остановленное ядро строк не копит.
    /// Каталог сносит Drop в конце.
    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take()
            && let Err(e) = task.await
        {
            crate::log::error(format_args!("хуки ndm: задача чтения: {e}"));
        }
    }
}

impl Drop for SpoolReader {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        let dir = self.lock.spool_dir();
        if let Err(e) = std::fs::remove_dir_all(dir) {
            crate::log::warn(format_args!("хуки ndm: удаление {}: {e}", dir.display()));
        }
    }
}

/// Файл spool только на чтение, создаётся при отсутствии. `OpenOptions::create` требует
/// права записи, поэтому `O_CREAT` — флагом: читателю дескриптор на запись не нужен.
fn open_spool(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new().read(true).custom_flags(libc::O_CREAT).mode(0o644).open(path)
}

/// Безопасная обёртка над inotify: дескриптор неблокирующий (для `AsyncFd`) с watch на `dir`.
fn inotify_watch(dir: &Path, mask: u32) -> io::Result<OwnedFd> {
    let cdir = CString::new(dir.as_os_str().as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    // SAFETY: inotify_init1 не принимает указателей; флаги — константы libc.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd только что получен от ядра, открыт и больше нигде не принадлежит — OwnedFd
    // становится единственным владельцем и закроет его ровно один раз.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: fd открыт (живёт в OwnedFd до конца функции), cdir — строка с завершающим NUL,
    // живая на время вызова; ядро её только читает.
    if unsafe { libc::inotify_add_watch(fd.as_raw_fd(), cdir.as_ptr(), mask) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

struct SpoolFile {
    f: File,
    pos: u64,
    /// Хвост без `\n` — дочитается на следующем событии.
    buf: Vec<u8>,
    /// Хвост превысил MAX_PENDING_LINE — пропускать до `\n`.
    skip: bool,
}

impl SpoolFile {
    fn new(f: File, pos: u64) -> Self {
        Self { f, pos, buf: Vec::new(), skip: false }
    }
}

struct Reader {
    dir: PathBuf,
    path: PathBuf,
    cap: u64,
    cur: Option<SpoolFile>,
    /// `ndm-hooks.1` после ротации: писатель, открывший файл до rename, пишет туда —
    /// дескриптор держится и дочитывается до следующей ротации.
    prev: Option<SpoolFile>,
    /// Отказ ротации уже в журнале: ротация пробуется на каждом событии, пока файл больше cap.
    rotate_warned: bool,
    tx: mpsc::Sender<Hook>,
}

impl Reader {
    async fn run(&mut self, ino: AsyncFd<OwnedFd>) {
        // Строка, дописанная между seek и add_watch, события не дала.
        if self.drain().await.is_err() {
            return;
        }
        let mut evbuf = [0u8; 4096];
        loop {
            let mut guard = match ino.readable().await {
                Ok(g) => g,
                Err(e) => {
                    crate::log::error(format_args!("хуки ndm: inotify: {e}"));
                    return;
                }
            };
            // SAFETY: fd открыт (им владеет `ino`), evbuf — записываемый буфер указанной длины.
            let r = guard.try_io(|fd| match unsafe { libc::read(fd.as_raw_fd(), evbuf.as_mut_ptr().cast(), evbuf.len()) } {
                n if n < 0 => Err(io::Error::last_os_error()),
                // Ветка выше отсекла отрицательные: приведение без потерь.
                n => Ok(n as usize),
            });
            match r {
                Err(_would_block) => continue,
                Ok(Err(e)) => {
                    crate::log::error(format_args!("хуки ndm: чтение inotify: {e}"));
                    return;
                }
                // Из событий смотрится только маска сноса каталога: каталог наш, в нём только
                // spool и `.1`, так что любое другое событие значит «дочитать файлы».
                Ok(Ok(n)) => {
                    // Каталог снесли снаружи (IN_DELETE_SELF, за ним IN_IGNORED): watch снят,
                    // событий больше не будет — задача кончается, канал закрывается, потребитель
                    // это видит. По событию, а не по `exists()`: каталог, созданный заново до
                    // пробуждения, — другой инод, и watch на него не стоит.
                    if dir_removed(&evbuf[..n]) {
                        crate::log::error(format_args!("хуки ndm: каталог spool {} исчез — чтение остановлено", self.dir.display()));
                        return;
                    }
                    if self.drain().await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    /// Дочитывает прежний файл, потом текущий; текущий, доросший до cap, ротирует.
    /// `Err` — потребитель ушёл, читать незачем.
    ///
    /// Удалённый (nlink 0) и дочитанный файл закрывается: открытый дескриптор держал бы
    /// каталог, и снос каталога снаружи не дошёл бы до нас событием IN_DELETE_SELF.
    /// Без файла читатель ждёт: скрипт создаст его сам (`>>`, событие IN_CREATE).
    async fn drain(&mut self) -> Result<(), ()> {
        if let Some(sf) = &mut self.prev {
            drain_file(sf, &self.tx).await?;
            if unlinked(sf) {
                self.prev = None;
            }
        }
        // Текущий удалён — ещё один проход: удаление, создание нового файла и запись в него
        // могли прийти одной пачкой событий, и строка ждала бы следующего хука. Один проход,
        // не цикл: второе удаление подряд принесёт своё событие.
        if self.drain_cur().await? {
            self.drain_cur().await?;
        }
        Ok(())
    }

    /// Дочитывает текущий файл (открывая его, если закрыт). `Ok(true)` — файл оказался
    /// удалённым и закрыт.
    async fn drain_cur(&mut self) -> Result<bool, ()> {
        if self.cur.is_none() {
            match File::open(&self.path) {
                Ok(f) => self.cur = Some(SpoolFile::new(f, 0)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => {
                    crate::log::warn(format_args!("хуки ndm: открытие {}: {e}", self.path.display()));
                    return Ok(false);
                }
            }
        }
        let Some(sf) = &mut self.cur else { return Ok(false) };
        drain_file(sf, &self.tx).await?;
        if unlinked(sf) {
            self.cur = None;
            return Ok(true);
        }
        if sf.pos >= self.cap {
            // Отказ уже в журнале (если впервые) — читаем текущий дальше.
            let _ = self.rotate();
        }
        Ok(false)
    }

    /// rename в `.1`, не truncate: строка, пришедшая между проверкой размера и усечением,
    /// пропала бы; писатель на старом дескрипторе дописывает в `.1`, который дочитывается.
    /// `true` — отказ напечатан в журнал (один раз на серию отказов; тест считает строки).
    fn rotate(&mut self) -> bool {
        let mut old = self.path.as_os_str().to_owned();
        old.push(".1");
        if let Err(e) = std::fs::rename(&self.path, &old) {
            // Читаем текущий дальше: он лишь растёт сверх cap.
            if self.rotate_warned {
                return false;
            }
            crate::log::warn(format_args!("хуки ndm: ротация {}: {e}", self.path.display()));
            self.rotate_warned = true;
            return true;
        }
        self.rotate_warned = false;
        if let Some(prev) = &self.prev
            && !prev.buf.is_empty()
        {
            crate::log::warn(format_args!("хуки ndm: выброшена недописанная строка ({} байт) прежнего {}.1", prev.buf.len(), self.path.display()));
        }
        self.prev = self.cur.take();
        // Не открылся — откроется на следующем событии; скрипт создаст файл сам (`>>`).
        match open_spool(&self.path) {
            Ok(f) => self.cur = Some(SpoolFile::new(f, 0)),
            Err(e) => crate::log::warn(format_args!("хуки ndm: открытие {}: {e}", self.path.display())),
        }
        false
    }
}

/// В пачке событий inotify есть снос самого каталога watch. Переполнение очереди
/// (IN_Q_OVERFLOW) могло бы потерять это событие, но на каталоге из двух файлов, который
/// читатель дочитывает на каждом пробуждении, очередь в 16384 события не набирается.
fn dir_removed(buf: &[u8]) -> bool {
    const HEAD: usize = std::mem::size_of::<libc::inotify_event>();
    let u32_at = |i: usize| u32::from_ne_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
    let mut i = 0;
    // Раскладка inotify_event: wd i32, mask u32, cookie u32, len u32, затем имя длины len.
    while i + HEAD <= buf.len() {
        if u32_at(i + 4) & (libc::IN_DELETE_SELF | libc::IN_IGNORED) != 0 {
            return true;
        }
        i += HEAD + u32_at(i + 12) as usize;
    }
    false
}

fn unlinked(sf: &SpoolFile) -> bool {
    sf.f.metadata().is_ok_and(|m| m.nlink() == 0)
}

/// Файл на tmpfs читается малыми кусками прямо в задаче: это не флеш, ждать нечего.
async fn drain_file(sf: &mut SpoolFile, tx: &mpsc::Sender<Hook>) -> Result<(), ()> {
    let mut chunk = [0u8; 4096];
    loop {
        let n = match sf.f.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) => {
                crate::log::warn(format_args!("хуки ndm: чтение spool: {e}"));
                return Ok(());
            }
        };
        sf.pos += n as u64;
        sf.buf.extend_from_slice(&chunk[..n]);
        for h in take_lines(sf) {
            tx.send(h).await.map_err(|_| ())?;
        }
    }
}

/// Забирает из буфера все целые строки; хвост без `\n` остаётся (не длиннее MAX_PENDING_LINE).
fn take_lines(sf: &mut SpoolFile) -> Vec<Hook> {
    let mut out = Vec::new();
    let mut start = 0;
    while let Some(i) = sf.buf[start..].iter().position(|&b| b == b'\n') {
        let line = &sf.buf[start..start + i];
        start += i + 1;
        if std::mem::take(&mut sf.skip) {
            continue; // конец порванной записи, начало которой уже выброшено
        }
        if line.len() > MAX_PENDING_LINE {
            crate::log::warn(format_args!("хуки ndm: выброшена строка длиннее {MAX_PENDING_LINE} байт"));
            continue;
        }
        if line.is_empty() {
            continue;
        }
        match std::str::from_utf8(line).ok().and_then(parse_line) {
            Some(h) => out.push(h),
            None => crate::log::warn(format_args!("хуки ndm: негодная строка {:?}", String::from_utf8_lossy(line))),
        }
    }
    sf.buf.drain(..start);
    if sf.buf.len() > MAX_PENDING_LINE {
        crate::log::warn(format_args!("хуки ndm: выброшена недописанная строка длиннее {MAX_PENDING_LINE} байт"));
        sf.buf.clear();
        sf.skip = true;
    } else if sf.skip {
        sf.buf.clear();
    }
    out
}

#[cfg(test)]
mod tests;
