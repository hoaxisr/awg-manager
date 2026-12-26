//! Установленные модули на диске (B2, B3): `<каталог>/<имя>/<версия>/` и ссылка `current` на
//! версию. Модуль установлен, когда ссылка есть; годны ли его файлы — отдельный вопрос (B14).

use std::ffi::CString;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use awgm_proto::catalog::{Catalog, FILE_URL_DEV_ONLY};
use awgm_proto::error::Code;
use awgm_proto::manifest::{Foreign, L10n, Manifest, ManifestError};
use awgm_proto::name::ModuleName;
use serde::{Deserialize, Serialize};

use super::{Broken, Found, Installed, NO_KMOD, Source, wrong_contract};
use crate::log;

/// Каталог модулей на роутере.
pub const MODULES_DIR: &str = "/opt/lib/awg-manager/modules";

/// Файлы панели из пакета ядра: ядро их только читает.
pub const UI_DIR: &str = "/opt/share/awg-manager/ui";

/// Каталог выпуска: какие модули в нём есть и откуда их качать.
pub const CATALOG_FILE: &str = "/opt/lib/awg-manager/catalog.json";

/// Архитектура сборки ядра — ключ архива в каталоге выпуска.
#[cfg(all(target_arch = "mips", target_endian = "little"))]
pub const ARCH: &str = "mipsel";
#[cfg(all(target_arch = "mips", target_endian = "big"))]
pub const ARCH: &str = "mips";
#[cfg(target_arch = "aarch64")]
pub const ARCH: &str = "aarch64";
#[cfg(target_arch = "x86_64")]
pub const ARCH: &str = "x86_64";
#[cfg(not(any(target_arch = "mips", target_arch = "aarch64", target_arch = "x86_64")))]
compile_error!("архитектура без архивов в каталоге выпуска");

/// Запас места сверх архива и распакованного (П8).
pub const SPACE_RESERVE: u64 = 4 << 20;

/// Сюда помощник распаковывает и качает. Версия с точки не начинается (П16): всё такое в `<имя>/` —
/// временное, и снимает его `discard`.
pub(super) const NEW: &str = ".new";
pub(super) const ARCHIVE: &str = ".archive";
/// Прежний каталог той же версии, пока новый встаёт на место (`place`).
const OLD: &str = ".old";

/// Каталог неподтверждённого стороннего модуля в каталоге модулей (B27): `archive` и `tree`. Именем
/// модуля быть не может, старт ядра его стирает (`sweep`).
pub(super) const STAGING: &str = ".staging";

/// Манифест из архива ядро держит в памяти целиком.
const MANIFEST_MAX: u64 = 64 << 10;

/// Откуда взят сторонний модуль: `<версия>/origin.json`, 0600 (П17, B28). В ссылке бывает ключ —
/// `Debug` нет намеренно.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub url: String,
    pub sha256: String,
}

const ORIGIN: &str = "origin.json";

/// Блокирующее.
pub(super) fn write_origin(dir: &Path, o: &Origin) -> io::Result<()> {
    let p = dir.join(ORIGIN);
    let write = || {
        let mut f = std::fs::File::options().write(true).create_new(true).mode(0o600).open(&p)?;
        f.write_all(&serde_json::to_vec(o)?)?;
        f.sync_all()
    };
    write().map_err(|e| at(&p, e))?;
    sync_dir(dir)
}

/// Файла нет или он не читается — `None`: ставить заново по ссылке. Блокирующее.
pub(super) fn origin(dir: &Path) -> Option<Origin> {
    serde_json::from_slice(&std::fs::read(dir.join(ORIGIN)).ok()?).ok()
}

/// Каталог выпуска без модулей.
pub fn empty_catalog() -> Catalog {
    Catalog { version: crate::VERSION.to_owned(), modules: Vec::new(), external: Vec::new() }
}

/// Файла нет — пустой каталог молча. Файл не читается, битый или другой версии, а в выпускной
/// сборке и со ссылкой `file:///` — строка `E` и пустой каталог (П10): ядро и установленные
/// модули работают без него. Блокирующее.
pub fn load_catalog(path: &Path) -> Catalog {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return empty_catalog(),
        Err(e) => {
            log::error(format_args!("каталог выпуска {}: {e}", path.display()));
            return empty_catalog();
        }
    };
    let bad = |why: String| {
        log::error(format_args!("каталог выпуска {}: {why}", path.display()));
        empty_catalog()
    };
    let c = match Catalog::parse(&bytes) {
        Ok(c) => c,
        Err(e) => return bad(e),
    };
    if c.version != crate::VERSION {
        return bad(format!("версия {:?}, ядро {}", c.version, crate::VERSION));
    }
    // Ссылку в текст не берём: в `https://` бывает строка запроса, а у `file:///` — имя модуля.
    if !cfg!(feature = "dev") {
        let local = |url: &String| url.starts_with("file:///");
        let ours = c.modules.iter().find(|e| e.archives.values().any(|a| local(&a.url))).map(|e| &e.name);
        if let Some(name) = ours.or_else(|| c.external.iter().find(|e| e.archives.values().any(local)).map(|e| &e.name)) {
            return bad(format!("модуль {name}: {FILE_URL_DEV_ONLY}"));
        }
    }
    c
}

/// Уборка каталога модулей (B16): остаются каталоги с годным именем модуля; в них без ссылки
/// `current` не остаётся ничего, со ссылкой — только она и её цель. Звать только под замком
/// spool, до запуска модулей, и если `find` не вернул `Err`. Блокирующее.
/// Ссылки не разыменовываются: ни внутри, ни сам `modules` (ссылка вместо каталога — `W` и
/// выход), ссылка удаляется как ссылка. Отказ удаления одного пути — строка `E`, остальное
/// убирается дальше.
pub fn sweep(modules: &Path) {
    match std::fs::symlink_metadata(modules) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return log::warn(format_args!("уборка {}: не каталог (ссылка или файл), не тронут", modules.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => return log::error(format_args!("уборка {}: {e}", modules.display())),
    }
    let dir = match std::fs::read_dir(modules) {
        Ok(d) => d,
        Err(e) => return log::error(format_args!("уборка {}: {e}", modules.display())),
    };
    for e in dir {
        let e = match e {
            Ok(e) => e,
            Err(e) => return log::error(format_args!("уборка {}: {e}", modules.display())),
        };
        let path = e.path();
        // `file_type` записи каталога не разыменовывает ссылку.
        let is_dir = match e.file_type() {
            Ok(t) => t.is_dir(),
            Err(err) => {
                log::error(format_args!("уборка {}: {err}", path.display()));
                continue;
            }
        };
        if is_dir && e.file_name().to_str().is_some_and(|s| s.parse::<ModuleName>().is_ok()) {
            sweep_module(&path);
        } else {
            remove(&path);
        }
    }
}

/// Один `<имя>/`. «Без ссылки» — только `ENOENT` от `lstat`: иной отказ не повод удалять
/// установленное. `current` не ссылка или указывает не на каталог рядом — модуль негоден (B14),
/// что в нём цело, неизвестно: каталог не трогается. Цель — настоящий каталог или её нет (`ENOENT`,
/// B14): ссылка или файл с её именем (`1.0 → 1.0-real`, `current → current`) — каталог не трогается.
/// Остатки установки (`discard`) убираются у любого: наше временное с цельностью модуля не связано.
fn sweep_module(home: &Path) {
    discard(home);
    let current = home.join("current");
    match std::fs::symlink_metadata(&current) {
        Err(e) if e.kind() == ErrorKind::NotFound => return remove(home),
        Err(e) => return log::error(format_args!("уборка {}: {e}", current.display())),
        Ok(m) if !m.is_symlink() => return,
        Ok(_) => {}
    }
    let to = match std::fs::read_link(&current) {
        Ok(to) => to,
        Err(e) => return log::error(format_args!("уборка {}: {e}", current.display())),
    };
    // Тот же один компонент, что требует `load`: иначе цель может лежать глубже или снаружи.
    if to.file_name() != Some(to.as_os_str()) {
        return;
    }
    let target = home.join(&to);
    match std::fs::symlink_metadata(&target) {
        Ok(m) if !m.is_dir() => return,
        Err(e) if e.kind() != ErrorKind::NotFound => return log::error(format_args!("уборка {}: {e}", target.display())),
        _ => {}
    }
    let dir = match std::fs::read_dir(home) {
        Ok(d) => d,
        Err(e) => return log::error(format_args!("уборка {}: {e}", home.display())),
    };
    for e in dir {
        let e = match e {
            Ok(e) => e,
            Err(e) => return log::error(format_args!("уборка {}: {e}", home.display())),
        };
        let name = e.file_name();
        if name != "current" && name.as_os_str() != to.as_os_str() {
            remove(&e.path());
        }
    }
}

/// Путь удаляется как есть: каталог — с содержимым, всё прочее, и ссылка, — одним unlink.
pub(super) fn remove(path: &Path) {
    if let Err(e) = try_remove(path) {
        log::error(format_args!("уборка {}: {e}", path.display()));
    }
}

/// `remove` с отказом вместо строки журнала; пути нет — успех.
pub(super) fn try_remove(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    }
}

/// Каталог модулей целиком (`cleanup`). `remove_dir_all` встал бы на первом отказе, поэтому записи
/// каталога удаляются по одной, сам он — если отказов нет. Ссылка на его месте снимается сама, без
/// того, что за ней. Возврат — отказы, каждый с путём. Блокирующее.
pub fn remove_modules(modules: &Path) -> Vec<io::Error> {
    let mut failed = Vec::new();
    if std::fs::symlink_metadata(modules).is_ok_and(|m| m.is_dir()) {
        match std::fs::read_dir(modules) {
            Err(e) => failed.push(at(modules, e)),
            Ok(dir) => failed.extend(dir.filter_map(|e| match e {
                Ok(e) => try_remove(&e.path()).map_err(|err| at(&e.path(), err)).err(),
                Err(e) => Some(at(modules, e)),
            })),
        }
    }
    if failed.is_empty() {
        failed.extend(try_remove(modules).map_err(|e| at(modules, e)).err());
    }
    failed
}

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
fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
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

/// Чем не годится распакованное (`accept`).
#[derive(Debug)]
pub struct Unfit {
    pub code: Code,
    pub why: String,
    /// Имя и название из манифеста, если прочитаны.
    pub name: Option<ModuleName>,
    pub title: Option<L10n>,
}

/// Распакованный каталог годен (B8). `name` — какой модуль каталога ждали; `None` — сторонний: имя
/// `x-…` и контракт этого ядра (Q11, Q14). Блокирующее.
pub fn accept(dir: &Path, name: Option<&ModuleName>, arch: &str) -> Result<Manifest, Unfit> {
    let mf = dir.join("manifest.json");
    let bad = |e: &dyn std::fmt::Display| Unfit { code: Code::BadArchive, why: format!("{}: {e}", mf.display()), name: None, title: None };
    let read = |code, why, m: Manifest| Unfit { code, why, name: Some(m.name), title: Some(m.title) };
    let mut b = Vec::new();
    std::fs::File::open(&mf).and_then(|f| f.take(MANIFEST_MAX + 1).read_to_end(&mut b)).map_err(|e| bad(&e))?;
    if b.len() as u64 > MANIFEST_MAX {
        return Err(bad(&format_args!("больше {MANIFEST_MAX} байт")));
    }
    let m = Manifest::parse(&b).map_err(|e| match (Foreign::read(&b).filter(|_| name.is_none()), &e) {
        (Some(f), _) => Unfit { code: Code::VersionMismatch, why: wrong_contract(), name: Some(f.name), title: None },
        // В тексте serde — имена полей из архива как есть.
        (None, ManifestError::Json(s)) => bad(&s.escape_debug()),
        (None, e) => bad(e),
    })?;
    match name {
        Some(n) if *n != m.name => return Err(bad(&format_args!("имя {}", m.name))),
        None if !m.name.is_third_party() => {
            let why = bad(&format_args!("имя {}, а у стороннего компонента — x-…", m.name)).why;
            return Err(read(Code::BadArchive, why, m));
        }
        None if !m.compatible(crate::VERSION) => return Err(read(Code::VersionMismatch, wrong_contract(), m)),
        // Подтверждать нечего: такой модуль не запустится.
        None if m.requires.kmod => return Err(read(Code::BadArchive, NO_KMOD.to_owned(), m)),
        _ => {}
    }
    match check_files(dir, &m, arch) {
        Ok(()) => Ok(m),
        Err(why) => Err(read(Code::BadArchive, why, m)),
    }
}

/// Своего `origin.json` нет (П17), `bin` и исполнители — непустые ELF под `arch`; им ставится 0755.
/// На запись бинари не открываются: их предстоит запустить (R006).
fn check_files(dir: &Path, m: &Manifest, arch: &str) -> Result<(), String> {
    let fail = |p: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", p.display());
    let origin = dir.join(ORIGIN);
    if std::fs::symlink_metadata(&origin).is_ok() {
        return Err(fail(&origin, &"файла с этим именем в архиве быть не должно"));
    }
    for bin in std::iter::once(&m.bin).chain(m.executors.iter().map(|e| &e.path)) {
        let p = dir.join(bin);
        let meta = std::fs::symlink_metadata(&p).map_err(|e| fail(&p, &e))?;
        let bad = || fail(&p, &format_args!("не исполняемый файл {arch} ({} байт)", meta.len()));
        if !meta.is_file() {
            return Err(bad());
        }
        let check = || {
            let mut f = std::fs::File::open(&p)?;
            let mut h = Vec::new();
            (&mut f).take(20).read_to_end(&mut h)?;
            if !is_elf(&h, arch) {
                return Ok(false);
            }
            f.set_permissions(std::fs::Permissions::from_mode(0o755))?;
            f.sync_all()?;
            Ok(true)
        };
        if !check().map_err(|e: io::Error| fail(&p, &e))? {
            return Err(bad());
        }
    }
    Ok(())
}

/// Начало файла — заголовок ELF под `arch`: магия, разрядность, порядок байт, `e_machine`.
fn is_elf(h: &[u8], arch: &str) -> bool {
    let (class, data, machine) = match arch {
        "mipsel" => (1, 1, 8u16.to_le_bytes()),
        "mips" => (1, 2, 8u16.to_be_bytes()),
        "aarch64" => (2, 1, 183u16.to_le_bytes()),
        "x86_64" => (2, 1, 62u16.to_le_bytes()),
        _ => return false,
    };
    h.len() == 20 && h.starts_with(&[0x7f, b'E', b'L', b'F', class, data]) && h[18..] == machine
}

/// Каталоги `modules` и `<имя>/`, 0755 (П4). Блокирующее.
pub(super) fn make_home(modules: &Path, home: &Path) -> io::Result<()> {
    for (d, up) in [(modules, modules.parent()), (home, Some(modules))] {
        match std::fs::create_dir(d) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(at(d, e)),
            Ok(()) => {
                // `mkdir` режется umask.
                std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).map_err(|e| at(d, e))?;
                up.map_or(Ok(()), sync_dir)?;
            }
        }
    }
    Ok(())
}

fn sync_dir(d: &Path) -> io::Result<()> {
    std::fs::File::open(d).and_then(|f| f.sync_all()).map_err(|e| at(d, e))
}

/// Каталог версии, на которую указывает `current`; ссылки нет, она не на каталог рядом или его
/// нет — `None`. Блокирующее.
pub(super) fn current_dir(home: &Path) -> Option<PathBuf> {
    let to = std::fs::read_link(home.join("current")).ok()?;
    let dir = (to.file_name() == Some(to.as_os_str())).then(|| home.join(&to))?;
    std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()).then_some(dir)
}

/// От версии остаётся один `manifest.json` (П9). `bin` — первым: оборвётся питание — модуль без
/// части файлов на старте ядра не сойдёт за целый (`load`). Блокирующее.
pub(super) fn strip(dir: &Path) -> io::Result<()> {
    let mf = dir.join("manifest.json");
    if let Some(m) = std::fs::read(&mf).ok().and_then(|b| Manifest::parse(&b).ok()) {
        let bin = dir.join(m.bin);
        match std::fs::remove_file(&bin) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(at(&bin, e)),
            _ => {}
        }
    }
    for e in std::fs::read_dir(dir).map_err(|e| at(dir, e))? {
        let p = e?.path();
        if p != mf {
            try_remove(&p).map_err(|e| at(&p, e))?;
        }
    }
    Ok(())
}

/// Проверенный каталог `new` — на место `<версия>`, затем `current` на неё и прочь прежняя версия (B6,
/// П9). Процесса модуля в это время нет. Отказ до замены ссылки оставляет её прежней, а каталога
/// новой версии не оставляет: на него наткнулась бы следующая установка. Та же версия: прежний
/// каталог отложен и при отказе возвращается; с `rename` новая уже установлена, отказ `fsync` — не
/// отказ. Блокирующее.
pub(super) fn place(modules: &Path, name: &ModuleName, version: &str, new: &Path) -> io::Result<()> {
    let home = modules.join(name.as_str());
    let dir = home.join(version);
    let old = current_dir(&home);
    // Ссылка уже та: замены нет, и отказать ей нечем.
    if old.as_ref() == Some(&dir) {
        let aside = home.join(OLD);
        std::fs::rename(&dir, &aside).map_err(|e| at(&aside, e))?;
        if let Err(e) = std::fs::rename(new, &dir) {
            if let Err(e) = std::fs::rename(&aside, &dir) {
                log::error(format_args!("прежний каталог не вернулся: {}", at(&dir, e)));
            }
            return Err(at(&dir, e));
        }
        if let Err(e) = sync_dir(&home) {
            log::warn(format_args!("fsync: {e}"));
        }
        remove(&aside);
        return Ok(());
    }
    // Остаток неудачной операции. Файл или ссылка здесь — не наши: `rename` откажет.
    if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        remove(&dir);
    }
    std::fs::rename(new, &dir).map_err(|e| at(&dir, e))?;
    let r = sync_dir(&home).and_then(|()| swap_current(modules, name, version));
    if r.is_err() {
        remove(&dir);
    } else if let Some(old) = old {
        remove(&old);
    }
    r
}

/// `current` → `version` через `.current` и `rename`: ссылка есть всегда, прежняя или новая. Отказ
/// `fsync` — не отказ: ссылка уже новая. Блокирующее.
pub fn swap_current(modules: &Path, name: &ModuleName, version: &str) -> io::Result<()> {
    let home = modules.join(name.as_str());
    let tmp = home.join(".current");
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(at(&tmp, e)),
        _ => {}
    }
    symlink(version, &tmp).map_err(|e| at(&tmp, e))?;
    let to = home.join("current");
    std::fs::rename(&tmp, &to).map_err(|e| at(&to, e))?;
    if let Err(e) = sync_dir(&home) {
        log::warn(format_args!("fsync: {e}"));
    }
    Ok(())
}

/// Остатки незаконченной установки: всё в `<имя>/`, что начинается с точки. `<имя>` — ссылка: за
/// ней файлы не наши. Блокирующее.
pub(super) fn discard(home: &Path) {
    if !std::fs::symlink_metadata(home).is_ok_and(|m| m.is_dir()) {
        return;
    }
    entries(home).filter(|p| p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"."))).for_each(|p| remove(&p));
}

fn at(p: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", p.display()))
}

/// Раскладка `<имя>/` наша (B2) или его ещё нет — первый шаг и установки, и удаления. `<имя>` —
/// ссылка: увела бы ядро наружу, а `find` такой модуль не видит. Настоящий каталог на месте ссылки
/// `current`: что в нём, неизвестно, и удалению он не подлежит. Блокирующее.
pub(super) fn check_layout(home: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(home) {
        Ok(m) if !m.is_dir() => return Err(io::Error::other(format!("{} — не каталог", home.display()))),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(at(home, e)),
        Ok(_) => {}
    }
    let p = home.join("current");
    match std::fs::symlink_metadata(&p) {
        Ok(m) if m.is_dir() => Err(io::Error::other(format!("{} — каталог, а не ссылка: ядро его не удаляет", p.display()))),
        Err(e) if e.kind() != ErrorKind::NotFound => Err(at(&p, e)),
        _ => Ok(()),
    }
}

/// Модуль больше не установлен (B3). Ссылки уже нет — успех. Каталог на её месте не удаляется:
/// `unlink` на нём отказывает. Отказ `fsync` — не отказ: ссылки нет, а вернётся она после потери
/// питания — модуль повреждён, и удаление повторяется. Блокирующее.
pub(super) fn remove_current(home: &Path) -> io::Result<()> {
    let p = home.join("current");
    match std::fs::remove_file(&p) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        r => r.map_err(|e| at(&p, e))?,
    }
    if let Err(e) = std::fs::File::open(home).and_then(|d| d.sync_all()) {
        log::warn(format_args!("{}: fsync: {e}", home.display()));
    }
    Ok(())
}

/// Файл настроек модуля; его нет — успех. Блокирующее.
pub(super) fn remove_data(p: &Path) -> io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(at(p, e)),
        _ => Ok(()),
    }
}

/// Файлы хуков NDM, оставленные модулем (MODULES.md §8), без имени — любым:
/// `<ndm>/*.d/NN-awgm-<модуль>-*`, `NN` — две цифры. Возврат — удалённые. Отказ по одному пути
/// остальные не держит; возвращается первый. Блокирующее.
pub fn remove_hook_files(ndm: &Path, module: Option<&ModuleName>) -> io::Result<Vec<PathBuf>> {
    let list = |p: &Path| -> io::Result<Vec<std::fs::DirEntry>> {
        match std::fs::read_dir(p) {
            // `NotADirectory` — файл с именем `*.d`.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(Vec::new()),
            r => r.and_then(|d| d.collect()).map_err(|e| at(p, e)),
        }
    };
    let ours = |name: &[u8]| {
        let (nn, tail) = name.split_at_checked(2)?;
        let tail = tail.strip_prefix(b"-awgm-")?;
        // В имени модуля `-` — только второй байт стороннего (`x-…`): имя кончается на следующем.
        let from = if tail.starts_with(b"x-") { 2 } else { 0 };
        let end = from + tail[from..].iter().position(|b| *b == b'-')?;
        let owner: ModuleName = std::str::from_utf8(&tail[..end]).ok()?.parse().ok()?;
        (nn.iter().all(u8::is_ascii_digit) && module.is_none_or(|m| *m == owner)).then_some(())
    };
    let (mut gone, mut first) = (Vec::new(), None);
    for dir in list(ndm)?.iter().filter(|e| e.file_name().as_encoded_bytes().ends_with(b".d")) {
        let files = list(&dir.path()).unwrap_or_else(|e| {
            first.get_or_insert(e);
            Vec::new()
        });
        for f in files.iter().filter(|f| ours(f.file_name().as_encoded_bytes()).is_some() && !f.file_type().is_ok_and(|t| t.is_dir())) {
            let p = f.path();
            match std::fs::remove_file(&p) {
                Ok(()) => gone.push(p),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => drop(first.get_or_insert(at(&p, e))),
            }
        }
    }
    first.map_or(Ok(gone), Err)
}

/// Только чтение: каталоги с годным именем модуля и ссылкой `current`. Блокирующее. Каталога нет
/// — пусто; иной отказ чтения каталога — `Err`: «не прочиталось» не равно «модулей нет».
pub fn find(modules: &Path) -> io::Result<Vec<Found>> {
    let dir = match std::fs::read_dir(modules) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let mut out = Vec::new();
    for e in dir {
        let e = e?;
        let Some(name) = e.file_name().to_str().and_then(|s| s.parse::<ModuleName>().ok()) else { continue };
        if !e.file_type()?.is_dir() {
            continue;
        }
        let home = e.path();
        let link = std::fs::read_link(home.join("current"));
        if link.as_ref().is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            continue;
        }
        out.push(inspect(&home, name, link));
    }
    Ok(out)
}

/// Что сейчас на диске у установленного модуля; `link` — куда указывает `current`. Блокирующее.
pub(super) fn inspect(home: &Path, name: ModuleName, link: io::Result<PathBuf>) -> Found {
    load(home, &name, link).unwrap_or_else(|e| broken(name, None, e))
}

fn broken(name: ModuleName, version: Option<String>, why: String) -> Found {
    Found::Broken(Broken { name, version, reason: format!("файлы компонента повреждены: {why}") })
}

/// Манифест версии, на которую указывает `current`. Хэши не пересчитываются (B4). Не разобрался,
/// но он — чужого контракта: модуль не повреждён (Q11).
fn load(home: &Path, name: &ModuleName, link: io::Result<PathBuf>) -> Result<Found, String> {
    let at = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
    let to = link.map_err(|e| at(&home.join("current"), e))?;
    // Один компонент — каталог рядом: `file_name` у `..`, `a/b` и `/x` с путём не совпадёт.
    if to.file_name() != Some(to.as_os_str()) {
        return Err(format!("current указывает на {}", to.display()));
    }
    let dir = home.join(to);
    if !std::fs::symlink_metadata(&dir).map_err(|e| at(&dir, e))?.is_dir() {
        return Err(format!("{} — не каталог", dir.display()));
    }
    let mf = dir.join("manifest.json");
    let bytes = std::fs::read(&mf).map_err(|e| at(&mf, e))?;
    let m = match Manifest::parse(&bytes) {
        Ok(m) => m,
        Err(e) => {
            let foreign = Foreign::read(&bytes).filter(|f| f.name == *name);
            // В тексте serde — имена полей из файла как есть.
            let why = || if let ManifestError::Json(s) = &e { s.escape_debug().to_string() } else { e.to_string() };
            return foreign.map(Found::Foreign).ok_or_else(|| format!("{}: {}", mf.display(), why()));
        }
    };
    Ok(match fit(&dir, name, &m) {
        Ok(()) => {
            let bare = !std::fs::symlink_metadata(dir.join(&m.bin)).is_ok_and(|b| b.is_file());
            Found::Ok(Installed { manifest: Arc::new(m), dir: home.join("current"), source: Source::Disk, bare })
        }
        Err(e) => broken(name.clone(), Some(m.version), e),
    })
}

/// Файлы версии `dir` годны под её разобранный манифест.
fn fit(dir: &Path, name: &ModuleName, m: &Manifest) -> Result<(), String> {
    if m.name != *name {
        return Err(format!("{}: имя {}", dir.join("manifest.json").display(), m.name));
    }
    // У прежней версии файлов может и не быть: перед обновлением от неё остаётся один манифест
    // (П9). Она не запускается, но в списке обязана остаться `outdated`, иначе её не обновят.
    if m.compatible(crate::VERSION) {
        let bin = dir.join(&m.bin);
        if !std::fs::symlink_metadata(&bin).map_err(|e| format!("{}: {e}", bin.display()))?.is_file() {
            return Err(format!("{} — не файл", bin.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use std::collections::BTreeMap;

    /// `<d>/<имя>/<версия>/` с манифестом и, если `bin`, файлом `bin`.
    fn put(d: &Path, home: &str, name: &str, version: &str, bin: bool) {
        let v = d.join(home).join(version);
        std::fs::create_dir_all(&v).unwrap();
        let mut m = crate::grant::manifest(&[]);
        m.name = name.parse().unwrap();
        m.version = version.into();
        std::fs::write(v.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        if bin {
            std::fs::write(v.join(&m.bin), "x").unwrap();
        }
    }

    fn link(d: &Path, name: &str, to: &str) {
        std::fs::create_dir_all(d.join(name)).unwrap();
        symlink(to, d.join(name).join("current")).unwrap();
    }

    /// Имя → каталог исправного или причина повреждённого.
    fn found(d: &Path) -> BTreeMap<String, Result<PathBuf, String>> {
        let list = find(d).unwrap().into_iter().map(|f| match f {
            Found::Ok(i) => {
                assert_eq!(i.source, Source::Disk);
                (i.manifest.name.to_string(), Ok(i.dir))
            }
            Found::Broken(b) => (b.name.to_string(), Err(b.reason)),
            Found::Foreign(f) => (f.name.to_string(), Err(format!("чужой контракт, версия {:?}", f.version))),
        });
        list.collect()
    }

    fn tree(d: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(d).unwrap().map(|e| e.unwrap()) {
            if e.file_type().unwrap().is_dir() {
                out.extend(tree(&e.path()));
            }
            out.push(e.path());
        }
        out.sort();
        out
    }

    // Мутации: `find` удаляет ненайденное; каталог без `current` — `Broken`; файл с именем модуля
    // — `Broken` (`ENOTDIR`) → красный.
    #[test]
    fn find_by_current_link() {
        let t = TmpDir::new("find");
        assert!(find(&t.join("none")).unwrap().is_empty());
        put(&t, "aa", "aa", crate::VERSION, true);
        link(&t, "aa", crate::VERSION);
        put(&t, "bb", "bb", "1.0", true);
        std::fs::write(t.join("junk"), "").unwrap();
        link(&t, "Bad-Name", "1.0");
        let before = tree(&t);
        assert_eq!(found(&t), BTreeMap::from([("aa".to_owned(), Ok(t.join("aa/current")))]));
        assert_eq!(tree(&t), before);
    }

    // Q11: своя версия, `bin` проверяется по номеру контракта; уборка каталог стороннего не трогает.
    // Мутация: сверять версию у всех → `x-cut` исправен, красный.
    #[test]
    fn find_third_party_by_contract() {
        let t = TmpDir::new("find");
        for (n, contract, bin) in [("x-ok", 1, true), ("x-cut", 1, false), ("x-old", 2, false)] {
            put(&t, n, "aa", "0.4.1", bin);
            let mf = t.join(n).join("0.4.1/manifest.json");
            let mut m = Manifest::parse(&std::fs::read(&mf).unwrap()).unwrap();
            m.name = n.parse().unwrap();
            (m.contract, m.author) = (Some(contract), Some("a".into()));
            std::fs::write(&mf, serde_json::to_vec(&m).unwrap()).unwrap();
            link(&t, n, "0.4.1");
        }
        let before = tree(&t);
        sweep(&t);
        assert_eq!(tree(&t), before);
        let mut got = found(&t);
        assert_eq!(got.remove("x-ok"), Some(Ok(t.join("x-ok/current"))));
        assert_eq!(got.remove("x-old"), Some(Ok(t.join("x-old/current"))));
        let why = got.remove("x-cut").unwrap().unwrap_err();
        assert!(why.contains("awgm-mod-hello"), "{why}");
    }

    // Q11: незнакомое поле чужого контракта — не порча, своего — порча; имя сверяется и здесь.
    // Мутации: без `Foreign::read` → `x-new` повреждён; без сверки имени → `x-alias` чужой; имя поля в
    // причине как есть — красный.
    #[test]
    fn find_foreign_contract_not_broken() {
        let t = TmpDir::new("find");
        for (home, name, contract) in [("x-new", "x-new", 2), ("x-own", "x-own", 1), ("x-alias", "x-new", 2)] {
            let v = t.join(home).join("2.0");
            std::fs::create_dir_all(&v).unwrap();
            let m = serde_json::json!({"name": name, "contract": contract, "version": "2.0", "colour\u{202e}": "red"});
            std::fs::write(v.join("manifest.json"), m.to_string()).unwrap();
            link(&t, home, "2.0");
        }
        let before = tree(&t);
        sweep(&t);
        let mut got = found(&t);
        assert_eq!(tree(&t), before);
        assert_eq!(got.remove("x-new"), Some(Err("чужой контракт, версия Some(\"2.0\")".to_owned())));
        assert_eq!(got.keys().collect::<Vec<_>>(), ["x-alias", "x-own"]);
        for (n, r) in got {
            let why = r.unwrap_err();
            assert!(why.starts_with("файлы компонента повреждены: ") && why.contains("colour\\u{202e}"), "{n}: {why}");
        }
    }

    // B14. Мутации: `metadata` вместо `symlink_metadata` у цели `current` → `ee` найден; проверять
    // `bin` у любой версии → `old` повреждён; не проверять вовсе → `cut` исправен; без сверки
    // одного компонента или имени → `cc`, `dd`, `hh` исправны — красный.
    #[test]
    fn find_broken_forms_b14() {
        let t = TmpDir::new("find");
        put(&t, "ok", "ok", crate::VERSION, true);
        link(&t, "ok", crate::VERSION);
        link(&t, "bb", "2.0");
        put(&t, "Bad", "cc", "1.0", true);
        link(&t, "cc", "../Bad/1.0");
        put(&t, "dd/a", "dd", "1.0", true);
        link(&t, "dd", "a/1.0");
        put(&t, "ee", "ee", "1.0", true);
        symlink("1.0", t.join("ee/link")).unwrap();
        link(&t, "ee", "link");
        std::fs::create_dir_all(t.join("gg/1.0")).unwrap();
        std::fs::write(t.join("gg/1.0/manifest.json"), "{").unwrap();
        link(&t, "gg", "1.0");
        put(&t, "hh", "cc", "1.0", true);
        link(&t, "hh", "1.0");
        put(&t, "cut", "cut", crate::VERSION, false);
        link(&t, "cut", crate::VERSION);
        put(&t, "old", "old", "0.9", false);
        link(&t, "old", "0.9");
        // Не ссылка: установлен, но негоден — не мусор.
        std::fs::create_dir_all(t.join("real/current")).unwrap();
        // Манифест разобран — версия известна. Мутации: `None` всем → `cut`, `hh`; версия — по имени
        // каталога → `gg` — красный.
        let versions: BTreeMap<_, _> = find(&t).unwrap().into_iter().filter_map(|f| if let Found::Broken(b) = f { Some((b.name.to_string(), b.version?)) } else { None }).collect();
        assert_eq!(versions, BTreeMap::from([("cut".to_owned(), crate::VERSION.to_owned()), ("hh".to_owned(), "1.0".to_owned())]));
        let mut got = found(&t);
        assert_eq!(got.remove("ok"), Some(Ok(t.join("ok/current"))));
        assert_eq!(got.remove("old"), Some(Ok(t.join("old/current"))));
        assert_eq!(got.keys().collect::<Vec<_>>(), ["bb", "cc", "cut", "dd", "ee", "gg", "hh", "real"]);
        for (n, r) in got {
            let why = r.expect_err(&n);
            assert!(why.starts_with("файлы компонента повреждены: "), "{n}: {why}");
        }
    }

    // Каталог не прочитался — не «модулей нет». Мутация: любой отказ — пусто → красный.
    #[test]
    fn find_unreadable_dir_is_error() {
        let t = TmpDir::new("find");
        std::fs::write(t.join("modules"), "").unwrap();
        assert_eq!(find(&t.join("modules")).unwrap_err().kind(), ErrorKind::NotADirectory);
    }
    // B16. Мутация на каждый вид мусора (в `remove` пропуск пути по имени): `.new`, `.archive`,
    // `0.9`, `origin.json`, `.staging`, `junk`, `Bad-Name`; `bb` — без удаления каталога без
    // `current` → красный.
    #[test]
    fn sweep_removes_garbage_b16() {
        let t = TmpDir::new("sweep");
        put(&t, "aa", "aa", "1.0", false);
        link(&t, "aa", "1.0");
        for dir in ["aa/.new", "aa/0.9", ".staging", "bb/1.0", "Bad-Name"] {
            std::fs::create_dir_all(t.join(dir)).unwrap();
            std::fs::write(t.join(dir).join("x"), "x").unwrap();
        }
        for f in ["aa/.archive", "aa/origin.json", "junk"] {
            std::fs::write(t.join(f), "x").unwrap();
        }
        sweep(&t);
        let want = ["aa", "aa/1.0", "aa/1.0/manifest.json", "aa/current"];
        let got: Vec<_> = tree(&t).iter().map(|p| p.strip_prefix(&*t).unwrap().to_str().unwrap().to_owned()).collect();
        assert_eq!(got, want);
        assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("1.0"));
    }

    // B14, не B16: ссылка есть — модуль установлен, пусть и цель пропала. Мутация: `stat` вместо
    // `lstat` у `current` → каталог снесён целиком, красный.
    #[test]
    fn sweep_keeps_dangling_link() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", "2.0");
        std::fs::create_dir_all(t.join("aa/0.9")).unwrap();
        sweep(&t);
        assert_eq!(tree(&t), [t.join("aa"), t.join("aa/current")]);
        assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("2.0"));
    }

    // Остатки установки — и у модуля с необычным `current`; прочее у него цело. Мутация: без
    // `discard` → `.new` и `.archive` на месте, красный.
    #[test]
    fn sweep_clears_leftovers_of_unfit_current_b16() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", "../zz/1.0");
        std::fs::create_dir_all(t.join("bb/current")).unwrap();
        link(&t, "cc", "1.0");
        symlink("1.0-real", t.join("cc/1.0")).unwrap();
        for d in ["aa", "bb", "cc"] {
            std::fs::write(t.join(d).join("junk"), "x").unwrap();
        }
        let before = tree(&t);
        for d in ["aa", "bb", "cc"] {
            std::fs::create_dir_all(t.join(d).join(".new/half")).unwrap();
            std::fs::write(t.join(d).join(".archive"), "x").unwrap();
        }
        sweep(&t);
        assert_eq!(tree(&t), before);
    }

    // Цель — имя целиком: `1`, `1.0.1`, `10` рядом с `1.0` — мусор. Мутация: сравнение по
    // префиксу имени → остаются `1.0.1` и `1.0.old`, красный.
    #[test]
    fn sweep_keeps_exactly_the_target() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", "1.0");
        for v in ["1", "1.0", "1.0.1", "10", "1.0.old"] {
            std::fs::create_dir_all(t.join("aa").join(v)).unwrap();
        }
        sweep(&t);
        assert_eq!(tree(&t), [t.join("aa"), t.join("aa/1.0"), t.join("aa/current")]);
    }

    // Наружу уборка не заходит: ссылка удаляется как ссылка. Мутация: `remove` идёт по
    // `canonicalize` → содержимое `out` стёрто, красный.
    #[test]
    fn sweep_does_not_follow_links() {
        let t = TmpDir::new("sweep");
        std::fs::create_dir_all(t.join("out/sub")).unwrap();
        std::fs::write(t.join("out/sub/keep"), "k").unwrap();
        std::fs::create_dir_all(t.join("modules")).unwrap();
        let m = t.join("modules");
        symlink("../out", m.join("ev")).unwrap();
        symlink("../out", m.join("Bad-Name")).unwrap();
        put(&m, "aa", "aa", "1.0", false);
        link(&m, "aa", "1.0");
        symlink("../../out", m.join("aa/dir")).unwrap();
        symlink("../../out/sub/keep", m.join("aa/file")).unwrap();
        sweep(&m);
        assert_eq!(std::fs::read(t.join("out/sub/keep")).unwrap(), b"k");
        let got: Vec<_> = tree(&m).iter().map(|p| p.strip_prefix(&m).unwrap().to_str().unwrap().to_owned()).collect();
        assert_eq!(got, ["aa", "aa/1.0", "aa/1.0/manifest.json", "aa/current"]);
    }

    // `current` не ссылка или цель не каталог рядом — что цело, неизвестно: каталог не трогается.
    // Мутации: без проверки «не ссылка» → у `cc` стёрт `junk`; без проверки одного компонента →
    // стёрты `junk` у `aa` и `bb`, красный.
    #[test]
    fn sweep_leaves_unfit_current_alone() {
        let t = TmpDir::new("sweep");
        std::fs::create_dir_all(t.join("zz/1.0")).unwrap();
        link(&t, "zz", "1.0");
        link(&t, "aa", "../zz/1.0");
        link(&t, "bb", "/nowhere/1.0");
        link(&t, "dd", "./1.0");
        std::fs::create_dir_all(t.join("cc/current")).unwrap();
        for d in ["aa", "bb", "cc", "dd"] {
            std::fs::write(t.join(d).join("junk"), "x").unwrap();
        }
        let before = tree(&t);
        crate::log::take_lines();
        sweep(&t);
        assert_eq!(tree(&t), before);
        // Негодность этих модулей уже в журнале от `find` (B14): уборка молчит.
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());
    }

    // Не `ENOENT` от `lstat` — не «без ссылки»: каталог цел, отказ в журнале. Мутация:
    // любая ошибка `lstat` — снос каталога → красный. Под root прав не отнять: тест пуст.
    #[test]
    fn sweep_lstat_failure_keeps_dir() {
        use std::os::unix::fs::PermissionsExt;
        let t = TmpDir::new("sweep");
        link(&t, "aa", "1.0");
        std::fs::write(t.join("aa/junk"), "x").unwrap();
        std::fs::set_permissions(t.join("aa"), std::fs::Permissions::from_mode(0o600)).unwrap();
        let denied = std::fs::symlink_metadata(t.join("aa/current")).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied);
        crate::log::take_lines();
        if denied {
            sweep(&t);
        }
        std::fs::set_permissions(t.join("aa"), std::fs::Permissions::from_mode(0o755)).unwrap();
        if denied {
            assert_eq!(tree(&t), [t.join("aa"), t.join("aa/current"), t.join("aa/junk")]);
            let lines = crate::log::take_lines();
            assert!(lines.iter().any(|l| l.starts_with("E уборка ") && l.contains("aa/current")), "{lines:?}");
        }
    }

    // Отказ удаления одного пути пишется в журнал и не прерывает остальное. Мутация: `return`
    // после первого отказа → строк `E` одна вместо трёх, красный (при любом порядке readdir).
    // Под root прав не отнять: тест выходит до `sweep`.
    #[test]
    fn sweep_removal_failure_logged_and_continues() {
        use std::os::unix::fs::PermissionsExt;
        let t = TmpDir::new("sweep");
        link(&t, "aa", "1.0");
        std::fs::create_dir_all(t.join("aa/1.0")).unwrap();
        let ro: Vec<_> = (0..3).map(|i| t.join(format!("aa/ro{i}"))).collect();
        for d in &ro {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("x"), "x").unwrap();
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        if std::fs::File::create(ro[0].join("y")).is_ok() {
            for d in &ro {
                std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            return;
        }
        for i in 0..2 {
            std::fs::write(t.join(format!("aa/j{i}")), "x").unwrap();
        }
        crate::log::take_lines();
        sweep(&t);
        let lines = crate::log::take_lines();
        for d in &ro {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert_eq!(tree(&t).iter().filter(|p| p.file_name().is_some_and(|n| n.to_str().unwrap().starts_with('j'))).count(), 0);
        let e: Vec<_> = lines.iter().filter(|l| l.starts_with("E уборка ")).collect();
        assert_eq!(e.len(), 3, "{lines:?}");
        for d in &ro {
            assert!(e.iter().any(|l| l.contains(&d.display().to_string())), "{lines:?}");
        }
    }

    // Корень уборки — ссылка на чужой каталог: не разыменовывается, `W`, чужое цело. Мутация:
    // проверка корня снята → чужие файлы и каталоги стёрты, красный.
    #[test]
    fn sweep_root_link_untouched() {
        let t = TmpDir::new("sweep");
        std::fs::create_dir_all(t.join("out/Bad-Name")).unwrap();
        std::fs::write(t.join("out/junk"), "x").unwrap();
        symlink("out", t.join("modules")).unwrap();
        crate::log::take_lines();
        sweep(&t.join("modules"));
        assert_eq!(tree(&t.join("out")), [t.join("out/Bad-Name"), t.join("out/junk")]);
        let lines = crate::log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("W уборка "), "{lines:?}");
    }

    // Цель `current` — ссылка или она сама: стирать нечем, не разыменовывая, — каталог цел.
    // Мутация: `lstat` цели снят → стёрт `1.0-real` у `aa`, все версии у `bb`, красный.
    #[test]
    fn sweep_target_is_link_leaves_dir_alone() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", "1.0");
        std::fs::create_dir_all(t.join("aa/1.0-real")).unwrap();
        symlink("1.0-real", t.join("aa/1.0")).unwrap();
        link(&t, "bb", "current");
        std::fs::create_dir_all(t.join("bb/1.0")).unwrap();
        let before = tree(&t);
        crate::log::take_lines();
        sweep(&t);
        assert_eq!(tree(&t), before);
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());
    }

    // Иной отказ `lstat` цели (имя длиннее NAME_MAX) — `E` и каталог цел. Мутация: любой отказ
    // как `ENOENT` → `junk` стёрт, красный.
    #[test]
    fn sweep_target_lstat_failure_keeps_dir() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", &"x".repeat(300));
        std::fs::write(t.join("aa/junk"), "x").unwrap();
        let before = tree(&t);
        crate::log::take_lines();
        sweep(&t);
        assert_eq!(tree(&t), before);
        let lines = crate::log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("E уборка "), "{lines:?}");
    }

    // Каталога модулей нет — тихо. Мутация: `NotFound` как отказ → строка `E`, красный.
    #[test]
    fn sweep_missing_dir_is_silent() {
        let t = TmpDir::new("sweep");
        crate::log::take_lines();
        sweep(&t.join("none"));
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());
    }

    // Q3. Мутации: без сверки цифр → `5-` или `ab-`; без `-` после имени → `aab`; любой каталог, не
    // только `*.d` → `keep`; каталог с таким именем как файл → отказ — красный.
    #[test]
    fn remove_hook_files_exact_prefix() {
        let t = TmpDir::new("ndm");
        let aa: ModuleName = "aa".parse().unwrap();
        assert_eq!(remove_hook_files(&t.join("none"), Some(&aa)).unwrap(), Vec::<PathBuf>::new());
        for d in ["netfilter.d", "wan.d", "keep", "wan.d/50-awgm-aa-dir"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        std::fs::write(t.join("file.d"), "").unwrap();
        let ours = ["netfilter.d/50-awgm-aa-x.sh", "wan.d/07-awgm-aa-y.sh"];
        let others = ["50-awgm-aab-x.sh", "50-awgm-core.sh", "5-awgm-aa-x.sh", "ab-awgm-aa-x.sh", "500-awgm-aa-x.sh", "50-awgm-aa.sh"];
        for f in ours.iter().map(|f| t.join(f)).chain(others.iter().map(|f| t.join("netfilter.d").join(f))).chain([t.join("keep/50-awgm-aa-x.sh")]) {
            std::fs::write(f, "x").unwrap();
        }
        let before = tree(&t);
        let mut gone = remove_hook_files(&t, Some(&aa)).unwrap();
        gone.sort();
        assert_eq!(gone, ours.map(|f| t.join(f)));
        let want: Vec<PathBuf> = before.into_iter().filter(|p| !gone.contains(p)).collect();
        assert_eq!(tree(&t), want);
        // Любой модуль: скрипт ядра `50-awgm-core.sh` — не модульный.
        assert_eq!(remove_hook_files(&t, None).unwrap(), [t.join("netfilter.d/50-awgm-aab-x.sh")]);
        assert_eq!(tree(&t).len(), want.len() - 1);
    }

    // Q14: дефис в имени стороннего модуля. Мутации: имя до первого `-` → свои файлы целы; имя по
    // префиксу строки → `x-foo2` снесён — красный.
    #[test]
    fn remove_hook_files_third_party() {
        let t = TmpDir::new("ndm");
        std::fs::create_dir(t.join("wan.d")).unwrap();
        let f = |n: &str| t.join("wan.d").join(n);
        let all = ["50-awgm-x-foo-a.sh", "51-awgm-x-foo-b-c.sh", "50-awgm-x-foo2-a.sh", "50-awgm-foo-a.sh", "50-awgm-x-foo.sh", "50-awgm-x-.sh", "50-awgm-x.sh"];
        all.iter().for_each(|n| std::fs::write(f(n), "x").unwrap());
        let sorted = |m: Option<&str>| {
            let mut v = remove_hook_files(&t, m.map(|m| m.parse().unwrap()).as_ref()).unwrap();
            v.sort();
            v
        };
        assert_eq!(sorted(Some("x-foo")), [f(all[0]), f(all[1])]);
        assert_eq!(sorted(Some("foo")), [f("50-awgm-foo-a.sh")]);
        assert_eq!(sorted(None), [f("50-awgm-x-foo2-a.sh")]);
        assert_eq!(tree(&t).len(), 1 + 3);
    }

    // Отказ называет путь и остальное не держит. Мутация: выход на первом отказе → файл второго
    // каталога цел (порядок чтения каталогов случаен: закрыты два из трёх); отказ проглочен →
    // `Ok` — красный. Под root прав не отнять: тест пуст.
    #[test]
    fn remove_hook_files_failure_named_and_continues() {
        use std::os::unix::fs::PermissionsExt;
        let t = TmpDir::new("ndm");
        for d in ["a.d", "b.d", "c.d"] {
            std::fs::create_dir(t.join(d)).unwrap();
            std::fs::write(t.join(d).join("50-awgm-aa-x"), "").unwrap();
        }
        let mode = |m| ["a.d", "c.d"].iter().for_each(|d| std::fs::set_permissions(t.join(d), std::fs::Permissions::from_mode(m)).unwrap());
        mode(0o500);
        let root = std::fs::File::create(t.join("a.d/y")).is_ok();
        let r = remove_hook_files(&t, Some(&"aa".parse().unwrap()));
        mode(0o700);
        if !root {
            assert!(r.unwrap_err().to_string().contains(".d/50-awgm-aa-x"));
            assert!(!t.join("b.d/50-awgm-aa-x").exists() && t.join("a.d/50-awgm-aa-x").exists());
        }
    }

    fn catalog_json(version: &str, url: &str) -> String {
        let h = "0".repeat(64);
        serde_json::json!({"version": version, "modules": [{
            "name": "aa", "title": {"ru": "А", "en": "A"}, "description": {"ru": "", "en": ""}, "group": "system", "requires": [],
            "archives": {"mipsel": {"url": url, "size": 1, "unpackedSize": 1, "sha256": h}}
        }]})
        .to_string()
    }

    fn load(t: &TmpDir, body: &str) -> (usize, Vec<String>) {
        std::fs::write(t.join("catalog.json"), body).unwrap();
        crate::log::take_lines();
        let c = load_catalog(&t.join("catalog.json"));
        (c.modules.len(), crate::log::take_lines())
    }

    // П10. Мутации: отсутствие файла — `E`; битый — молча; версия не сверяется; годный не
    // отдаётся; чтение каталога вместо файла — молча → красный.
    #[test]
    fn catalog_missing_empty_broken_p10() {
        let t = TmpDir::new("cat");
        crate::log::take_lines();
        assert_eq!(load_catalog(&t.join("catalog.json")).modules.len(), 0);
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());

        let (n, lines) = load(&t, &catalog_json(crate::VERSION, "https://h/a.tar.zst"));
        assert_eq!((n, lines), (1, vec![]));

        let (n, lines) = load(&t, "{");
        assert_eq!(n, 0);
        assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("catalog.json"), "{lines:?}");

        let (n, lines) = load(&t, &catalog_json("0.0.1", "https://h/a.tar.zst"));
        assert_eq!(n, 0);
        assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("0.0.1"), "{lines:?}");

        std::fs::remove_file(t.join("catalog.json")).unwrap();
        std::fs::create_dir(t.join("catalog.json")).unwrap();
        crate::log::take_lines();
        assert_eq!(load_catalog(&t.join("catalog.json")).modules.len(), 0);
        let lines = crate::log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска "), "{lines:?}");
    }

    // П3: выпускное ядро отвергает каталог с `file:///` целиком, и ссылки в журнале нет.
    // Мутация: проверка снята → каталог принят, красный.
    #[cfg(not(feature = "dev"))]
    #[test]
    fn catalog_file_url_refused_in_release() {
        let t = TmpDir::new("cat");
        let (n, lines) = load(&t, &catalog_json(crate::VERSION, "file:///opt/secret/a.tar.zst"));
        assert_eq!(n, 0);
        assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("aa"), "{lines:?}");
        // По концу строки отказ узнаёт `awgm-devkit up`.
        assert!(lines[0].ends_with(FILE_URL_DEV_ONLY), "{lines:?}");
        assert!(!lines[0].contains("secret"), "{lines:?}");

        // То же у стороннего из списка (B29). Мутация: `external` не смотреть → красный.
        let mut c: serde_json::Value = serde_json::from_str(&catalog_json(crate::VERSION, "https://h/a.tar.zst")).unwrap();
        c["external"] = serde_json::json!([{"name": "x-bb", "title": {"ru": "т", "en": "t"}, "description": {"ru": "", "en": ""},
            "group": "system", "author": "a", "archives": {"mipsel": "file:///opt/secret/b.tar.zst"}}]);
        let (n, lines) = load(&t, &c.to_string());
        assert_eq!(n, 0);
        assert!(lines.len() == 1 && lines[0].contains("x-bb") && lines[0].ends_with(FILE_URL_DEV_ONLY), "{lines:?}");
        assert!(!lines[0].contains("secret"), "{lines:?}");
    }

    // Мутация: `file:///` отвергается и в dev-сборке → красный.
    #[cfg(feature = "dev")]
    #[test]
    fn catalog_file_url_accepted_in_dev() {
        let t = TmpDir::new("cat");
        let (n, lines) = load(&t, &catalog_json(crate::VERSION, "file:///opt/a.tar.zst"));
        assert_eq!((n, lines), (1, vec![]));
    }

    // B9, П8. Мутации: запас не прибавлен; архив на ubifs тоже делится; `manifest.json` входит в
    // срез; вложенные файлы не считаются; имена вниз по пути не ищутся → красный.
    #[test]
    fn space_need_freed_and_nearest_parent_b9() {
        assert_eq!(need(10, 100, false), 110 + SPACE_RESERVE);
        assert_eq!(need(10, 100, true), 60 + SPACE_RESERVE);
        let t = TmpDir::new("space");
        std::fs::create_dir_all(t.join("a/v/ui")).unwrap();
        for (f, n) in [("a/v/manifest.json", 500), ("a/v/bin", 30), ("a/v/ui/manifest.json", 70)] {
            std::fs::write(t.join(f), vec![0; n]).unwrap();
        }
        symlink(t.join("a/v/bin"), t.join("link")).unwrap();
        assert_eq!((freed(&t.join("a/v"), false), freed(&t.join("a/v"), true)), (100, 50));
        assert_eq!(freed(&t.join("none"), false), 0);
        let (n, ubifs) = free_space(&t.join("a/b/c")).unwrap();
        assert!(n > 0 && !ubifs);
        assert_eq!(free_space(&t.join("a/v/bin/x")), None);
    }

    // П8. Мутации: без вложенных → 400; без деления на ubifs → 1000 — красный.
    #[test]
    fn occupied_counts_tree_and_halves_on_ubifs() {
        let t = TmpDir::new("occupied");
        std::fs::create_dir_all(t.join("v/ui/_app")).unwrap();
        for (f, n) in [("v/manifest.json", 100), ("v/bin", 300), ("v/ui/_app/a.js", 600)] {
            std::fs::write(t.join(f), vec![0; n]).unwrap();
        }
        assert_eq!((occupied(&t.join("v"), false), occupied(&t.join("v"), true)), (1000, 500));
        assert_eq!(occupied(&t.join("none"), false), 0);
    }

    /// Каталог с манифестом `aa` (`bin` и исполнитель `sub/ex`) и копиями `/bin/true` без права
    /// на запуск.
    fn unpacked(t: &TmpDir) -> PathBuf {
        let d = t.join("new");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        let mut m = crate::grant::manifest(&[]);
        m.name = "aa".parse().unwrap();
        m.executors = vec![awgm_proto::manifest::Executor { name: "ex".into(), path: "sub/ex".into() }];
        std::fs::write(d.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        for b in [d.join(&m.bin), d.join("sub/ex")] {
            std::fs::copy("/bin/true", &b).unwrap();
            std::fs::set_permissions(b, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        d
    }

    // B8. Мутации: не смотреть `e_machine`, `EI_DATA`, `EI_CLASS`; исполнителей не проверять;
    // права не ставить → красный.
    #[test]
    fn accept_checks_binaries_b8() {
        let t = TmpDir::new("accept");
        let aa: ModuleName = "aa".parse().unwrap();
        for bin in ["awgm-mod-hello", "sub/ex"] {
            let d = unpacked(&t);
            let p = d.join(bin);
            let elf = std::fs::read(&p).unwrap();
            let refused = |why: &str| {
                let e = accept(&d, Some(&aa), ARCH).expect_err(why);
                assert!(e.code == Code::BadArchive && e.why.contains(&p.display().to_string()), "{why}: {e:?}");
            };
            let with = |at: usize, x: u8| {
                let mut b = elf.clone();
                b[at] ^= x;
                std::fs::write(&p, b).unwrap();
            };
            std::fs::remove_file(&p).unwrap();
            refused("нет");
            std::fs::create_dir(&p).unwrap();
            refused("каталог");
            std::fs::remove_dir(&p).unwrap();
            symlink("/bin/true", &p).unwrap();
            refused("ссылка");
            std::fs::remove_file(&p).unwrap();
            std::fs::write(&p, "").unwrap();
            refused("0 байт");
            std::fs::write(&p, "#!/bin/sh\nexit 0 # длиннее заголовка\n").unwrap();
            refused("текст");
            for (at, x) in [(0, 1), (4, 3), (5, 3), (18, 1), (19, 1)] {
                with(at, x);
                refused(&format!("байт {at}"));
            }
            with(0, 0);
            let m = accept(&d, Some(&aa), ARCH).unwrap();
            assert_eq!(m.name, aa);
            let mode = |f: &Path| std::fs::metadata(f).unwrap().permissions().mode() & 0o7777;
            assert_eq!((mode(&p), mode(&d.join("manifest.json"))), (0o755, 0o644));
            assert!(accept(&d, Some(&aa), "mipsel").is_err() && accept(&d, Some(&aa), "sparc").is_err());
        }
    }

    // Q11, Q14: `None` — сторонний. Мутации: предел манифеста не проверяется → «манифест: EOF»;
    // чужой контракт у модуля каталога — `version_mismatch` → красный.
    #[test]
    fn accept_third_party() {
        let t = TmpDir::new("accept");
        let d = unpacked(&t);
        let mf = d.join("manifest.json");
        let aa: ModuleName = "aa".parse().unwrap();
        let own = std::fs::read(&mf).unwrap();
        let e = accept(&d, None, ARCH).unwrap_err();
        assert!(e.code == Code::BadArchive && e.why.contains("имя aa"), "{e:?}");
        let mut m = Manifest::parse(&own).unwrap();
        (m.name, m.version, m.contract, m.author) = ("x-foo".parse().unwrap(), "0.4.1".into(), Some(1), Some("a".into()));
        let put = |m: &Manifest, pad: usize| {
            let mut b = serde_json::to_vec(m).unwrap();
            b.resize(pad.max(b.len()), b' ');
            std::fs::write(&mf, b).unwrap();
        };
        put(&m, MANIFEST_MAX as usize);
        assert_eq!(accept(&d, None, ARCH).unwrap(), m);
        put(&m, MANIFEST_MAX as usize + 1);
        let e = accept(&d, None, ARCH).unwrap_err();
        assert!(e.code == Code::BadArchive && e.why.contains("больше 65536 байт"), "{e:?}");
        m.requires.kmod = true;
        put(&m, 0);
        let e = accept(&d, None, ARCH).unwrap_err();
        assert_eq!((e.code, e.why.as_str(), e.name.as_ref()), (Code::BadArchive, "компоненту нужен модуль ядра роутера: это не поддерживается", Some(&m.name)));
        m.requires.kmod = false;
        // Имя известно и у негодных файлов, и у чужого контракта — раньше, чем смотрятся бинари.
        std::fs::remove_file(d.join("sub/ex")).unwrap();
        put(&m, 0);
        let e = accept(&d, None, ARCH).unwrap_err();
        assert_eq!((e.code, e.name.as_ref()), (Code::BadArchive, Some(&m.name)), "{e:?}");
        m.contract = Some(2);
        put(&m, 0);
        let e = accept(&d, None, ARCH).unwrap_err();
        assert_eq!((e.code, e.why, e.name.as_ref()), (Code::VersionMismatch, wrong_contract(), Some(&m.name)));
        let loose = r#"{"name": "x-foo", "contract": 2, "colour": 1}"#;
        std::fs::write(&mf, loose).unwrap();
        assert_eq!(accept(&d, None, ARCH).unwrap_err().code, Code::VersionMismatch);
        // Модуль каталога контрактом не меряется.
        assert_eq!(accept(&d, Some(&aa), ARCH).unwrap_err().code, Code::BadArchive);
    }

    // Заголовки роутерных архитектур. Мутация: перепутан порядок байт у `mips` → красный.
    #[test]
    fn accept_elf_header_per_arch() {
        let hdr = |class: u8, data: u8, machine: [u8; 2]| {
            let mut h = [0u8; 20];
            h[..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', class, data]);
            h[18..].copy_from_slice(&machine);
            h
        };
        let all = [("mipsel", hdr(1, 1, [8, 0])), ("mips", hdr(1, 2, [0, 8])), ("aarch64", hdr(2, 1, [183, 0])), ("x86_64", hdr(2, 1, [62, 0]))];
        for (a, _) in all {
            for (b, h) in all {
                assert_eq!(is_elf(&h, a), a == b, "{a} {b}");
            }
        }
    }

    // Мутации: оставшаяся `.current` не убирается → `EEXIST`; ссылка пишется на место `current`
    // удалением → при помехе её нет — красный.
    #[test]
    fn swap_current_replaces_link_atomically() {
        let t = TmpDir::new("swap");
        let aa: ModuleName = "aa".parse().unwrap();
        link(&t, "aa", "1.0");
        symlink("0.1", t.join("aa/.current")).unwrap();
        swap_current(&t, &aa, "2.0").unwrap();
        assert_eq!(tree(&t), [t.join("aa"), t.join("aa/current")]);
        assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("2.0"));
        std::fs::create_dir(t.join("aa/.current")).unwrap();
        assert!(swap_current(&t, &aa, "3.0").unwrap_err().to_string().contains(".current"));
        assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("2.0"));
    }

    // Каталог не открыть — до `fsync` дело не дошло. Та же версия уже на месте: `W`, она остаётся.
    // Другая: ссылка не менялась, новый каталог убран. Мутация: отказ и при той же версии → годный
    // каталог удалён, красный. Под root прав не отнять: тест пуст.
    #[test]
    fn place_sync_failure_keeps_same_version() {
        let aa: ModuleName = "aa".parse().unwrap();
        for v in ["1.0", "2.0"] {
            let t = TmpDir::new("place");
            put(&t, "aa", "aa", "1.0", false);
            link(&t, "aa", "1.0");
            let home = t.join("aa");
            std::fs::create_dir(home.join(NEW)).unwrap();
            std::fs::write(home.join(NEW).join("fresh"), "").unwrap();
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o300)).unwrap();
            let denied = std::fs::File::open(&home).is_err();
            crate::log::take_lines();
            let r = place(&t, &aa, v, &t.join("aa").join(NEW));
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
            if denied {
                assert_eq!((r.is_ok(), home.join(v).join("fresh").exists()), (v == "1.0", v == "1.0"), "{v}: {r:?}");
                assert_eq!(std::fs::read_link(home.join("current")).unwrap(), Path::new("1.0"));
                assert_eq!(home.join("1.0/manifest.json").exists(), v == "2.0");
                let warned = crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("fsync"));
                assert_eq!(warned, v == "1.0");
            }
        }
    }

    // Та же версия. Новый каталог не встал (его нет) — прежний цел. Встал — отложенный стёрт. Мутации:
    // прежний стереть раньше или не вернуть; не стирать отложенный → красный.
    #[test]
    fn place_same_version_failure_keeps_old_dir() {
        let t = TmpDir::new("place");
        let aa: ModuleName = "aa".parse().unwrap();
        put(&t, "aa", "aa", "1.0", true);
        link(&t, "aa", "1.0");
        let (home, before) = (t.join("aa"), tree(&t));
        let e = place(&t, &aa, "1.0", &home.join(NEW)).unwrap_err();
        assert!(e.kind() == ErrorKind::NotFound && e.to_string().contains("aa/1.0"), "{e}");
        assert_eq!(tree(&t), before);
        std::fs::create_dir(home.join(NEW)).unwrap();
        std::fs::write(home.join(NEW).join("fresh"), "").unwrap();
        place(&t, &aa, "1.0", &home.join(NEW)).unwrap();
        assert_eq!(tree(&home), [home.join("1.0"), home.join("1.0/fresh"), home.join("current")]);
    }

    // Срез обрывается на `bin` (не удалить): остальное цело. Так обрыв питания посреди среза не
    // оставляет модуль, который `find` счёл бы целым. Мутация: удалять в порядке каталога →
    // `ui` стёрт, красный.
    #[test]
    fn strip_removes_bin_first() {
        let t = TmpDir::new("strip");
        put(&t, "aa", "aa", crate::VERSION, true);
        let v = t.join("aa").join(crate::VERSION);
        std::fs::create_dir(v.join("ui")).unwrap();
        strip(&v).unwrap();
        assert_eq!(tree(&v), [v.join("manifest.json")]);
        std::fs::create_dir_all(v.join("awgm-mod-hello/x")).unwrap();
        for i in 0..8 {
            std::fs::write(v.join(format!("f{i}")), "").unwrap();
        }
        let before = tree(&v);
        assert!(strip(&v).is_err());
        assert_eq!(tree(&v), before);
    }
}
