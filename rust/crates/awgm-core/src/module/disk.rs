//! Установленные модули на диске (B2, B3): `<каталог>/<имя>/<версия>/` и ссылка `current` на
//! версию. Модуль установлен, когда ссылка есть; годны ли его файлы — отдельный вопрос (B14).

mod catalog;
mod sweep;
mod space;
mod accept;
mod layout;
mod find;
mod reuse;

use space::*;
#[cfg(test)]
use accept::*;
use layout::*;

pub(super) use sweep::{remove, remove_current, remove_data};
pub(super) use layout::{make_home, current_dir, strip, place, discard, check_layout};
pub(super) use find::inspect;
pub(super) use reuse::{gather, merge};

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

use super::{Broken, Found, Installed, NO_KMOD, Source, misfit_text};
use crate::log;

pub use catalog::{empty_catalog, load_catalog};
pub use sweep::{sweep, remove_modules, remove_hook_files, try_remove};
pub(crate) use layout::{at, create_upload};
pub use space::{need, packed, freed, occupied, resumable, free_space};
pub use accept::accept;
pub use find::find;
pub use reuse::reusable;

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
pub(super) const OLD: &str = ".old";
/// Файлы стоящей версии для новой, пока качается облегчённый архив (`gather`).
pub(super) const REUSE: &str = ".reuse";

/// Каталог неподтверждённого стороннего модуля в каталоге модулей (B27): `archive` и `tree`. Именем
/// модуля быть не может, старт ядра его стирает (`sweep`).
pub(super) const STAGING: &str = ".staging";
/// Временный файл потоковой загрузки стороннего архива (`POST /api/modules/probe-file`); старт ядра
/// стирает его вместе с прочими остатками (`sweep`).
pub(super) const UPLOAD: &str = ".upload";

/// Манифест из архива ядро держит в памяти целиком.
const MANIFEST_MAX: u64 = 64 << 10;

/// Откуда взят сторонний модуль: `<версия>/origin.json`, 0600 (П17, B28). В ссылке бывает ключ —
/// `Debug` нет намеренно. При установке из локального файла `url` отсутствует.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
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

#[cfg(test)]
mod tests {
    mod find;
    mod sweep;
    mod remove;
    mod accept;
    use find::*;
    use super::*;
    use crate::testutil::TmpDir;
    use awgm_proto::manifest::Misfit;
    use std::collections::BTreeMap;

    /// `<d>/<имя>/<версия>/` с манифестом и, если `bin`, файлом `bin`.
    pub(super) fn put(d: &Path, home: &str, name: &str, version: &str, bin: bool) {
        let v = d.join(home).join(version);
        std::fs::create_dir_all(&v).unwrap();
        let mut m = crate::grant::manifest(&[]);
        m.name = name.parse().unwrap();
        m.version = version.into();
        // Прочие версии — как у бет 3–6: без номера контракта.
        m.contract = m.contract.filter(|_| version == crate::VERSION);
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
}
