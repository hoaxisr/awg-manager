//! Свой интерфейс роутера (B2). Тело команды ([`crate::forms`]) строится только по [`OwnedIface`], а его дают
//! свежий список интерфейсов с меткой модуля и ответ ядра на создание.

use awgm_proto::name::OwnId;
use awgm_proto::ndms::{CreatedIface, IfaceOut, owner_of};

use crate::data::Data;
use crate::module::NAME;

pub struct OwnedIface {
    id: String,
}

impl OwnedIface {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Интерфейс, который ядро завело только что: метку поставило оно.
    pub fn created(iface: &CreatedIface) -> OwnedIface {
        OwnedIface { id: iface.id.clone() }
    }
}

/// Сервер, чья метка стоит на интерфейсе.
pub fn server_of(iface: &IfaceOut) -> Option<OwnId> {
    owner_of(&iface.description).filter(|(module, _)| module.as_str() == NAME).map(|(_, id)| id)
}

/// Интерфейс сервера: назван в его записи и несёт его метку.
pub fn entry<'a>(list: &'a [IfaceOut], data: &Data, server: &OwnId) -> Option<&'a IfaceOut> {
    let link = &data.owned.get(server)?.link;
    list.iter().find(|i| i.id == link.ndms && server_of(i).as_ref() == Some(server))
}

/// Доказательство по свежему списку: `None` — интерфейса нет или он не наш, команд о нём быть не может.
pub fn prove(list: &[IfaceOut], data: &Data, server: &OwnId) -> Option<OwnedIface> {
    entry(list, data, server).map(|i| OwnedIface { id: i.id.clone() })
}

/// Все интерфейсы с меткой сервера, что бы ни было в записи.
pub fn labeled(list: &[IfaceOut], server: &OwnId) -> Vec<OwnedIface> {
    let ours = list.iter().filter(|i| server_of(i).as_ref() == Some(server));
    ours.map(|i| OwnedIface { id: i.id.clone() }).collect()
}

/// Интерфейсы с меткой модуля и сервером, которого нет в записях (B27).
pub fn orphans(list: &[IfaceOut], data: &Data) -> Vec<OwnedIface> {
    let orphan = |i: &&IfaceOut| server_of(i).is_some_and(|id| data.servers.iter().all(|s| s.id != id));
    list.iter().filter(orphan).map(|i| OwnedIface { id: i.id.clone() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{data, iface};

    fn wg(id: &str, description: &str) -> IfaceOut {
        iface(id, "Wireguard", description, "", "")
    }

    // B2. Мутации: имя интерфейса не сверяется; метка не сверяется; id сервера в метке не сверяется;
    // чужой модуль принят: красный.
    #[test]
    fn owned_b2_needs_both_the_link_and_the_label() {
        let (data, id) = (data(), "s-0a1b2c3d".parse().expect("id"));
        let proved = |iface: IfaceOut| prove(&[iface], &data, &id).map(|o| o.id().to_owned());
        assert_eq!(proved(wg("Wireguard2", "Дом [awgm:awgserver/s-0a1b2c3d]")).as_deref(), Some("Wireguard2"));
        assert_eq!(proved(wg("Wireguard5", "Дом [awgm:awgserver/s-0a1b2c3d]")), None);
        for foreign in ["Дом", "Дом [awgm:awgserver/s-00000002]", "Дом [awgm:x-ingress/s-0a1b2c3d]", "Дом [awgm:t-abcdef]"] {
            assert_eq!(proved(wg("Wireguard2", foreign)), None, "{foreign}");
        }
    }

    // B27. Мутации: сирота — любой интерфейс с нашей меткой; чужой модуль — тоже сирота;
    // запись ищется в `owned`, а не в `servers`: красный.
    #[test]
    fn owned_b27_orphans_are_ours_without_a_record() {
        let list = [
            wg("Wireguard1", "a [awgm:x-ingress/s-00000009]"),
            wg("Wireguard2", "Дом [awgm:awgserver/s-0a1b2c3d]"),
            wg("Wireguard3", "b [awgm:awgserver/s-00000009]"),
            wg("Wireguard4", "сервер прошивки"),
        ];
        let ids = orphans(&list, &data()).iter().map(|o| o.id().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids, ["Wireguard3"]);
        // Запись есть, `owned` нет: сервер есть, а его интерфейс — не сирота.
        let mut unlinked = data();
        unlinked.owned.clear();
        assert_eq!(orphans(&list, &unlinked).iter().map(|o| o.id()).collect::<Vec<_>>(), ["Wireguard3"]);
    }
}
