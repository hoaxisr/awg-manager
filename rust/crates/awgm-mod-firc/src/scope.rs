//! `awgm-mod-firc backup-scope` (`MODULES.md` §4, B30): отвечает ядру, можно ли читать и писать
//! настройки `fircd`, и печатает версию пакета — ими занимается только FIRC под управлением AWGM.

use std::cmp::Ordering;
use std::path::Path;

use awgm_proto::env::{BACKUP_VERSION, Env};
use awgm_proto::opkg::compare_versions;
use awgm_proto::{exit, log};

use crate::data::{Data, FIRC_SCHEMA, Owner};
use crate::package::{MINIMUM_VERSION, PackageInfo, UnsupportedReason, detect};
use crate::pkgops::PackageOps;

const REFUSED: u8 = 1;

/// Код выхода; версия — единственная строка stdout.
pub async fn scope(get: impl Fn(&str) -> Option<String>) -> u8 {
    match scope_at(Path::new("/"), get) {
        Ok(version) => {
            if let Some(v) = version {
                use std::io::Write;
                // Не прочитали — копия останется без версии.
                let _ = writeln!(std::io::stdout(), "{v}");
            }
            exit::OK
        }
        Err(e) => {
            log::error(e);
            REFUSED
        }
    }
}

/// Версия пакета, если он стоит; `Err` — настройки не наши или из копии их брать нельзя.
fn scope_at(root: &Path, get: impl Fn(&str) -> Option<String>) -> Result<Option<String>, String> {
    let archived = get(BACKUP_VERSION);
    let env = Env::read(get)?;
    let store = awgm_store::load::<Data>(env.data_file, FIRC_SCHEMA, |w| log::warn(w)).map_err(|e| e.to_string())?;
    let data = store.get();
    if data.pending.is_some() {
        return Err("передача FIRC не закончена".to_owned());
    }
    if data.owner != Owner::Awgm {
        return Err("FIRC работает отдельно от AWG Manager".to_owned());
    }
    // Пакет, который ставится, пишет свои файлы сам, и версия ещё не та.
    if PackageOps::installing_at(root)? {
        return Err("opkg ещё ставит пакет FIRC".to_owned());
    }
    let installed = match detect(root, MINIMUM_VERSION).map_err(|e| e.to_string())? {
        PackageInfo::Ready { version } | PackageInfo::Unsupported(UnsupportedReason::VersionBelowMinimum { version, .. }) => Some(version).filter(|v| !v.is_empty()),
        PackageInfo::Absent | PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { .. }) => None,
    };
    match (&archived, &installed) {
        (Some(x), Some(y)) if compare_versions(y, x) == Ordering::Less => Err(format!("в копии настройки FIRC более новой версии ({x}), на роутере {y}")),
        (Some(x), None) => Err(format!("в копии настройки FIRC версии {x}, а на роутере пакета FIRC нет")),
        _ => Ok(installed),
    }
}

#[cfg(test)]
#[path = "scope_tests.rs"]
mod tests;
