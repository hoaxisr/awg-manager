//! Включение и выключение (B25): в записи этого нет, состояние хранит роутер.

use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;

use crate::forms;
use crate::ops::{St, write};
use crate::owned::prove;

pub async fn toggle(st: St, id: OwnId, on: bool) -> Result<(), Fail> {
    let data = st.store.get();
    data.server(&id)?;
    let list = st.core.ndms_interfaces(true).await?;
    let own = prove(&list, &data, &id)
        .ok_or_else(|| Fail::module(409, "awgserver.not_on_router", "сервера нет на роутере: его интерфейс удалён или больше не наш"))?;
    write(&st.core, "up", vec![forms::up(&own, on)]).await?;
    st.changed(if on { "started" } else { "stopped" }).await;
    Ok(())
}

#[cfg(test)]
mod tests;
