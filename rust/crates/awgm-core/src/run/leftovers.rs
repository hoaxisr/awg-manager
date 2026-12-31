//! Остатки пакета на диске (package.md B21): снимает `cleanup`, когда остальное уже снято.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use awgm_proto::RUN_DIR;
use awgm_proto::package::{self, CATALOG_FILE, KMOD_DIR, UI_DIR};

use crate::args::under;
use crate::log;
use crate::module::disk::{at, try_remove};
use crate::sys::flock;
use crate::sys::process::files_in_args;

pub(crate) const OPKG_INFO: &str = "/opt/lib/opkg/info";
pub(crate) const CORE_BIN: &str = "/opt/bin/awgm-core";
pub(crate) const INIT: &str = "/opt/etc/init.d/S99awgm";

/// Файлы пакета вне `PACKAGE_DIRS`. Состав IPK с ними сверяет `scripts/build-ipk.test.sh`.
pub const PACKAGE_FILES: &[&str] = &[CORE_BIN, "/opt/bin/awgm-fetch", "/opt/sbin/awg", INIT, CATALOG_FILE, "/opt/lib/awgm/panel-terminal.sh"];
/// Каталоги, где всё — из пакета.
pub const PACKAGE_DIRS: &[&str] = &[KMOD_DIR, UI_DIR];

/// Под `root` (`--sys-root`). Возврат — что не удалилось. Блокирующее.
pub fn remove(root: &Path) -> Vec<String> {
    let mut failed = Vec::new();
    let mut note = |r: io::Result<()>| failed.extend(r.err().map(|e| e.to_string()));
    let gone = |abs: &str| {
        let p = under(root, abs);
        try_remove(&p).map_err(|e| at(&p, e))
    };
    match downloads(root) {
        Ok(found) => found.iter().for_each(|p| note(try_remove(p).map_err(|e| at(p, e)))),
        Err(e) => note(Err(e)),
    }
    match opkg_list_broken(&under(root, OPKG_INFO)) {
        Ok(false) => {}
        Ok(true) => PACKAGE_FILES.iter().chain(PACKAGE_DIRS).for_each(|p| note(gone(p))),
        Err(e) => note(Err(e)),
    }
    // Последним: в нём замок самого `cleanup`.
    note(remove_run(&under(root, RUN_DIR)));
    failed
}

/// После отказа `prerm upgrade` или `preinst` список файлов пакета у opkg пуст или обрезан: `opkg
/// remove` кончается успехом, а файлы оставляет (стенд 23.12). Списка нет — пакет ставил не opkg.
fn opkg_list_broken(info: &Path) -> io::Result<bool> {
    let p = info.join(format!("{}.list", package::NAME));
    match std::fs::read_to_string(&p) {
        // После пути может стоять режим файла.
        Ok(l) => Ok(![CORE_BIN, INIT].iter().all(|f| l.lines().any(|l| l.split('\t').next() == Some(*f)))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(at(&p, e)),
    }
}

/// IPK панели и недокачанное (`awgm-fetch file`), кроме тех, что сейчас ставят: `opkg install --force-reinstall <файл>` зовёт `prerm remove`
/// раньше распаковки, и без файла человек остался бы без пакета.
pub(crate) fn downloads(root: &Path) -> io::Result<Vec<PathBuf>> {
    let ipk = |rest: &str| rest.ends_with(".ipk") || rest.contains(".ipk.") && rest.ends_with(".part");
    let ours = |n: &str| n.split_once('_').is_some_and(|(p, rest)| p == package::NAME && ipk(rest));
    let proc = &under(root, "/proc");
    let mut found = entries(&under(root, "/opt/tmp"))?;
    found.retain(|p| name(p).is_some_and(ours));
    if !found.is_empty() {
        let used = files_in_args(proc).map_err(|e| at(proc, e))?;
        found.retain(|p| !used.iter().any(|u| p.file_name() == Some(u)));
    }
    Ok(found)
}

/// Каталог с замком живого процесса остаётся: новое ядро завело бы новый файл и не увидело бы его.
/// О модуле, которого не остановить, уже сказано отказом его удаления.
fn remove_run(run: &Path) -> io::Result<()> {
    for p in entries(run)?.iter().filter(|p| name(p).is_some_and(|n| n.ends_with(".lock"))) {
        if let Some(pid) = flock::holder(p).map_err(|e| at(p, e))? {
            let why = format!("оставлен: замок держит процесс {pid}");
            if name(p).is_some_and(|n| n.starts_with("mod-")) {
                log::warn(format_args!("{}: {why}", p.display()));
                return Ok(());
            }
            return Err(at(p, io::Error::other(why)));
        }
    }
    try_remove(run).map_err(|e| at(run, e))
}

fn name(p: &Path) -> Option<&str> {
    p.file_name()?.to_str()
}

/// Каталога нет — нечего и перечислять.
fn entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    match std::fs::read_dir(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        r => r.and_then(|d| d.map(|e| Ok(e?.path())).collect()).map_err(|e| at(dir, e)),
    }
}
