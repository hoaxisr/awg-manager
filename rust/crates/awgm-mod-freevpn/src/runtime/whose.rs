//! Чей туннель и какой он. Решает ядро (`createdBy`, `adoptedBy`): список своих в файле модуля отстаёт
//! от него — туннель возвращают и мимо модуля (B92).

use awgm_proto::name::ModuleName;

use super::*;

fn is_us(module: Option<&ModuleName>) -> bool {
    module.is_some_and(|m| m.as_str() == crate::api::NAME)
}

/// Создан этим модулем.
pub(crate) fn is_created(t: &Tunnel) -> bool {
    is_us(t.created_by.as_ref())
}

/// Туннель пользователя, принятый модулем: ни ключа, ни проверки модуль ему не меняет (B92).
pub(crate) fn is_adopted(t: &Tunnel) -> bool {
    is_us(t.adopted_by.as_ref())
}

pub(super) struct Whose {
    pub is_warp: bool,
    pub is_proton: bool,
    /// Модуль его ведёт: создал сам либо принял. Принятый, который пользователь перевёл на другой сервис,
    /// модулю больше не по силам.
    pub owned: bool,
    pub adopted: bool,
}

pub(super) fn whose(t: &Tunnel, data: &ModuleData, proton_keys: &BTreeSet<String>) -> Whose {
    let id = t.id.to_string();
    let created = is_created(t);
    let peer = &t.peer.public_key;
    let is_warp = data.tunnel_accounts.iter().any(|ta| ta.tunnel_id == id)
        || peer == WARP_PEER_PUBLIC_KEY
        || (created && data.account.as_ref().is_some_and(|a| a.peer_public_key == *peer));
    let key = t.public_key.as_deref().unwrap_or_default().trim();
    let is_proton = !is_warp && !key.is_empty() && proton_keys.contains(key);
    let adopted = is_warp && is_adopted(t);
    Whose { is_warp, is_proton, owned: created || adopted, adopted }
}

impl SnapshotDir {
    /// Туннели, которые ведёт модуль.
    pub(crate) fn owned_ids(&self) -> BTreeSet<String> {
        self.tunnels.iter().filter(|t| t.owned).map(|t| t.id.clone()).collect()
    }

    /// Незавершённое создание туннеля с ключом `public_key`: модуль создал его, но среди известных
    /// (`exclude_ids`) его ещё нет. Без ключа за него сошёл бы любой другой туннель модуля.
    pub fn find_created_tunnel(
        &self,
        exclude_ids: &BTreeSet<String>,
        public_key: &str,
    ) -> Option<TunnelRef> {
        let ours = |t: &Tunnel| {
            is_created(t) && !public_key.is_empty() && t.public_key.as_deref() == Some(public_key)
        };
        let found = |(t, tun): (&Tunnel, &TunnelRef)| (ours(t) && !exclude_ids.contains(&tun.id)).then(|| tun.clone());
        self.raw.iter().zip(&self.tunnels).find_map(found)
    }
}
