//! Снятие интерфейса сервера: привязки, потом он сам (B16а, B8, B27).

use awgm_proto::core::{Core, CoreError};
use awgm_proto::log;
use awgm_proto::ndms::{Egress, WriteReq};

use crate::forms;
use crate::owned::OwnedIface;

/// Снять стоящие привязки; `false` — снимать было нечего. Выход из `ip static` мог исчезнуть раньше строки:
/// `unknown interface` на снятие — не отказ.
pub async fn unbind(core: &Core, iface: &OwnedIface, bound: &Egress) -> Result<bool, CoreError> {
    let cmds = forms::unbind(iface, bound);
    if cmds.is_empty() {
        return Ok(false);
    }
    core.ndms_write(&WriteReq { cmds, tolerate: vec!["unknown interface".into()] }).await?;
    Ok(true)
}

/// Снять сервер без записи о нём; `false` — интерфейс мог остаться. Привязки, которые не снялись, его не держат:
/// сервер без записи хуже строки без интерфейса. Отказы — в журнал.
pub async fn discard(core: &Core, iface: &OwnedIface) -> bool {
    let id = iface.id();
    let bound = core.ndms_egress(id).await.unwrap_or_else(|e| {
        log::warn(format_args!("{id}: привязки не прочитаны, снимается только ip nat: {e}"));
        // Номер займёт другой интерфейс и получил бы чужой NAT; повтор снятия роутер принимает.
        Egress { nat: true, r#static: Vec::new(), policy: None }
    });
    if let Err(e) = unbind(core, iface, &bound).await {
        log::warn(format_args!("{id}: привязки не сняты: {e}"));
    }
    match core.ndms_delete_iface(id).await {
        Ok(()) => log::info(format_args!("{id} снят: сервера нет в записях")),
        Err(e) => {
            log::warn(format_args!("{id} не снят: {e}"));
            return false;
        }
    }
    true
}
