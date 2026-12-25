//! Хуки NDMS (rci B13): скрипт `50-awgm-core.sh` в `/opt/etc/ndm/*.d/` дописывает по строке
//! на событие в spool на tmpfs, ядро читает файл через inotify. Каталоги и файлы Go 2.x
//! (`50-awg-manager.sh`, `/var/run/awg-manager/`) не читаются и не трогаются.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

pub const SPOOL_FILE: &str = "ndm-hooks";
pub const SCRIPT_NAME: &str = "50-awgm-core.sh";
pub const NDM_DIR: &str = "/opt/etc/ndm";

/// Имена — как каталоги хуков NDMS (`ifcreated.d` …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    IfCreated,
    IfDestroyed,
    IfLayerChanged,
    IfIpChanged,
    /// Роутер сверил часы по NTP. Не об интерфейсе: остальные поля `Hook` пусты.
    Time,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub kind: HookKind,
    pub id: String,
    pub system_name: String,
    pub layer: String,
    pub level: String,
    pub address: String,
}

/// Каталоги хуков, в которые ставится скрипт; имя каталога без `.d` — `type=` строки.
const HOOK_DIRS: [&str; 5] = ["ifcreated.d", "ifdestroyed.d", "iflayerchanged.d", "ifipchanged.d", "time.d"];

const SCRIPT_TEMPLATE: &str = include_str!("hook-script.sh");

/// Порог ротации spool: файл ≥ этого размера переименовывается в `ndm-hooks.1`.
const SPOOL_CAP: u64 = 256 << 10;

/// Потолок недописанной строки. Строка хука ≈100 байт; хвост длиннее — порванная запись:
/// выбрасывается до следующего `\n`, иначе буфер рос бы без границы (PORTING §6).
const MAX_PENDING_LINE: usize = 64 << 10;

/// Ёмкость канала к потребителю (у читателя и у приёмника фасада, Р23): при медленном
/// потребителе читатель ждёт, строки лежат в файле.
pub const HOOKS_CAP: usize = 64;

/// Строка spool: пары через `&`, ключ до первого `=`. Значения сырые, без percent-декодирования:
/// скрипт пишет их как есть, а `%` в IPv6 с зоной (`fe80::1%br0`) декодер отверг бы или исказил.
/// `t=` (аптайм в момент хука) — диагностика, не разбирается.
/// Повтор ключа — побеждает первое значение (как `url.Values.Get` в Go 2.x).
pub fn parse_line(line: &str) -> Option<Hook> {
    let [mut kind, mut id, mut system_name, mut layer, mut level, mut address] = [None::<&str>; 6];
    for kv in line.split('&') {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let slot = match k {
            "type" => &mut kind,
            "id" => &mut id,
            "system_name" => &mut system_name,
            "layer" => &mut layer,
            "level" => &mut level,
            "address" => &mut address,
            _ => continue,
        };
        slot.get_or_insert(v);
    }
    let kind = match kind.unwrap_or_default() {
        "ifcreated" => HookKind::IfCreated,
        "ifdestroyed" => HookKind::IfDestroyed,
        "iflayerchanged" => HookKind::IfLayerChanged,
        "ifipchanged" => HookKind::IfIpChanged,
        "time" => HookKind::Time,
        _ => return None,
    };
    Some(Hook {
        kind,
        id: id.unwrap_or_default().into(),
        system_name: system_name.unwrap_or_default().into(),
        layer: layer.unwrap_or_default().into(),
        level: level.unwrap_or_default().into(),
        address: address.unwrap_or_default().into(),
    })
}

/// Путь подставляется в шаблон как есть, без кавычек (шаблон дословный): допускаются только
/// `[A-Za-z0-9/._-]` — пробел или метасимвол shell сломал бы `>>` или стал бы командой.
pub fn render_script(spool_file: &Path) -> io::Result<String> {
    let p = spool_file.as_os_str().as_bytes();
    if p.is_empty() || !p.iter().all(|&b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("путь spool {:?}: допустимы только [A-Za-z0-9/._-]", spool_file),
        ));
    }
    // Проверено выше: путь — ASCII.
    Ok(SCRIPT_TEMPLATE.replace("@SPOOL@", &spool_file.to_string_lossy()))
}

/// Ставит `50-awgm-core.sh` во все каталоги хуков. Совпавшее содержимое не переписывается
/// (флеш), только права; иначе `.part` → fsync → rename. Чужие файлы каталогов не трогаются.
/// Все каталоги пробуются; наружу — первая ошибка.
pub fn install(ndm_dir: &Path, spool_file: &Path) -> io::Result<()> {
    let body = render_script(spool_file)?;
    let mut first = None;
    for d in HOOK_DIRS {
        let path = ndm_dir.join(d).join(SCRIPT_NAME);
        if let Err(e) = install_one(&path, body.as_bytes()) {
            crate::log::error(format_args!("хуки ndm: установка {}: {e}", path.display()));
            first.get_or_insert(io::Error::new(e.kind(), format!("{}: {e}", path.display())));
        }
    }
    first.map_or(Ok(()), Err)
}

fn install_one(path: &Path, body: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::DirBuilder::new().recursive(true).mode(0o755).create(dir)?;
    let exec = std::fs::Permissions::from_mode(0o755);
    match std::fs::read(path) {
        // Права трогаются, только если сбиты: chmod пишет ctime в инод на флеше на каждом старте.
        Ok(cur) if cur == body => {
            if std::fs::metadata(path)?.permissions().mode() & 0o7777 == 0o755 {
                return Ok(());
            }
            return std::fs::set_permissions(path, exec);
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let r = (|| {
        let _ = std::fs::remove_file(&part);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o755).open(&part)?;
        f.write_all(body)?;
        // mode при open режется umask — права ставятся явно.
        f.set_permissions(exec)?;
        f.sync_all()?;
        std::fs::rename(&part, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
        return r;
    }
    // Сбой fsync каталога после rename не отменяет установку (Р4): скрипт уже на месте.
    if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        crate::log::warn(format_args!("хуки ndm: fsync каталога {}: {e}", dir.display()));
    }
    Ok(())
}

/// Снимает `50-awgm-core.sh` из всех каталогов хуков (удаление пакета); нет файла — успех. Все
/// каталоги пробуются; наружу — первая ошибка.
pub fn remove(ndm_dir: &Path) -> io::Result<()> {
    let mut first = None;
    for d in HOOK_DIRS {
        let path = ndm_dir.join(d).join(SCRIPT_NAME);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != io::ErrorKind::NotFound
        {
            first.get_or_insert(io::Error::new(e.kind(), format!("{}: {e}", path.display())));
        }
    }
    first.map_or(Ok(()), Err)
}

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

pub fn spawn_reader_with(lock: Arc<SpoolLock>, cap: u64) -> io::Result<(SpoolReader, mpsc::Receiver<Hook>)> {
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
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use std::io::Write;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::time::Duration;

    /// Читатель со своим замком.
    fn spawn_reader(d: PathBuf) -> io::Result<(SpoolReader, mpsc::Receiver<Hook>)> {
        spawn_reader_with(d, SPOOL_CAP)
    }
    fn spawn_reader_with(d: PathBuf, cap: u64) -> io::Result<(SpoolReader, mpsc::Receiver<Hook>)> {
        super::spawn_reader_with(Arc::new(SpoolLock::take(d)?), cap)
    }

    // Причина без пути не говорит, что чинить. Мутация: без `map_err` в `take` → пути нет, красный.
    #[test]
    fn spool_lock_error_names_path() {
        let t = TmpDir::new("lock-path");
        std::fs::write(t.join("run"), "x").unwrap();
        for d in ["run", "run/awgm-core"] {
            let e = SpoolLock::take(t.join(d).join("spool")).map(drop).unwrap_err();
            assert!(e.to_string().starts_with(&format!("{}: ", t.join(d).display())), "{e}");
        }
    }

    fn ino(p: &Path) -> u64 {
        std::fs::metadata(p).unwrap().ino()
    }
    fn append(p: &Path, s: &str) {
        let mut f = std::fs::OpenOptions::new().append(true).create(true).open(p).unwrap();
        f.write_all(s.as_bytes()).unwrap();
    }
    async fn recv(rx: &mut mpsc::Receiver<Hook>) -> Hook {
        tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.expect("нет Hook за 2 с").expect("канал закрыт")
    }
    /// Ничего не пришло за 200 мс реального времени (inotify — настоящий, время не подменяем).
    async fn silent(rx: &mut mpsc::Receiver<Hook>) {
        if let Ok(h) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            panic!("лишний Hook: {h:?}");
        }
    }
    fn line(id: &str) -> String {
        format!("type=iflayerchanged&id={id}&system_name=nwg0&layer=conf&level=running&address=&t=12.5\n")
    }

    // Отказ в одном каталоге остальные не держит. Мутации: остановиться на первом отказе → скрипт
    // остался; `NotFound` — отказ → `Err` на чистом роутере, красный.
    #[test]
    fn remove_takes_all_scripts_and_only_them() {
        let t = TmpDir::new("rmhooks");
        remove(&t).unwrap();
        install(&t, &t.join("events")).unwrap();
        let other = t.join(HOOK_DIRS[0]).join("50-awgm-hello-x.sh");
        std::fs::write(&other, "x").unwrap();
        // Не снять: на месте файла каталог.
        let stuck = t.join(HOOK_DIRS[0]).join(SCRIPT_NAME);
        std::fs::remove_file(&stuck).unwrap();
        std::fs::create_dir(&stuck).unwrap();
        let e = remove(&t).unwrap_err();
        assert!(e.to_string().starts_with(stuck.to_str().unwrap()), "{e}");
        assert!(HOOK_DIRS[1..].iter().all(|d| !t.join(d).join(SCRIPT_NAME).exists()) && other.exists());
        std::fs::remove_dir(&stuck).unwrap();
        remove(&t).unwrap();
    }

    #[test]
    fn rci_b13_parse_line_all_fields() {
        let h = parse_line("type=ifipchanged&id=Wireguard0&system_name=nwg0&layer=ipv4&level=running&address=10.0.0.1&t=1.5")
            .unwrap();
        assert_eq!(h.kind, HookKind::IfIpChanged);
        assert_eq!(h.id, "Wireguard0");
        assert_eq!(h.system_name, "nwg0");
        assert_eq!(h.layer, "ipv4");
        assert_eq!(h.level, "running");
        assert_eq!(h.address, "10.0.0.1");
        for (t, k) in [
            ("ifcreated", HookKind::IfCreated),
            ("ifdestroyed", HookKind::IfDestroyed),
            ("iflayerchanged", HookKind::IfLayerChanged),
            ("ifipchanged", HookKind::IfIpChanged),
            ("time", HookKind::Time),
        ] {
            assert_eq!(parse_line(&format!("type={t}&id=X")).unwrap().kind, k);
        }
    }

    #[test]
    fn rci_b13_ipv6_zone_not_decoded() {
        let h = parse_line("type=ifipchanged&id=X&address=fe80::1%25br0&t=").unwrap();
        assert_eq!(h.address, "fe80::1%25br0");
        let h = parse_line("type=ifipchanged&id=X&address=fe80::1%br0").unwrap();
        assert_eq!(h.address, "fe80::1%br0");
    }

    #[test]
    fn rci_b13_unknown_type_ignored() {
        assert_eq!(parse_line("type=ifrenamed&id=X"), None);
        assert_eq!(parse_line("id=X&system_name=y"), None);
        // §6: обрезанный и мусорный ввод — None, не паника.
        for s in ["", "&", "=", "type", "type=", "type=ifcreated=x", "\u{0}\u{ff}&&==", "t=1&&&"] {
            assert_eq!(parse_line(s), None, "{s:?}");
        }
    }

    #[tokio::test]
    async fn rci_b13_empty_and_garbage_lines_skipped() {
        let t = TmpDir::new("garbage");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader(d.clone()).unwrap();
        // Стартовый drain прошёл: дальше строки приходят только по событию inotify.
        silent(&mut rx).await;
        let f = d.join(SPOOL_FILE);
        let mut bytes = b"\n\ngarbage\ntype=bogus&id=Z\n\xff\xfe&=\n".to_vec();
        bytes.extend_from_slice(line("Good").as_bytes());
        std::fs::OpenOptions::new().append(true).open(&f).unwrap().write_all(&bytes).unwrap();
        assert_eq!(recv(&mut rx).await.id, "Good");
        silent(&mut rx).await;
        r.stop().await;
    }

    #[tokio::test]
    async fn rci_b13_partial_line_buffered() {
        let t = TmpDir::new("partial");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader(d.clone()).unwrap();
        let f = d.join(SPOOL_FILE);
        let full = "type=ifipchanged&id=Wireguard3&system_name=nwg3&layer=ipv6&level=running&address=fe80::3%br0&t=7\n";
        let (a, b) = full.split_at(40);
        append(&f, a);
        silent(&mut rx).await;
        append(&f, b);
        let h = recv(&mut rx).await;
        assert_eq!(
            h,
            Hook {
                kind: HookKind::IfIpChanged,
                id: "Wireguard3".into(),
                system_name: "nwg3".into(),
                layer: "ipv6".into(),
                level: "running".into(),
                address: "fe80::3%br0".into(),
            }
        );
        silent(&mut rx).await;
        r.stop().await;
    }

    #[tokio::test]
    async fn rci_b13_rotation_keeps_lines_of_writer_on_old_fd() {
        let t = TmpDir::new("rotate");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader_with(d.clone(), 64).unwrap();
        let f = d.join(SPOOL_FILE);
        let old = d.join(format!("{SPOOL_FILE}.1"));
        let first_ino = ino(&f);
        // Писатель A держит дескриптор старого файла, как скрипт посреди `>>`.
        let mut a = std::fs::OpenOptions::new().append(true).open(&f).unwrap();
        a.write_all(line("First").as_bytes()).unwrap(); // > cap: читатель ротирует
        assert_eq!(recv(&mut rx).await.id, "First");
        for _ in 0..200 {
            if old.exists() && f.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ino(&old), first_ino, "ndm-hooks.1 — прежний файл");
        assert_ne!(ino(&f), first_ino, "ndm-hooks — новый inode, а не усечённый старый");
        a.write_all(line("OldFd").as_bytes()).unwrap();
        append(&f, &line("NewFile"));
        let mut got = vec![recv(&mut rx).await.id, recv(&mut rx).await.id];
        got.sort();
        assert_eq!(got, ["NewFile", "OldFd"]);
        silent(&mut rx).await;
        r.stop().await;
    }

    #[tokio::test]
    async fn rci_b13_reader_starts_at_end() {
        let t = TmpDir::new("end");
        let d = t.join("hooks");
        std::fs::create_dir(&d).unwrap();
        append(&d.join(SPOOL_FILE), &line("Before"));
        let (r, mut rx) = spawn_reader(d.clone()).unwrap();
        // Стартовый drain прошёл и ничего не отдал; «After» может прийти только по inotify.
        silent(&mut rx).await;
        append(&d.join(SPOOL_FILE), &line("After"));
        assert_eq!(recv(&mut rx).await.id, "After");
        silent(&mut rx).await;
        r.stop().await;
    }

    #[tokio::test]
    async fn rci_b13_stop_removes_spool_dir() {
        let t = TmpDir::new("stop");
        let d = t.join("hooks");
        let (r, _rx) = spawn_reader(d.clone()).unwrap();
        assert!(d.join(SPOOL_FILE).exists());
        r.stop().await;
        assert!(!d.exists());
    }

    /// Стенд: после остановки оставался пустой `/var/run/awgm-core`. Каталог над spool — наш:
    /// снимается, если пуст; чужое в нём остаётся вместе с каталогом; выше не поднимаемся.
    #[tokio::test]
    async fn rci_b13_stop_removes_empty_spool_parent() {
        let t = TmpDir::new("stop-parent");
        let root = t.join("awgm-core");
        let (r, _rx) = spawn_reader(root.join("hooks")).unwrap();
        // Там же `core.sock`. Мутация: 0755 → красный.
        assert_eq!(std::fs::metadata(&root).unwrap().permissions().mode() & 0o7777, 0o700);
        r.stop().await;
        assert!(!root.exists(), "пустой каталог над spool остался");
        assert!(t.exists(), "снесён каталог выше нашего");

        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("foreign"), b"x").unwrap();
        let (r, _rx) = spawn_reader(root.join("hooks")).unwrap();
        drop(r);
        assert!(!root.join("hooks").exists());
        assert_eq!(std::fs::read(root.join("foreign")).unwrap(), b"x", "чужой файл тронут");
    }

    /// Замок взят на иноде, который уже не лежит по пути (каталог снесли и создали заново
    /// между open и flock): такой замок никого не исключает — отказ.
    // Мутация: без сверки инода → Ok, красный.
    #[test]
    fn rci_b13_lock_on_replaced_dir_refused() {
        let t = TmpDir::new("lock-stale");
        let d = t.join("run");
        std::fs::create_dir(&d).unwrap();
        let f = File::open(&d).unwrap();
        std::fs::remove_dir(&d).unwrap();
        std::fs::create_dir(&d).unwrap();
        let e = locked_at(f, &d).expect_err("замок на старом иноде принят");
        assert!(e.to_string().contains("заменён"), "{e}");
        assert!(locked_at(File::open(&d).unwrap(), &d).is_ok());
    }

    /// M-6: каталог над spool, существовавший до старта, — не наш: остановка его не снимает,
    /// даже пустой.
    // Мутация: снос родителя без отметки «создан здесь» → красный.
    #[tokio::test]
    async fn rci_b13_stop_keeps_preexisting_spool_parent() {
        let t = TmpDir::new("keep-parent");
        let root = t.join("run");
        std::fs::create_dir(&root).unwrap();
        let (r, _rx) = spawn_reader(root.join("hooks")).unwrap();
        r.stop().await;
        assert!(!root.join("hooks").exists());
        assert!(root.is_dir(), "снят каталог, который создал не читатель");
    }

    /// I-1: второй читатель того же spool (`ndms watch` рядом с `serve`) отказывает на старте
    /// и ничего не трогает: первый читает дальше, каталог на месте.
    // Мутация: без flock → второй стартует, красный.
    #[tokio::test]
    async fn rci_b13_second_reader_refused_first_keeps_reading() {
        let t = TmpDir::new("second");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader(d.clone()).unwrap();
        let e = spawn_reader(d.clone()).err().expect("второй читатель стартовал");
        assert!(e.to_string().contains("занят другим процессом awgm-core"), "{e}");
        assert!(d.join(SPOOL_FILE).exists(), "каталог spool снят вторым");
        append(&d.join(SPOOL_FILE), &line("Still"));
        assert_eq!(recv(&mut rx).await.id, "Still");
        r.stop().await;
        // Остановленный отпускает spool: следующий стартует.
        let (r, _rx) = spawn_reader(d.clone()).unwrap();
        r.stop().await;
    }

    /// M-7: каталог снесли и тут же создали заново (до пробуждения читателя): watch остался на
    /// старом иноде, событий больше не будет — читатель обязан кончиться по событию сноса,
    /// а не по `exists()` (новый каталог есть).
    // Мутация: проверка `exists()` вместо маски события → канал не закрывается, красный.
    #[tokio::test]
    async fn rci_b13_spool_dir_recreated_ends_reader() {
        let t = TmpDir::new("recreated-dir");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader(d.clone()).unwrap();
        silent(&mut rx).await;
        // Без await между шагами: читатель просыпается уже при новом каталоге.
        std::fs::remove_dir_all(&d).unwrap();
        std::fs::create_dir(&d).unwrap();
        let end = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await;
        assert!(matches!(end, Ok(None)), "канал не закрылся: {end:?}");
        r.stop().await;
    }

    /// Go TestSpool_OrderPreserved: порядок строк файла = порядок Hook, много строк подряд
    /// (больше ёмкости канала — читатель ждёт потребителя, строки ждут в файле).
    #[tokio::test]
    async fn rci_b13_spool_order_preserved() {
        let t = TmpDir::new("order");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader(d.clone()).unwrap();
        let f = d.join(SPOOL_FILE);
        let n = HOOKS_CAP * 3;
        for i in 0..n {
            append(&f, &line(&format!("I{i}")));
        }
        for i in 0..n {
            assert_eq!(recv(&mut rx).await.id, format!("I{i}"));
        }
        silent(&mut rx).await;
        r.stop().await;
    }

    /// Go TestSpool_RotationNotBlockedByPartial: недописанная строка не держит ротацию.
    #[tokio::test]
    async fn rci_b13_rotation_not_blocked_by_partial_line() {
        let t = TmpDir::new("rot-partial");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader_with(d.clone(), 1 << 10).unwrap();
        let f = d.join(SPOOL_FILE);
        append(&f, &format!("type=ifcreated&id={}", "A".repeat(2 << 10)));
        let old = d.join(format!("{SPOOL_FILE}.1"));
        for _ in 0..200 {
            if old.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(old.exists(), "ротации не было: недописанная строка держит её");
        append(&f, &line("After"));
        assert_eq!(recv(&mut rx).await.id, "After");
        silent(&mut rx).await;
        r.stop().await;
    }

    /// Go TestSpool_RotateFailureWarnedOnce: отказ ротации не останавливает чтение текущего
    /// файла; после снятия препятствия ротация проходит.
    #[tokio::test]
    async fn rci_b13_rotation_failure_keeps_reading() {
        let t = TmpDir::new("rot-fail");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader_with(d.clone(), 1).unwrap();
        let f = d.join(SPOOL_FILE);
        let old = d.join(format!("{SPOOL_FILE}.1"));
        // Непустой каталог на месте `.1` — rename файла поверх него отказывает.
        std::fs::create_dir_all(old.join("x")).unwrap();
        for i in 0..5 {
            append(&f, &line(&format!("I{i}")));
            assert_eq!(recv(&mut rx).await.id, format!("I{i}"));
        }
        std::fs::remove_dir_all(&old).unwrap();
        append(&f, &line("I5"));
        assert_eq!(recv(&mut rx).await.id, "I5");
        for _ in 0..200 {
            if old.is_file() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(old.is_file(), "ротация после снятия препятствия не прошла");
        r.stop().await;
    }

    /// Журнал отказа ротации — один раз на серию отказов (флаг `rotate_warned`, им гейтится
    /// eprintln); успешная ротация флаг сбрасывает.
    #[test]
    fn rci_b13_rotation_failure_warned_once() {
        let d = TmpDir::new("rot-warn");
        let path = d.join(SPOOL_FILE);
        let (tx, _rx) = mpsc::channel(1);
        let mut r = Reader { dir: d.to_path_buf(), path: path.clone(), cap: 1, cur: Some(SpoolFile::new(open_spool(&path).unwrap(), 0)), prev: None, rotate_warned: false, tx };
        let old = d.join(format!("{SPOOL_FILE}.1"));
        std::fs::create_dir_all(old.join("x")).unwrap();
        let warned = (0..5).filter(|_| r.rotate()).count();
        assert_eq!(warned, 1, "предупреждений за серию отказов");
        assert!(r.prev.is_none(), "отказ сменил состояние");
        std::fs::remove_dir_all(&old).unwrap();
        assert!(!r.rotate());
        assert!(r.prev.is_some() && old.is_file());
        // Новая серия отказов — снова одно предупреждение.
        std::fs::remove_file(&old).unwrap();
        std::fs::create_dir_all(old.join("x")).unwrap();
        let warned = (0..3).filter(|_| r.rotate()).count();
        assert_eq!(warned, 1, "после успешной ротации");
    }

    /// Go TestHookScript_NoForks: пустой PATH ловит внешние утилиты, но не `$(…)`/backtick
    /// со встроенными командами — проверка текста шаблона.
    #[test]
    fn rci_b13_hook_script_no_forks() {
        for bad in ["$(", "`", "curl", "wget", "sed", "awk", "/opt/sbin/ip"] {
            assert!(!SCRIPT_TEMPLATE.contains(bad), "в хук-скрипте {bad:?}");
        }
    }

    /// §6: порванная запись без `\n` не растит буфер без границы и не съедает следующую строку.
    #[test]
    fn rci_b13_oversized_partial_line_dropped() {
        let mut sf = SpoolFile::new(File::open("/dev/null").unwrap(), 0);
        for _ in 0..40 {
            sf.buf.extend_from_slice(&[b'x'; 4096]);
            assert!(take_lines(&mut sf).is_empty());
            assert!(sf.buf.len() <= MAX_PENDING_LINE);
        }
        sf.buf.extend_from_slice(format!("&type=ifcreated&id=Tail\n{}", line("Next")).as_bytes());
        let got = take_lines(&mut sf);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "Next");
        assert!(sf.buf.is_empty() && !sf.skip);
    }

    #[test]
    fn rci_b13_duplicate_key_first_wins() {
        let h = parse_line("type=ifcreated&id=A&type=bogus&id=B&address=1&address=2").unwrap();
        assert_eq!((h.kind, h.id.as_str(), h.address.as_str()), (HookKind::IfCreated, "A", "1"));
        assert_eq!(parse_line("type=bogus&type=ifcreated&id=A"), None);
    }

    #[tokio::test]
    async fn rci_b13_drop_removes_spool_dir() {
        let t = TmpDir::new("drop");
        let d = t.join("hooks");
        let (r, _rx) = spawn_reader(d.clone()).unwrap();
        assert!(d.exists());
        drop(r);
        assert!(!d.exists());
    }

    #[tokio::test]
    async fn rci_b13_spool_dir_removed_ends_reader() {
        let t = TmpDir::new("gone");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader(d.clone()).unwrap();
        silent(&mut rx).await;
        std::fs::remove_dir_all(&d).unwrap();
        let end = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await;
        assert!(matches!(end, Ok(None)), "канал не закрылся: {end:?}");
        r.stop().await;
    }

    /// Файл удалён, каталог остался, скрипт тут же дописал строку в новый файл: удаление,
    /// создание и запись приходят одной пачкой событий — строка обязана прийти без
    /// следующего события (новый файл открывается в том же проходе).
    #[tokio::test]
    async fn rci_b13_recreated_spool_file_read_at_once() {
        let t = TmpDir::new("recreate");
        let d = t.join("hooks");
        let (r, mut rx) = spawn_reader(d.clone()).unwrap();
        silent(&mut rx).await;
        // Без await между шагами: задача читателя не успевает проснуться, события копятся.
        std::fs::remove_file(d.join(SPOOL_FILE)).unwrap();
        append(&d.join(SPOOL_FILE), &line("Recreated"));
        assert_eq!(recv(&mut rx).await.id, "Recreated");
        silent(&mut rx).await;
        r.stop().await;
    }

    /// Снос в два шага с паузой (файлы, затем каталог) — как чужой `rm -rf`, между шагами
    /// которого читатель успел проснуться: удалённые файлы (текущий и `.1`) должны быть отпущены, иначе
    /// открытый дескриптор держит каталог и IN_DELETE_SELF не приходит.
    #[tokio::test]
    async fn rci_b13_spool_file_then_dir_removed_ends_reader() {
        let t = TmpDir::new("gone2");
        let d = t.join("hooks");
        // cap мал: первая строка ротирует файл, и открытыми оказываются оба — `.1` и новый.
        let (r, mut rx) = spawn_reader_with(d.clone(), 64).unwrap();
        append(&d.join(SPOOL_FILE), &line("First"));
        assert_eq!(recv(&mut rx).await.id, "First");
        silent(&mut rx).await;
        assert!(d.join(format!("{SPOOL_FILE}.1")).exists());
        std::fs::remove_file(d.join(SPOOL_FILE)).unwrap();
        std::fs::remove_file(d.join(format!("{SPOOL_FILE}.1"))).unwrap();
        silent(&mut rx).await;
        std::fs::remove_dir(&d).unwrap();
        let end = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await;
        assert!(matches!(end, Ok(None)), "канал не закрылся: {end:?}");
        r.stop().await;
    }

    #[test]
    fn rci_b13_spool_path_outside_charset_rejected() {
        for bad in ["/var/run/a b/ndm-hooks", "/tmp/$(reboot)", "/tmp/x;y", "/tmp/\u{43f}", "/tmp/a'b", ""] {
            let e = render_script(Path::new(bad)).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        let ndm = TmpDir::new("badpath");
        assert!(install(&ndm, Path::new("/tmp/a b/ndm-hooks")).is_err());
        assert_eq!(std::fs::read_dir(&*ndm).unwrap().count(), 0, "при негодном пути ничего не ставится");
        assert!(render_script(Path::new("/var/run/awgm-core/hooks/ndm-hooks.x_1-2")).is_ok());
    }

    #[test]
    fn rci_b13_install_unchanged_keeps_ctime() {
        let ndm = TmpDir::new("ctime");
        let spool = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        install(&ndm, spool).unwrap();
        let ctime = |p: &Path| {
            let m = std::fs::metadata(p).unwrap();
            (m.ctime(), m.ctime_nsec())
        };
        let before: Vec<_> = HOOK_DIRS.iter().map(|d| ctime(&ndm.join(d).join(SCRIPT_NAME))).collect();
        // ctime на tmpfs/ext4 идёт грубыми часами ядра (тик до 10 мс): пауза больше тика.
        std::thread::sleep(Duration::from_millis(50));
        install(&ndm, spool).unwrap();
        let after: Vec<_> = HOOK_DIRS.iter().map(|d| ctime(&ndm.join(d).join(SCRIPT_NAME))).collect();
        assert_eq!(before, after, "инод скрипта тронут");
    }

    #[test]
    fn rci_b13_script_rendered_with_own_spool() {
        let p = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        let s = render_script(p).unwrap();
        assert!(!s.contains("@SPOOL@"));
        assert!(s.contains(">> /var/run/awgm-core/hooks/ndm-hooks\n"));
        assert!(!s.contains("awg-manager/"));
    }

    #[test]
    fn rci_b13_script_appends_only_when_dir_exists() {
        let root = TmpDir::new("script");
        let spool_dir = root.join("run/hooks");
        let spool = spool_dir.join(SPOOL_FILE);
        let hook_dir = root.join("ifcreated.d");
        std::fs::create_dir_all(&hook_dir).unwrap();
        let script = hook_dir.join(SCRIPT_NAME);
        std::fs::write(&script, render_script(&spool).unwrap()).unwrap();
        // Пустой PATH: любая внешняя утилита в скрипте упала бы «not found».
        let run = || {
            std::process::Command::new("/bin/sh")
                .arg(&script)
                .env_clear()
                .env("PATH", "")
                .env("id", "X")
                .env("system_name", "y")
                .output()
                .unwrap()
        };
        let out = run();
        assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
        assert!(!spool_dir.exists() && !spool.exists(), "без каталога spool ничего не создаётся");

        std::fs::create_dir_all(&spool_dir).unwrap();
        let out = run();
        assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
        let data = std::fs::read_to_string(&spool).unwrap();
        assert_eq!(data.matches('\n').count(), 1, "{data:?}");
        assert!(data.starts_with("type=ifcreated&id=X&system_name=y&layer=&level=&address=&t="), "{data:?}");
        let h = parse_line(data.trim_end()).unwrap();
        assert_eq!((h.kind, h.id.as_str(), h.system_name.as_str()), (HookKind::IfCreated, "X", "y"));
    }

    // Скрипт `time.d`, как его зовёт прошивка (стенд 25.12, 5.2.2): аргумент `start`, данных
    // интерфейса в окружении нет. Мутация: без `time.d` в `HOOK_DIRS` → скрипта нет, красный.
    #[test]
    fn time_hook_script_line_parses() {
        let t = TmpDir::new("time");
        let spool = t.join("hooks").join(SPOOL_FILE);
        std::fs::create_dir_all(spool.parent().unwrap()).unwrap();
        install(&t.join("ndm"), &spool).unwrap();
        let script = t.join("ndm/time.d").join(SCRIPT_NAME);
        let st = std::process::Command::new("/bin/sh").arg(script).arg("start").env_clear().env("timezone", "MSK-3").status().unwrap();
        assert!(st.success());
        let h = parse_line(std::fs::read_to_string(&spool).unwrap().trim_end()).unwrap();
        assert_eq!((h.kind, h.id.as_str(), h.system_name.as_str()), (HookKind::Time, "", ""));
    }

    #[test]
    fn rci_b13_install_writes_all_scripts_0755() {
        let ndm = TmpDir::new("install");
        let spool = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        let foreign = ndm.join("ifcreated.d/50-awg-manager.sh");
        std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        std::fs::write(&foreign, b"#!/bin/sh\n# go 2.x\n").unwrap();
        let foreign_ino = ino(&foreign);
        install(&ndm, spool).unwrap();
        for d in HOOK_DIRS {
            let p = ndm.join(d).join(SCRIPT_NAME);
            assert_eq!(std::fs::read_to_string(&p).unwrap(), render_script(spool).unwrap(), "{d}");
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o7777, 0o755, "{d}");
        }
        assert_eq!(std::fs::read(&foreign).unwrap(), b"#!/bin/sh\n# go 2.x\n");
        assert_eq!(ino(&foreign), foreign_ino);
    }

    #[test]
    fn rci_b13_install_idempotent() {
        let ndm = TmpDir::new("idem");
        let spool = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        install(&ndm, spool).unwrap();
        let inos: Vec<u64> = HOOK_DIRS.iter().map(|d| ino(&ndm.join(d).join(SCRIPT_NAME))).collect();
        let bent = ndm.join("ifdestroyed.d").join(SCRIPT_NAME);
        std::fs::set_permissions(&bent, std::fs::Permissions::from_mode(0o600)).unwrap();
        install(&ndm, spool).unwrap();
        for (d, i) in HOOK_DIRS.iter().zip(inos) {
            let p = ndm.join(d).join(SCRIPT_NAME);
            assert_eq!(ino(&p), i, "{d}: файл переписан");
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o7777, 0o755, "{d}");
        }
    }

    #[test]
    fn rci_b13_install_replaces_changed_content() {
        let ndm = TmpDir::new("replace");
        let spool = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        let p = ndm.join("iflayerchanged.d").join(SCRIPT_NAME);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"#!/bin/sh\n# old\n").unwrap();
        let before = ino(&p);
        install(&ndm, spool).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), render_script(spool).unwrap());
        assert_ne!(ino(&p), before);
        let names: Vec<String> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [SCRIPT_NAME], "остался .part");
    }
}
