//! Скачиваемый пакет на накопителе: где лежит, сколько места просит, что от прежних попыток убрать; и что `opkg`
//! записал об установленном. Всё блокирующее.

use std::path::{Path, PathBuf};

use awgm_proto::opkg::Blocks;
use awgm_proto::package;

use super::feed::repo_dir;
use super::index::Entry;
use crate::args::under;
use crate::log;
use crate::module::disk::{self, ARCH, try_remove};
use crate::run::leftovers::{self, CORE_BIN, OPKG_INFO};

/// Там же, где распаковывает `opkg`.
const TMP: &str = "/opt/tmp";
/// Своё скачанное: пакет, который человек положил сюда сам, на старте ядра не стирается.
const SUFFIX: &str = ".update.ipk";

/// Имя — из проверенной версии, а не из `Filename`.
pub fn path(root: &Path, version: &str) -> PathBuf {
    under(root, TMP).join(format!("{}_{version}_{}{SUFFIX}", package::NAME, repo_dir(ARCH)))
}

/// Не хватает места: (нужно, есть). Прежде убирается всё, кроме недокачанного к этому же пакету.
pub fn no_room(root: &Path, e: &Entry, space: impl FnOnce(&Path) -> Option<(u64, bool)>) -> Option<(u64, u64)> {
    let mut part = path(root, &e.version).into_os_string();
    // Имя даёт `awgm-fetch`.
    part.push(format!(".{}.part", &e.sha256[..16]));
    let part = PathBuf::from(part);
    sweep(root, Some(&part));
    // Неизвестно — откажет `preinst`.
    let (have, ubifs) = space(&under(root, TMP))?;
    let len = |p: &Path| p.metadata().map_or(0, |m| m.len());
    let more = e.installed_size.saturating_sub(field(root, "Installed-Size").and_then(|n| n.parse().ok()).unwrap_or(0));
    // Прежняя программа занимает место, пока из неё идёт сценарий.
    let need = disk::need(e.size.saturating_sub(len(&part)), more.saturating_add(len(&under(root, CORE_BIN))), ubifs);
    (have < need).then_some((need, have))
}

/// Своё от прежних попыток: пакеты и недокачанное. Не удалось — в журнал: обновлению это не помеха.
pub fn sweep(root: &Path, keep: Option<&Path>) {
    let ours = |p: &PathBuf| Some(p.as_path()) != keep && p.to_string_lossy().contains(SUFFIX);
    let warn = |e: std::io::Error| log::warn(format_args!("остатки обновления: {e}"));
    match leftovers::downloads(root) {
        Ok(found) => found.iter().filter(|p| ours(p)).filter_map(|p| try_remove(p).map_err(|e| disk::at(p, e)).err()).for_each(warn),
        Err(e) => warn(e),
    }
}

/// `opkg` прерван посреди распаковки: о пакете записана одна версия, а работает другая
/// (`scripts/lib/opkg-self.sh`). Записи нет — пакет ставил не `opkg`.
pub fn incomplete(root: &Path) -> bool {
    field(root, "Version").is_some_and(|v| v != crate::VERSION)
}

/// Поле установленного пакета.
fn field(root: &Path, name: &str) -> Option<String> {
    let text = std::fs::read(under(root, OPKG_INFO).join(format!("{}.control", package::NAME))).ok()?;
    Some(Blocks::new(&text[..]).next()?.ok()?.get(name)?.to_owned())
}
