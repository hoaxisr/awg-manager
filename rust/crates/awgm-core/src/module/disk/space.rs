//! Сколько места нужно, занято и свободно.

use super::*;

/// Место под установку (B9): архив, распакованное и запас. `statfs` на ubifs сжатия не
/// учитывает: распакованное делится на 2, архив уже сжат.
pub fn need(archive: u64, unpacked: u64, ubifs: bool) -> u64 {
    archive.saturating_add(packed(unpacked, ubifs)).saturating_add(SPACE_RESERVE)
}

/// Сколько распакованное займёт на накопителе (оценка).
pub fn packed(n: u64, ubifs: bool) -> u64 {
    if ubifs { n / 2 } else { n }
}

/// Что освободит `strip` (П8): файлы версии, кроме её `manifest.json`. Блокирующее.
pub fn freed(old: &Path, ubifs: bool) -> u64 {
    packed(entries(old).filter(|p| *p != old.join("manifest.json")).map(|p| size(&p)).sum(), ubifs)
}

/// Что занято недокачанным (`.part`) в `<имя>/`: следующая загрузка продолжит его или удалит, так что
/// требовать под него место второй раз нельзя. Блокирующее.
pub fn resumable(home: &Path) -> u64 {
    leftovers(home).filter(|p| is_part(p)).map(|p| size(&p)).sum()
}

/// Сколько занимает каталог версии целиком — по правилу `packed`. Блокирующее.
pub fn occupied(dir: &Path, ubifs: bool) -> u64 {
    packed(size(dir), ubifs)
}

/// Байты файлов под `p`; чего нет — 0.
fn size(p: &Path) -> u64 {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => entries(p).map(|p| size(&p)).sum(),
        m => m.map_or(0, |m| m.len()),
    }
}

/// Содержимое каталога; что не прочиталось — нет.
pub(super) fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
}

/// Свободно байт и «это ubifs» — у `dir` или ближайшего существующего родителя; отказ `statfs` —
/// `None`. Блокирующее.
pub fn free_space(dir: &Path) -> Option<(u64, bool)> {
    const UBIFS: u32 = 0x2405_1905;
    let s = dir.ancestors().map(statfs).find(|r| !r.as_ref().is_err_and(|e| e.kind() == ErrorKind::NotFound))?.ok()?;
    // На aarch64 musl `f_bsize` уже `u64`, на остальных — знаковое.
    #[allow(clippy::useless_conversion)]
    let block = u64::try_from(s.f_bsize).ok()?;
    Some((s.f_bavail.saturating_mul(block), s.f_type as u32 == UBIFS))
}

fn statfs(p: &Path) -> io::Result<libc::statfs> {
    let c = CString::new(p.as_os_str().as_bytes())?;
    // SAFETY: `statfs` — POD, нули — допустимое значение; ядро заполняет его в вызове.
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: строка с завершающим нулём и структура живут до конца вызова.
    if unsafe { libc::statfs(c.as_ptr(), &mut s) } == 0 { Ok(s) } else { Err(io::Error::last_os_error()) }
}
