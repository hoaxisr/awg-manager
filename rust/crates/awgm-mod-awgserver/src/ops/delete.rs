//! Удаление сервера (B16а): привязки → интерфейс → запись. Пиры, список доступа и маршруты через интерфейс
//! уходят вместе с ним.

use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;

use crate::data::Data;
use crate::forms;
use crate::ops::{St, at, write};
use crate::owned::{OwnedIface, prove};

pub async fn delete(st: St, id: OwnId) -> Result<(), Fail> {
    let data = st.store.get();
    data.server(&id)?;
    let list = st.core.ndms_interfaces(true).await?;
    // Интерфейса нет или он чужой — убирается только запись.
    if let Some(own) = prove(&list, &data, &id) {
        remove(&st, &id, &own).await?;
    }
    let gone = id.clone();
    st.record(move |data: &mut Data| {
        data.servers.retain(|s| s.id != gone);
        data.owned.remove(&gone);
    })
    .await?;
    st.marks().remove(&id);
    st.changed("deleted").await;
    Ok(())
}

async fn remove(st: &St, id: &OwnId, own: &OwnedIface) -> Result<(), Fail> {
    let bound = st.core.ndms_egress(own.id()).await.map_err(|e| at("egress", e))?;
    let cmds = forms::unbind(own, &bound);
    let unbinding = !cmds.is_empty();
    let done = async {
        if unbinding {
            write(&st.core, "unbind", cmds).await?;
        }
        st.core.ndms_delete_iface(own.id()).await.map_err(|e| at("interface", e))
    };
    let done = done.await;
    // Привязки уже могли сняться: сервер работает без выхода в интернет.
    if done.is_err() && unbinding {
        st.mismatch(id).await;
    }
    done
}

#[cfg(test)]
mod tests;
