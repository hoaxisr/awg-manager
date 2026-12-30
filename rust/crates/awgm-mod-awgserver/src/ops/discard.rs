//! Снятие интерфейса сервера: привязки, потом он сам (B16а, B8, B27).

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::log;
use awgm_proto::ndms::{Egress, WriteReq};

use crate::forms;
use crate::owned::OwnedIface;

/// Отказ NDMS на команду о выходе, который с роутера исчез.
pub const NO_EXIT: &str = "unknown interface";

/// Снять стоящие привязки; `false` — снимать было нечего. Выход из `ip static` мог исчезнуть раньше строки:
/// `unknown interface` на снятие — не отказ.
pub async fn unbind(core: &Core, iface: &OwnedIface, bound: &Egress) -> Result<bool, CoreError> {
    let cmds = forms::unbind(iface, bound);
    if cmds.is_empty() {
        return Ok(false);
    }
    core.ndms_write(&WriteReq { cmds, tolerate: vec![NO_EXIT.into()] }).await?;
    Ok(true)
}

/// Снять сервер без записи о нём; отказ — интерфейс мог остаться. Привязки, которые не снялись, его не держат:
/// сервер без записи хуже строки без интерфейса. Отказы — в журнал.
pub async fn discard(core: &Core, iface: &OwnedIface) -> Result<(), CoreError> {
    let id = iface.id();
    let bound = match core.ndms_egress(id).await {
        Ok(bound) => bound,
        Err(e) if has_code(&e, Code::NotFound) => return Ok(()),
        // Список ядра устарел: номер уже у чужого интерфейса. `ip nat` ядро по владельцу не сверяет.
        Err(e) if has_code(&e, Code::NotOwned) => {
            log::warn(format_args!("{id} не тронут: метки модуля на нём больше нет"));
            return Err(e);
        }
        Err(e) => {
            log::warn(format_args!("{id}: привязки не прочитаны, снимается только ip nat: {e}"));
            // Номер займёт другой интерфейс и получил бы чужой NAT; повтор снятия роутер принимает.
            Egress { nat: true, r#static: Vec::new(), policy: None }
        }
    };
    if let Err(e) = unbind(core, iface, &bound).await {
        log::warn(format_args!("{id}: привязки не сняты: {e}"));
    }
    match core.ndms_delete_iface(id).await {
        Ok(()) => log::info(format_args!("{id} снят: сервера нет в записях")),
        Err(e) => {
            log::warn(format_args!("{id} не снят: {e}"));
            return Err(e);
        }
    }
    Ok(())
}

pub fn has_code(refusal: &CoreError, code: Code) -> bool {
    matches!(refusal, CoreError::Api { body, .. } if body.code == code.as_str())
}

/// Команда могла дойти до роутера. 400 и 403 — отказ самого ядра, 503 — не отправлено.
pub fn reached(refusal: &CoreError) -> bool {
    !matches!(refusal, CoreError::Api { status: 400 | 403 | 503, .. })
}

/// Команда могла примениться, ответа о ней нет: повторять вслепую нельзя.
pub fn uncertain(refusal: &CoreError) -> bool {
    matches!(refusal, CoreError::Transport(_) | CoreError::Api { status: 500 | 504, .. })
}

/// Роутер молчал или связь оборвалась: повтор имеет смысл. Отказ самого роутера повтор не изменит.
pub fn unanswered(refusal: &CoreError) -> bool {
    matches!(refusal, CoreError::Transport(_) | CoreError::Api { status: 503 | 504, .. })
}
