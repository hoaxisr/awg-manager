//! Распаковка `.tar.zst` модуля. Архив — недоверенные данные: негодная запись отвергается до
//! чтения и записи её тела, ни один путь не выходит за `dir`. Записи до неё к этому моменту уже
//! на диске, поэтому при отказе `dir` удаляется целиком.

use std::cell::Cell;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use ruzstd::decoding::StreamingDecoder;

use crate::module::{Fail, io_fail};

/// Окно zstd: память декодера растёт с ним, а кадр задаёт его сам.
pub(crate) const ZSTD_WINDOW_MAX: u64 = 8 << 20;
pub(crate) const ENTRIES_MAX: usize = 4096;

fn bad(why: impl std::fmt::Display) -> Fail {
    Fail::Archive(why.to_string())
}

/// Ошибки tar несут имя записи — чужие байты: в stderr они идут одной строкой, с экранированием.
fn read_fail(e: io::Error) -> Fail {
    bad(format!("архив не разобран: {}", e.to_string().escape_debug()))
}

/// Читатель файла, запоминающий код ОС первой ошибки: декодер оборачивает ошибки источника,
/// и без этого сбой носителя выглядел бы как «плохой архив». `EINTR` — не сбой: чтение повторят.
struct Probe<R>(R, Rc<Cell<Option<i32>>>);

impl<R: Read> Read for Probe<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).inspect_err(|e| {
            if e.kind() != io::ErrorKind::Interrupted {
                self.1.set(self.1.get().or(e.raw_os_error()));
            }
        })
    }
}

/// `.tar.zst` → `dir` (каталога быть не должно, родитель есть). Возврат — распаковано байт.
/// `on(распаковано, max_unpacked)`; его ошибка (обрыв stdout) прекращает распаковку.
/// Отказ после создания `dir` удаляет его; уже существовавший `dir` не трогается.
pub(crate) fn unpack(archive: &Path, dir: &Path, max_unpacked: u64, on: &mut dyn FnMut(u64, u64) -> io::Result<()>) -> Result<u64, Fail> {
    let f = File::open(archive).map_err(|e| io_fail("архив", e))?;
    match fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(Fail::Other(format!("каталог {} уже есть", dir.display()))),
        Err(e) => return Err(io_fail("каталог распаковки", e)),
    }
    let r = fs::set_permissions(dir, Permissions::from_mode(0o755)).map_err(|e| io_fail("каталог распаковки", e)).and_then(|()| extract(f, dir, max_unpacked, on));
    if r.is_err() {
        let _ = fs::remove_dir_all(dir);
    }
    r
}

fn extract(f: impl Read, dir: &Path, max: u64, on: &mut dyn FnMut(u64, u64) -> io::Result<()>) -> Result<u64, Fail> {
    let os = Rc::new(Cell::new(None));
    // Ошибка чтения: с кодом ОС — сбой носителя, иначе — негодный архив.
    let os_fail = || os.get().map(|c| io_fail("архив", io::Error::from_raw_os_error(c)));
    let rd = |e: io::Error| os_fail().unwrap_or_else(|| read_fail(e));
    let src = BufReader::new(Probe(f, os.clone()));
    // Контрольную сумму кадра не проверяем (feature `hash` у ruzstd выключена): архив каталога
    // закрыт sha256, у сторонних — TLS и обязательный конец tar (см. ниже).
    let zst = StreamingDecoder::new_with_max_window_size(src, ZSTD_WINDOW_MAX).map_err(|e| os_fail().unwrap_or_else(|| bad(format!("не zstd: {}", e.to_string().escape_debug()))))?;
    let mut ar = tar::Archive::new(zst);
    let mut made = vec![dir.to_path_buf()];
    let (mut count, mut files, mut sum) = (0usize, 0usize, 0u64);
    let mut buf = vec![0u8; 64 << 10];
    for e in ar.entries().map_err(rd)?.raw(true) {
        let mut e = e.map_err(rd)?;
        count += 1;
        if count > ENTRIES_MAX {
            return Err(bad(format!("записей в архиве больше {ENTRIES_MAX}")));
        }
        // Тип и путь — до чтения тела: в заголовке `L`/`x` размер может быть любым.
        let t = e.header().entry_type();
        if !t.is_file() && !t.is_dir() {
            return Err(bad(format!("запись типа '{}' не допускается", char::from(t.as_byte()).escape_default())));
        }
        let raw = e.header().path_bytes().into_owned();
        let rel = rel_path(&raw)?;
        let size = e.header().size().map_err(rd)?;
        if t.is_dir() {
            // Тело каталога tar всё равно прокручивает: размер заявляет произвольный.
            if size != 0 {
                return Err(bad(format!("у каталога {:?} заявлено тело {size} байт", String::from_utf8_lossy(&raw))));
            }
            // Запись корня (`./`): путь пуст, создавать нечего.
            mkdirs(dir, &rel, &mut made)?;
            limit(made.len(), files)?;
            continue;
        }
        if rel.as_os_str().is_empty() || raw.ends_with(b"/") {
            return Err(bad(format!("файл без имени: {:?}", String::from_utf8_lossy(&raw))));
        }
        sum = sum.checked_add(size).filter(|s| *s <= max).ok_or_else(|| bad(format!("распакованное больше предела {max}")))?;
        if let Some(parent) = rel.parent() {
            mkdirs(dir, parent, &mut made)?;
        }
        files += 1;
        limit(made.len(), files)?;
        let path = dir.join(&rel);
        let mut out = OpenOptions::new().write(true).create_new(true).mode(0o644).open(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists { bad(format!("повтор пути {:?}", String::from_utf8_lossy(&raw))) } else { io_fail("файл компонента", e) }
        })?;
        // Права — явно, мимо umask и мимо архива.
        out.set_permissions(Permissions::from_mode(0o644)).map_err(|e| io_fail("файл компонента", e))?;
        let mut left = size;
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let k = e.read(&mut buf[..want]).map_err(rd)?;
            if k == 0 {
                return Err(bad("архив оборван посреди файла"));
            }
            out.write_all(&buf[..k]).map_err(|e| io_fail("файл компонента", e))?;
            left -= k as u64;
            on(sum - left, max).map_err(|e| io_fail("stdout", e))?;
        }
        out.sync_all().map_err(|e| io_fail("файл компонента", e))?;
    }
    // Конец tar — два нулевых блока. Первый итератор уже прочитал (или упёрся в конец потока),
    // второй обязан быть нулевым: иначе обрыв на границе записей выглядел бы целым архивом.
    let mut end = [0u8; 512];
    let zero = match ar.into_inner().read_exact(&mut end) {
        Ok(()) => end.iter().all(|b| *b == 0),
        Err(e) if os.get().is_some() => return Err(rd(e)),
        Err(_) => false,
    };
    if !zero {
        return Err(bad("у архива нет завершающих нулевых блоков tar"));
    }
    // Каталоги снизу вверх (создавались родитель раньше потомка), затем родитель `dir`.
    for d in made.iter().rev() {
        File::open(d).and_then(|f| f.sync_all()).map_err(|e| io_fail("каталог распаковки", e))?;
    }
    let parent = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    File::open(parent).and_then(|f| f.sync_all()).map_err(|e| io_fail("каталог распаковки", e))?;
    on(sum, max).map_err(|e| io_fail("stdout", e))?;
    Ok(sum)
}

/// Предел на всё созданное: файлы и каталоги, явные и неявные (`dir` не в счёт).
fn limit(dirs: usize, files: usize) -> Result<(), Fail> {
    if dirs - 1 + files > ENTRIES_MAX {
        return Err(bad(format!("файлов и каталогов в архиве больше {ENTRIES_MAX}")));
    }
    Ok(())
}

/// Относительный путь записи: ведущий `./` отброшен, остальное — обычные имена. Пусто — корень.
fn rel_path(raw: &[u8]) -> Result<PathBuf, Fail> {
    let mut out = PathBuf::new();
    for (i, c) in Path::new(OsStr::from_bytes(raw)).components().enumerate() {
        match c {
            Component::CurDir if i == 0 => {}
            Component::Normal(n) => out.push(n),
            _ => return Err(bad(format!("недопустимый путь в архиве: {:?}", String::from_utf8_lossy(raw)))),
        }
    }
    Ok(out)
}

/// Создаёт недостающие каталоги `rel` под `dir` (0755). Существующий не каталог — отказ:
/// родителем записи не может быть уже созданный файл.
fn mkdirs(dir: &Path, rel: &Path, made: &mut Vec<PathBuf>) -> Result<(), Fail> {
    let mut p = dir.to_path_buf();
    for c in rel.components() {
        p.push(c);
        match fs::create_dir(&p) {
            Ok(()) => {
                fs::set_permissions(&p, Permissions::from_mode(0o755)).map_err(|e| io_fail("каталог компонента", e))?;
                made.push(p.clone());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&p).map_err(|e| io_fail("каталог компонента", e))?.is_dir() {
                    return Err(bad(format!("путь {:?} уже занят файлом", p.strip_prefix(dir).unwrap_or(&p))));
                }
            }
            Err(e) => return Err(io_fail("каталог компонента", e)),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
