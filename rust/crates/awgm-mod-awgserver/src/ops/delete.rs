//! Удаление сервера (B16а): привязки → интерфейс → запись. Пиры, список доступа и маршруты через интерфейс
//! уходят вместе с ним.

use awgm_proto::core::CoreError;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::IfaceOut;

use crate::data::Data;
use crate::ops::discard::unbind;
use crate::ops::{St, at};
use crate::owned::{OwnedIface, labeled, server_of};

pub async fn delete(st: St, id: OwnId) -> Result<(), Fail> {
    let data = st.store.get();
    let name = data.server(&id)?.name.clone();
    let list = st.core.ndms_interfaces(true).await?;
    // По метке, а не по записи: номер в ней бывает с другого роутера (L7).
    let ours = labeled(&list, &id);
    if ours.is_empty() {
        is_gone(&st, &data, &list, &id).await?;
    }
    for own in &ours {
        remove(&st, &id, own).await?;
    }
    let gone = id.clone();
    st.record(move |data: &mut Data| {
        data.servers.retain(|s| s.id != gone);
        data.owned.remove(&gone);
    })
    .await?;
    st.marks().remove(&id);
    log::info(format_args!("сервер «{name}» ({id}) удалён"));
    st.changed("deleted").await;
    Ok(())
}

async fn remove(st: &St, id: &OwnId, own: &OwnedIface) -> Result<(), Fail> {
    let core = &st.core;
    let bound = core.ndms_egress(own.id()).await.map_err(|e| at("egress", e))?;
    let (step, refusal, touched) = match unbind(core, own, &bound).await {
        Err(e) => {
            let touched = reached(&e);
            ("unbind", e, touched)
        }
        Ok(unbound) => match core.ndms_delete_iface(own.id()).await {
            Ok(()) => return Ok(()),
            // Привязки сняты: сервер работает без выхода в интернет.
            Err(e) => ("interface", e, unbound),
        },
    };
    if touched {
        st.mismatch(id).await;
    }
    Err(at(step, refusal))
}

/// Команда могла дойти до роутера. 400 и 403 — отказ самого ядра, 503 — не отправлено.
fn reached(refusal: &CoreError) -> bool {
    !matches!(refusal, CoreError::Api { status: 400 | 403 | 503, .. })
}

/// Меток сервера в списке нет. Молчащий роутер список не освежает: ядро отдаёт известный ему, без новых меток.
/// Поэтому об интерфейсе из записи спрашиваем отдельно: `egress` отвечает только по свежему.
async fn is_gone(st: &St, data: &Data, list: &[IfaceOut], id: &OwnId) -> Result<(), Fail> {
    let Some(owned) = data.owned.get(id) else { return Ok(()) };
    let ndms = &owned.link.ndms;
    // Номер давно у другого сервера модуля.
    if list.iter().any(|i| i.id == *ndms && server_of(i).is_some()) {
        return Ok(());
    }
    match st.core.ndms_egress(ndms).await {
        Err(CoreError::Api { body, .. }) if body.code == Code::NotFound.as_str() => Ok(()),
        Err(CoreError::Api { body, .. }) if body.code == Code::NotOwned.as_str() => {
            log::warn(format_args!("{ndms}: метки сервера {id} нет, интерфейс не тронут — если это он, удалите его в веб-интерфейсе Keenetic"));
            Ok(())
        }
        Err(e) => Err(at("egress", e)),
        Ok(_) => Err(at("egress", Fail::common(Code::Unavailable, "список интерфейсов роутера устарел: повторите удаление"))),
    }
}

#[cfg(test)]
mod tests;
