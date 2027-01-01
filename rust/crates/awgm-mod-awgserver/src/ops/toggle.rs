//! Включение и выключение (B25): в записи этого нет, состояние хранит роутер.

use awgm_proto::clock::unix_now;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;

use crate::{forms, live};
use crate::ops::{St, on_router, write};

pub async fn toggle(st: St, id: OwnId, on: bool) -> Result<(), Fail> {
    let data = st.store.get();
    data.server(&id)?;
    let own = on_router(&st, &data, &id).await?;
    // Счётчики обнулятся вместе с интерфейсом: увиденное запоминается до команды (B30).
    live::read(&st, &id, unix_now(), None).await;
    write(&st.core, "up", vec![forms::up(&own, on)]).await?;
    st.changed(if on { "started" } else { "stopped" }).await;
    Ok(())
}

#[cfg(test)]
mod tests;
