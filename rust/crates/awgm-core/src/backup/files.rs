//! Внешние файлы компонента (поле `backup` манифеста). Путь берётся только тот, что разрешает манифест
//! установленной версии; симлинк не проходится ни на файле, ни на каталоге из `dirs`. Всё блокирующее.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use awgm_proto::backup::{ARCHIVE_MAX, BackupDecl, BackupDir, FILE_MAX, PART, name_ok};
use awgm_proto::error::ErrorBody as Reason;
use serde_json::json;

use super::archive::FileEntry;
use super::reason::{ReasonCode, Untaken};
use crate::log;
use crate::module::exclusive::{Flock, Refusal, lock};
use crate::sys::dirs;
use crate::under;

/// Файлы, пока замок службы, которая с ними работает, у ядра: без него их не прочитать и не записать.
pub(super) struct Files {
    root: PathBuf,
    decl: BackupDecl,
    _lock: Option<Flock>,
}

fn at(code: ReasonCode, path: &str, why: impl std::fmt::Display) -> Reason {
    // Путь из архива бывает любой длины.
    let path: String = path.chars().take(512).collect();
    Reason::new(code, format!("{path}: {why}")).with_details(json!({ "path": path }))
}

fn odd(path: &str) -> Reason {
    at(ReasonCode::NotRegularFile, path, "не обычный файл или симлинк")
}

fn unlisted(path: &str) -> Reason {
    at(ReasonCode::UnlistedPath, path, "файлы в копии не те, что у установленной версии компонента")
}

fn large(path: &str) -> Reason {
    at(ReasonCode::FileTooLarge, path, "файл больше допустимого")
}

fn many(d: &BackupDir) -> Reason {
    at(ReasonCode::TooManyFiles, &d.path, format_args!("файлов больше {}", d.max_files))
}

/// Каталог из `dirs`, в котором лежит `path`, и имя в нём.
fn inside<'a, 'p>(decl: &'a BackupDecl, path: &'p str) -> Option<(&'a BackupDir, &'p str)> {
    decl.dirs.iter().find_map(|d| Some((d, path.strip_prefix(d.path.as_str())?.strip_prefix('/')?)))
}

/// Файлы архива — ровно те, что разрешает манифест: все `files` названы, в каталогах — годные имена и в пределах.
pub(super) fn fits(decl: &BackupDecl, files: &[FileEntry]) -> Result<(), Reason> {
    let mut seen = BTreeSet::new();
    for f in files {
        let (path, size) = match f {
            FileEntry::Data { path, data, .. } => (path, Some(data.len())),
            FileEntry::Absent { path } => (path, None),
        };
        let max = match inside(decl, path) {
            _ if decl.files.contains(path) => FILE_MAX,
            Some((d, name)) if name_ok(name) && size.is_some() => d.max_bytes,
            _ => return Err(unlisted(path)),
        };
        if !seen.insert(path) {
            return Err(unlisted(path));
        }
        if size.is_some_and(|n| n > max as usize) {
            return Err(large(path));
        }
    }
    if let Some(d) = decl.dirs.iter().find(|d| seen.iter().filter(|p| inside(decl, p).is_some_and(|(o, _)| o.path == d.path)).count() > d.max_files as usize) {
        return Err(many(d));
    }
    decl.files.iter().find(|p| !seen.contains(p)).map_or(Ok(()), |p| Err(unlisted(p)))
}

/// Имена в каталоге, кроме временных файлов ядра; каталога нет — пусто.
fn names(root: &Path, dir: &str) -> Result<Vec<OsString>, Reason> {
    let p = under(root, dir);
    let failed = |e: std::io::Error| at(ReasonCode::NotReady, dir, e);
    match std::fs::symlink_metadata(&p) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
        Ok(m) if !m.is_dir() => return Err(odd(dir)),
        Ok(_) => {}
    }
    let all = std::fs::read_dir(&p).and_then(|d| d.map(|e| Ok(e?.file_name())).collect::<Result<Vec<_>, _>>()).map_err(failed)?;
    let mut all: Vec<_> = all.into_iter().filter(|n| !n.as_encoded_bytes().ends_with(PART.as_bytes())).collect();
    all.sort();
    Ok(all)
}

/// Права и содержимое; файла нет — `None`.
fn open(root: &Path, path: &str, max: u32) -> Result<Option<(u32, Vec<u8>)>, Reason> {
    let failed = |e: std::io::Error| at(ReasonCode::NotReady, path, e);
    // `O_NONBLOCK`: на FIFO открытие ждало бы писателя.
    let f = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(under(root, path)) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENXIO)) => return Err(odd(path)),
        Err(e) => return Err(failed(e)),
    };
    let m = f.metadata().map_err(failed)?;
    if !m.is_file() {
        return Err(odd(path));
    }
    let mut data = Vec::new();
    f.take(u64::from(max) + 1).read_to_end(&mut data).map_err(failed)?;
    if data.len() > max as usize { Err(large(path)) } else { Ok(Some((m.permissions().mode() & 0o777, data))) }
}

impl Files {
    /// Взять замок из манифеста, если он назван.
    pub(super) fn hold(root: &Path, decl: &BackupDecl) -> Result<Files, Reason> {
        let held = decl.lock.as_ref().map(|p| {
            lock(&under(root, p), p).map_err(|e| match e {
                Refusal::Busy(p) => Reason::new(ReasonCode::LockBusy, format!("{p} занят другим процессом")),
                e => Reason::new(ReasonCode::NotReady, e.text()),
            })
        });
        Ok(Files { root: root.to_owned(), decl: decl.clone(), _lock: held.transpose()? })
    }

    /// Больше предела копии — `TooLarge`: её не отдадут, и память роутера дальше не тратится.
    pub(super) fn read(&self) -> Result<Vec<FileEntry>, Untaken> {
        let (root, decl) = (&self.root, &self.decl);
        let (mut out, mut total) = (Vec::new(), 0);
        let mut add = |bytes: usize| {
            total += bytes as u64;
            if total > ARCHIVE_MAX as u64 { Err(Untaken::TooLarge(total)) } else { Ok(()) }
        };
        for path in &decl.files {
            let path = path.clone();
            out.push(match open(root, &path, FILE_MAX)? {
                Some((mode, data)) => {
                    add(data.len())?;
                    FileEntry::Data { path, mode, data }
                }
                None => FileEntry::Absent { path },
            });
        }
        for d in &decl.dirs {
            let names = names(root, &d.path)?;
            if names.len() > d.max_files as usize {
                return Err(many(d).into());
            }
            for n in names {
                let path = format!("{}/{}", d.path, n.to_string_lossy());
                if !n.to_str().is_some_and(name_ok) {
                    return Err(at(ReasonCode::UnlistedPath, &path, "негодное имя файла").into());
                }
                if let Some((mode, data)) = open(root, &path, d.max_bytes)? {
                    add(data.len())?;
                    out.push(FileEntry::Data { path, mode, data });
                }
            }
        }
        Ok(out)
    }

    /// Заменить файлы содержимым архива: новые — рядом с прежними, `mark`, переименования, удаление лишних.
    /// `mark` — отметка, что файлы — уже смесь; до неё не изменено ничего. Отказ после неё — `Interrupted`.
    pub(super) fn write(&self, files: &[FileEntry], mark: impl FnOnce() -> Result<(), String>) -> Result<(), Reason> {
        let unwritten = |e: String| Reason::new(ReasonCode::WriteFailed, e);
        fits(&self.decl, files)?;
        let gone = self.leftovers(files)?;

        let mut parts = Parts(Vec::new());
        for f in files {
            let FileEntry::Data { path, mode, data } = f else { continue };
            let to = under(&self.root, path);
            self.make_dir(path).map_err(unwritten)?;
            let mut part = to.clone().into_os_string();
            part.push(PART);
            parts.0.push((part.into(), to));
            crate::store::write_part(&parts.0[parts.0.len() - 1].0, data, *mode).map_err(|e| unwritten(e.to_string()))?;
        }
        mark().map_err(unwritten)?;

        let torn = |p: &Path, e: std::io::Error| Reason::new(ReasonCode::Interrupted, format!("{}: {e}", p.display()));
        let mut touched = Vec::new();
        for (part, to) in &parts.0 {
            std::fs::rename(part, to).map_err(|e| torn(to, e))?;
            touched.push(to);
        }
        for p in &gone {
            match std::fs::remove_file(p) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(torn(p, e)),
                _ => touched.push(p),
            }
        }
        touched.sort();
        touched.dedup_by_key(|p| p.parent());
        touched.into_iter().for_each(|p| crate::store::sync_dir(p, |m| log::warn(m)));
        Ok(())
    }

    /// Что удалить: названное `absent` и файлы каталогов, которых нет в архиве. Отказ, если на месте файла или в
    /// каталоге лежит не файл.
    fn leftovers(&self, files: &[FileEntry]) -> Result<Vec<PathBuf>, Reason> {
        let new: BTreeSet<PathBuf> = files.iter().filter_map(|f| if let FileEntry::Data { path, .. } = f { Some(under(&self.root, path)) } else { None }).collect();
        let mut now: Vec<PathBuf> = self.decl.files.iter().map(|p| under(&self.root, p)).collect();
        for d in &self.decl.dirs {
            now.extend(names(&self.root, &d.path)?.into_iter().map(|n| under(&self.root, &d.path).join(n)));
        }
        let mut gone = Vec::new();
        for p in now {
            match std::fs::symlink_metadata(&p) {
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Ok(m) if m.is_file() => {}
                Ok(_) => return Err(odd(&p.to_string_lossy())),
                Err(e) => return Err(Reason::new(ReasonCode::WriteFailed, format!("{}: {e}", p.display()))),
            }
            if !new.contains(&p) {
                gone.push(p);
            }
        }
        Ok(gone)
    }

    /// Каталог будущего файла: недостающий создаётся только под `/opt/etc`, а каталог из `dirs` — если есть
    /// куда.
    fn make_dir(&self, path: &str) -> Result<(), String> {
        let abs = Path::new(path).parent().unwrap_or(Path::new("/"));
        let dir = under(&self.root, abs);
        if dir.exists() {
            return Ok(());
        }
        let own = abs.starts_with("/opt/etc") && (inside(&self.decl, path).is_none() || dir.parent().is_some_and(Path::is_dir));
        let made = if own { dirs::create(&dir, 0o755) } else { Err(ErrorKind::NotFound.into()) };
        made.map_err(|e| format!("каталог {}: {e}", abs.display()))
    }
}

/// Временные файлы и куда они встанут; оставшиеся стирает `Drop`.
struct Parts(Vec<(PathBuf, PathBuf)>);

impl Drop for Parts {
    fn drop(&mut self) {
        self.0.iter().for_each(|(part, _)| drop(std::fs::remove_file(part)));
    }
}

/// Стереть временные файлы прерванной записи.
pub(super) fn sweep(root: &Path, decl: &BackupDecl) {
    let part = |p: &str| under(root, format!("{p}{PART}"));
    let mut left: Vec<PathBuf> = decl.files.iter().map(|p| part(p)).collect();
    for d in &decl.dirs {
        let p = under(root, &d.path);
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir())
            && let Ok(all) = std::fs::read_dir(&p)
        {
            left.extend(all.flatten().map(|e| e.path()).filter(|p| p.as_os_str().as_encoded_bytes().ends_with(PART.as_bytes())));
        }
    }
    for p in left {
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != ErrorKind::NotFound => log::warn(format_args!("{}: временный файл не удалён: {e}", p.display())),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
