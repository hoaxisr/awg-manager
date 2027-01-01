//! Файлы прежней версии, которых нет в облегчённом архиве (MODULES.md §3): второй раз не качаются и не
//! копируются — в новую версию они переходят жёсткими ссылками.

use super::*;
use awgm_proto::catalog::{Archive, Light};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Всё пропущенное в облегчённом архиве есть у стоящей версии `old`, судя по именам и общему размеру. Суммы
/// считает `gather`: они долгие, а этот ответ нужен и списку в панели. Блокирующее.
pub fn reusable(old: &Path, a: &Archive) -> bool {
    let Some(l) = &a.light else { return false };
    let size = |p: &String| std::fs::symlink_metadata(old.join(p)).ok().filter(|m| m.is_file()).map(|m| m.len());
    l.reuse.keys().map(size).sum::<Option<u64>>() == a.unpacked_size.checked_sub(l.unpacked_size)
}

/// Собрать пропущенное в `<имя>/.reuse` ссылками на файлы стоящей версии. До загрузки: сумма не та или ссылка
/// не вышла — облегчённый архив не нужен. Сумма — по самой ссылке: дальше переедет ровно проверенный файл.
/// Стоящая версия не меняется, остаток снимет `discard`. Блокирующее.
pub(in crate::module) fn gather(home: &Path, l: &Light) -> io::Result<PathBuf> {
    let old = current_dir(home).ok_or_else(|| io::Error::other("стоящей версии нет"))?;
    let (to, mut dirs) = (home.join(REUSE), BTreeSet::new());
    ensure_dir(&to, None)?;
    for (path, sum) in &l.reuse {
        let p = to.join(path);
        let mut dir = to.clone();
        for c in Path::new(path).parent().into_iter().flat_map(Path::components) {
            let up = dir.clone();
            dir.push(c);
            ensure_dir(&dir, Some(&up))?;
        }
        std::fs::hard_link(old.join(path), &p).map_err(|e| at(&p, e))?;
        if !std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) {
            return Err(at(&p, io::Error::other("не файл")));
        }
        if digest(&p).map_err(|e| at(&p, e))? != *sum {
            return Err(at(&p, io::Error::other("сумма другая")));
        }
        dirs.insert(dir);
    }
    dirs.iter().try_for_each(|d| sync_dir(d))?;
    Ok(to)
}

/// Собранное `gather` — в распакованный облегчённый архив `new`. Занятое имя — отказ. Блокирующее.
pub(in crate::module) fn merge(from: &Path, new: &Path) -> io::Result<()> {
    for e in std::fs::read_dir(from).map_err(|e| at(from, e))? {
        let e = e.map_err(|e| at(from, e))?;
        let to = new.join(e.file_name());
        std::fs::rename(e.path(), &to).map_err(|e| at(&to, e))?;
    }
    sync_dir(new)?;
    remove(from);
    Ok(())
}

fn digest(p: &Path) -> io::Result<String> {
    let (mut f, mut sum, mut buf) = (std::fs::File::open(p)?, Sha256::new(), vec![0; 64 << 10]);
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(crate::auth::session::hex(&sum.finalize())),
            n => sum.update(&buf[..n]),
        }
    }
}
