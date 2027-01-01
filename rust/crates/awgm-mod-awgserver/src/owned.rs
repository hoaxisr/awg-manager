//! Свой интерфейс роутера (B2). Тело команды ([`crate::forms`]) строится только по [`OwnedIface`], а его дают
//! свежий список интерфейсов, где владельца назвало ядро, и ответ ядра на создание или принятие.

use awgm_proto::name::OwnId;
use awgm_proto::ndms::{BUILTIN_SERVER, CreatedIface, IfaceOut, owner_of};

use crate::data::Data;
use crate::module::NAME;

pub struct OwnedIface {
    id: String,
}

impl OwnedIface {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Интерфейс, который ядро завело или приняло только что.
    pub fn created(iface: &CreatedIface) -> OwnedIface {
        OwnedIface { id: iface.id.clone() }
    }
}

/// Чей это сервер: решает ядро — по метке или по принятому.
pub fn server_of(iface: &IfaceOut) -> Option<OwnId> {
    iface.owner.clone()
}

/// Сервер, чья метка стоит на интерфейсе: принятого здесь нет.
fn labeled(iface: &IfaceOut) -> Option<OwnId> {
    owner_of(&iface.description).filter(|(module, _)| module.as_str() == NAME).map(|(_, id)| id)
}

/// Интерфейс сервера: назван в его записи и принадлежит ему.
pub fn entry<'a>(list: &'a [IfaceOut], data: &Data, server: &OwnId) -> Option<&'a IfaceOut> {
    let link = &data.owned.get(server)?.link;
    list.iter().find(|i| i.id == link.ndms && server_of(i).as_ref() == Some(server))
}

/// Доказательство по свежему списку: `None` — интерфейса нет или он не наш, команд о нём быть не может.
pub fn prove(list: &[IfaceOut], data: &Data, server: &OwnId) -> Option<OwnedIface> {
    entry(list, data, server).map(|i| OwnedIface { id: i.id.clone() })
}

/// Встроенный сервер прошивки: его описание не меняется (B33).
pub fn is_builtin(list: &[IfaceOut], own: &OwnedIface) -> bool {
    list.iter().any(|i| i.id == own.id && i.description == BUILTIN_SERVER)
}

/// Все интерфейсы сервера, что бы ни было в записи.
pub fn of_server(list: &[IfaceOut], server: &OwnId) -> Vec<OwnedIface> {
    let ours = list.iter().filter(|i| server_of(i).as_ref() == Some(server));
    ours.map(|i| OwnedIface { id: i.id.clone() }).collect()
}

fn unrecorded(data: &Data, id: &OwnId) -> bool {
    data.servers.iter().all(|s| s.id != *id)
}

/// Интерфейсы с меткой модуля и сервером, которого нет в записях (B27). Принятый сиротой не бывает: снимать его
/// нельзя.
pub fn orphans(list: &[IfaceOut], data: &Data) -> Vec<OwnedIface> {
    let orphan = |i: &&IfaceOut| labeled(i).is_some_and(|id| unrecorded(data, &id));
    list.iter().filter(orphan).map(|i| OwnedIface { id: i.id.clone() }).collect()
}

/// Принятое ядром, о котором записи нет (B33): принятие оборвалось на полпути.
pub fn strays<'a>(list: &'a [IfaceOut], data: &Data) -> Vec<&'a str> {
    let stray = |i: &&IfaceOut| labeled(i).is_none() && server_of(i).is_some_and(|id| unrecorded(data, &id));
    list.iter().filter(stray).map(|i| i.id.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{adopted, data, iface};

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
    // запись ищется в `owned`, а не в `servers`; принятый без записи — сирота: красный. У `strays`: интерфейс с
    // меткой или с записью — тоже лишний: красный.
    #[test]
    fn owned_b27_orphans_are_ours_without_a_record() {
        let list = [
            wg("Wireguard1", "a [awgm:x-ingress/s-00000009]"),
            wg("Wireguard2", "Дом [awgm:awgserver/s-0a1b2c3d]"),
            wg("Wireguard3", "b [awgm:awgserver/s-00000009]"),
            wg("Wireguard4", "сервер прошивки"),
            adopted("Wireguard5", "сервер прошивки", "s-00000007"),
            adopted("Wireguard6", "Дача", "s-0a1b2c3d"),
        ];
        let ids = orphans(&list, &data()).iter().map(|o| o.id().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids, ["Wireguard3"]);
        assert_eq!(strays(&list, &data()), ["Wireguard5"]);
        // Запись есть, `owned` нет: сервер есть, а его интерфейс — не сирота.
        let mut unlinked = data();
        unlinked.owned.clear();
        assert_eq!(orphans(&list, &unlinked).iter().map(|o| o.id()).collect::<Vec<_>>(), ["Wireguard3"]);
    }
}
