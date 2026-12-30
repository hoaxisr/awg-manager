//! Удаление сервера (B16а): маршруты сетей за клиентами (B41) → привязки → интерфейс → запись. Пиры и список
//! доступа уходят вместе с интерфейсом.

use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::name::OwnId;

use crate::data::Data;
use crate::ops::discard::{interfaces_of, strip};
use crate::ops::{St, at};
use crate::owned::OwnedIface;

pub async fn delete(st: St, id: OwnId) -> Result<(), Fail> {
    let data = st.store.get();
    let name = data.server(&id)?.name.clone();
    let list = st.core.ndms_interfaces(true).await?;
    for own in &interfaces_of(&st.core, &data, &list, &id).await? {
        remove(&st, &id, own).await?;
    }
    let gone = id.clone();
    st.record(move |data: &mut Data| {
        data.servers.retain(|s| s.id != gone);
        data.owned.remove(&gone);
        data.mismatched.remove(&gone);
    })
    .await?;
    st.marks().remove(&id);
    log::info(format_args!("сервер «{name}» ({id}) удалён"));
    st.changed("deleted").await;
    Ok(())
}

async fn remove(st: &St, id: &OwnId, own: &OwnedIface) -> Result<(), Fail> {
    let stripped = match strip(&st.core, own).await {
        Ok(stripped) => stripped,
        Err(broken) => return Err(st.broken(id, broken).await),
    };
    if let Err(e) = st.core.ndms_delete_iface(own.id()).await {
        // Привязки сняты: сервер работает без выхода в интернет.
        if stripped {
            st.mark(id, |_| ()).await;
        }
        return Err(at("interface", e));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
