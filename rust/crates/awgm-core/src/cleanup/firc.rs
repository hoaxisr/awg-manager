//! FIRC, который замена движка оставила выключенным (ADR-0025, B36): панели больше не будет, и сказать,
//! как его включить, больше некому. Сам он не включается.

use super::*;

const HINT: &str = "FIRC установлен, но выключен. Включить: rm /opt/etc/firc/disabled && /opt/etc/init.d/S99firc start";

/// Модуль `firc` снят раньше, спросить его нельзя: владелец читается из его файла. Удалённый вместе с
/// панелью модуль FIRC возвращает сам, и владелец уже не мы.
pub(super) fn left_off(root: &Path, data: &Path) -> Option<&'static str> {
    let on_disk = |p| under(root, p).symlink_metadata().is_ok();
    let owner = std::fs::read(data.join("modules/firc.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())?;
    (owner["owner"] == "awgm" && on_disk("/opt/bin/fircd") && on_disk("/opt/etc/firc/disabled")).then_some(HINT)
}
