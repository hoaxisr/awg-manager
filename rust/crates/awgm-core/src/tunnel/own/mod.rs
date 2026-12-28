//! Доказательство владения записью NDMS (tunnels B1, F517). Тело команды, адресующей
//! интерфейс, строится только методом `OwnedIface`, а `OwnedIface` — только из `prove`
//! по свежей записи: модуль форм приватен, обход держит компилятор.

pub mod foreign;
mod forms;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde_json::{Value, json};

use super::link::{self, Link};
use super::reason::Reason;
use super::record::{Backend, EnabledProof, TunnelId};
use crate::ndms::facade::Created;
use crate::ndms::ifaces::Iface;

/// Запись NDMS, доказанно наша.
#[derive(Debug)]
pub struct OwnedIface {
    iface: Iface,
}

/// На чём держится притязание на запись.
#[derive(Debug, Clone, Copy)]
pub enum Claim<'a> {
    /// `amneziawg` — устройство ядра `link.kernel()` сейчас amneziawg.
    Link { link: &'a Link, amneziawg: bool },
    /// `owned.creating`: создание прервалось до записи `link` (Р22). `held` — устройство
    /// ядра записи — `tun` с живым держателем.
    Creating { name: &'a str, held: bool },
}

/// Наша ли запись `iface` для туннеля `id`. Иначе `Foreign(<id записи NDMS>)` (B1).
pub fn prove(iface: Iface, id: &TunnelId, claim: Claim<'_>) -> Result<OwnedIface, Reason> {
    let owner = link::owner(&iface.description);
    let labelled = || owner.as_ref() == Some(id);
    let ours = match claim {
        // Метка есть — решает только она: чужая метка — довод против, даже при живом
        // amneziawg. Метки нет — живое amneziawg под kernel-записью создаём только мы (B1).
        Claim::Link { link, amneziawg } => {
            iface.id == link.ndms()
                && match &owner {
                    Some(o) => o == id,
                    None => link.backend() == Backend::Kernel && amneziawg,
                }
        }
        // Своя метка — наша. Без метки — только пустая, как её оставляет создание (Р22):
        // без описания, не поднята, без адреса, устройство не держит процесс. Иначе её
        // настроил кто-то другой — номер совпал, а запись чужая (финальное ревью I5).
        Claim::Creating { name, held } => {
            iface.id == name
                && (labelled()
                    || (iface.description.is_empty() && iface.conf != "running" && iface.address.is_empty() && !held))
        }
    };
    if ours { Ok(OwnedIface { iface }) } else { Err(Reason::Foreign(iface.id)) }
}

/// Запись, только что созданная этой операцией: `Created` строит лишь фасад после
/// подтверждения (хук `ifcreated` или список), второй список не нужен (П4).
pub fn created(c: &Created, kind: &str) -> OwnedIface {
    OwnedIface { iface: Iface::created(c.id(), kind, c.kernel()) }
}

impl OwnedIface {
    pub fn id(&self) -> &str {
        &self.iface.id
    }

    pub fn iface(&self) -> &Iface {
        &self.iface
    }

    pub fn describe(&self, description: &str) -> Value {
        forms::describe(self.id(), description)
    }

    pub fn set_description(&self, description: &str) -> Value {
        forms::set_description(self.id(), description)
    }

    pub fn address(&self, addr: Ipv4Addr, mask: Ipv4Addr) -> Value {
        forms::address(self.id(), addr, mask)
    }

    pub fn ipv6_address(&self, addr: Ipv6Addr) -> Value {
        forms::ipv6_address(self.id(), addr)
    }

    pub fn clear_ipv6(&self) -> Value {
        forms::clear_ipv6(self.id())
    }

    pub fn mtu_mss(&self, mtu: u16) -> Value {
        forms::mtu_mss(self.id(), mtu)
    }

    pub fn ip_global(&self) -> Value {
        forms::ip_global(self.id())
    }

    pub fn no_ip_global(&self) -> Value {
        forms::no_ip_global(self.id())
    }

    pub fn name_server(&self, addr: IpAddr, no: bool) -> Value {
        forms::name_server(self.id(), addr, no)
    }

    pub fn default_route(&self, no: bool) -> Value {
        forms::default_route(self.id(), no)
    }

    pub fn default_route6(&self, no: bool) -> Value {
        forms::default_route6(self.id(), no)
    }

    /// Поднять — только при доказанном `enabled` (Р5).
    pub fn up(&self, _proof: &EnabledProof) -> Value {
        forms::up(self.id(), true)
    }

    pub fn down(&self) -> Value {
        forms::up(self.id(), false)
    }

    pub fn asc(&self, params: Value) -> Value {
        forms::asc(self.id(), params)
    }

    pub fn no_asc(&self) -> Value {
        forms::no_asc(self.id())
    }

    pub fn private_key(&self, key: &str) -> Value {
        forms::private_key(self.id(), key)
    }

    pub fn peer(&self, p: Value) -> Value {
        forms::peer(self.id(), p)
    }
}

// Построители пира: id интерфейса не несут — в тело попадают только через
// `OwnedIface::peer`. `comment` пира не переносим: импорт оставляет его пустым,
// стирать нечего (rci B8, стенд 5.02.C.2).

pub fn peer_endpoint(key: &str, endpoint: &str) -> Value {
    json!({"key": key, "endpoint": {"address": endpoint}})
}

/// `via: None` — через любой WAN (`"connect":true`).
pub fn peer_connect(key: &str, via: Option<&str>) -> Value {
    let connect = via.map_or(json!(true), |v| json!({"via": v}));
    json!({"key": key, "connect": connect})
}

pub fn peer_no(key: &str) -> Value {
    json!({"key": key, "no": true})
}

/// Только keepalive (стенд 5.02.C.2, `peer_keepalive_on`/`_off`): импорт ставит 15 и при
/// записи без keepalive (приёмка задачи 17).
pub fn peer_keepalive(key: &str, ka: Option<&str>) -> Value {
    json!({"key": key, "keepalive-interval": keepalive(ka)})
}

/// Снять одну сеть пира: поле `allow-ips` инкрементальное, полный пир лишнюю не снимает
/// (приёмка задачи 17). Форма — 2.x (`peerAllowIPPayload`, стенд 5.02.A.11); на
/// 5.02.C.2 и для IPv6 (`адрес` + длина префикса) не снята — CARRY стенда.
pub fn peer_allow_no(key: &str, (address, mask): &(String, String)) -> Value {
    json!({"key": key, "allow-ips": [{"address": address, "mask": mask, "no": true}]})
}

/// `None` — выключить: `{"no":true}`, ноль значением прошивка отвергает (rci B10).
/// NDMS принимает интервал только числом (стенд 5.02.C.2); диапазон AWG 3.0 `A-B` —
/// нижней границей, паритет с 2.x (`types.go` `Effective`).
fn keepalive(v: Option<&str>) -> Value {
    match v {
        None => json!({"no": true}),
        Some(v) => {
            let low = v.split_once('-').map_or(v, |(a, _)| a);
            // Инвариант: запись проверяет keepalive (`N` | `A-B`, 1..65535, задача 3).
            let n: u16 = low.parse().expect("keepalive проверен записью");
            json!({"interval": n})
        }
    }
}

/// PSK пира в полной правке: поле пира в RCI инкрементальное — без поля прежний ключ
/// остаётся, снять — только `{"no":true}` (стенд 5.02.C.2, 21.12).
#[derive(Debug, Clone, Copy)]
pub enum Psk<'a> {
    Keep,
    Set(&'a str),
    Remove,
}

/// `allowed` — пары (адрес, маска). `endpoint: None` — поле не шлётся: у пира остаётся
/// прежний адрес (поле инкрементальное), резолв не нужен.
pub fn peer_full(key: &str, psk: Psk<'_>, endpoint: Option<&str>, allowed: &[(String, String)], ka: Option<&str>) -> Value {
    let mut p = peer_new(key, psk, endpoint);
    p["allow-ips"] = nets(allowed);
    p["keepalive-interval"] = keepalive(ka);
    p
}

/// Новый пир без сетей и keepalive: они — вторым запросом (`peer_nets`).
pub fn peer_new(key: &str, psk: Psk<'_>, endpoint: Option<&str>) -> Value {
    let mut p = json!({"key": key});
    if let Some(e) = endpoint {
        p["endpoint"] = json!({"address": e});
    }
    match psk {
        Psk::Keep => {}
        Psk::Set(k) => p["preshared-key"] = json!(k),
        Psk::Remove => p["preshared-key"] = json!({"no": true}),
    }
    p
}

/// Сети и keepalive нового пира. `ka: None` — поля нет: у нового пира снимать нечего.
pub fn peer_nets(key: &str, allowed: &[(String, String)], ka: Option<&str>) -> Value {
    let mut p = json!({"key": key, "allow-ips": nets(allowed)});
    if ka.is_some() {
        p["keepalive-interval"] = keepalive(ka);
    }
    p
}

fn nets(allowed: &[(String, String)]) -> Value {
    allowed.iter().map(|(a, m)| json!({"address": a, "mask": m})).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::data::CoreData;
    use crate::ndms::forms as ndms_forms;
    use crate::ndms::ifaces::map_from_fixture;
    use crate::tunnel::record;

    const FORMS: &str = include_str!("../testdata/forms-5.02.C.2.json");
    const REPLIES: &str = include_str!("../testdata/replies-5.02.C.2.json");
    const KN1810: &str = include_str!("../../ndms/testdata/show_interface_kn1810.json");
    const N: &str = "<N>";
    const K: &str = "<KEY>";

    fn tid(s: &str) -> TunnelId {
        s.parse().unwrap()
    }

    fn iface(id: &str, description: &str) -> Iface {
        let mut i = map_from_fixture(KN1810)["OpkgTun10"].clone();
        i.id = id.into();
        i.description = description.into();
        i
    }

    fn link(backend: Backend) -> Link {
        Link::from_system(backend, "OpkgTun3".into(), "opkgtun3".into())
    }

    fn fixture_body(fixture: &Value, name: &str) -> Value {
        fixture.get(name).unwrap_or_else(|| panic!("формы {name:?} нет в фикстуре стенда")).get("body").unwrap().clone()
    }

    // Мутация: любое расхождение формы с принятой на стенде → красный; форма без снятия
    // на стенде → красный (нет записи в фикстуре).
    #[test]
    fn rci_b10_form_matches_stand_fixture() {
        let asc = json!({"jc":4,"jmin":40,"jmax":70,"s1":0,"s2":0,"h1":"1","h2":"2","h3":"3","h4":"4"});
        let allowed = [("10.250.250.0".to_owned(), "255.255.255.252".to_owned())];
        let ns: IpAddr = "192.0.2.53".parse().unwrap();
        let ep = "192.0.2.1:51820";
        let ours = [
            ("describe", forms::describe(N, "awgm:t-probe1")),
            ("set_description", forms::set_description(N, "awgm:t-probe2")),
            ("address", forms::address(N, "10.250.250.2".parse().unwrap(), "255.255.255.255".parse().unwrap())),
            ("ipv6_address", forms::ipv6_address(N, "fd00:250::2".parse().unwrap())),
            ("mtu_mss", forms::mtu_mss(N, 1280)),
            ("asc", forms::asc(N, asc)),
            ("no_asc", forms::no_asc(N)),
            ("private_key", forms::private_key(N, K)),
            ("peer_endpoint", forms::peer(N, peer_endpoint(K, ep))),
            ("peer_connect_via", forms::peer(N, peer_connect(K, Some("PPPoE0")))),
            ("peer_connect_true", forms::peer(N, peer_connect(K, None))),
            ("peer_full", forms::peer(N, peer_full(K, Psk::Set(K), Some(ep), &allowed, Some("25")))),
            ("ip_global", forms::ip_global(N)),
            ("no_ip_global", forms::no_ip_global(N)),
            ("name_server", forms::name_server(N, ns, false)),
            ("name_server_no", forms::name_server(N, ns, true)),
            ("default_route", forms::default_route(N, false)),
            ("default_route_no", forms::default_route(N, true)),
            ("default_route6", forms::default_route6(N, false)),
            ("default_route6_no", forms::default_route6(N, true)),
            ("up(true)", forms::up(N, true)),
            ("up(false)", forms::up(N, false)),
            ("create(kernel)", ndms_forms::create(N)),
            ("remove", ndms_forms::remove(N)),
            ("import", ndms_forms::import("<BASE64>", "awgm-probe.conf")),
        ];
        let fixture: Value = serde_json::from_str(FORMS).unwrap();
        for (name, body) in &ours {
            assert_eq!(*body, fixture_body(&fixture, name), "{name}");
        }
        // PSK: со стенда сняты частичные правки пира; сверяется поле `preshared-key`,
        // которое `peer_full` несёт в полной правке.
        for (name, psk) in [("psk_set", Psk::Set(K)), ("psk_no", Psk::Remove)] {
            let snap = &fixture_body(&fixture, name)["interface"][N]["wireguard"]["peer"][0];
            assert_eq!(snap["key"], json!(K), "{name}");
            let full = peer_full(K, psk, Some(ep), &allowed, None);
            assert_eq!(full["preshared-key"], snap["preshared-key"], "{name}");
        }
        assert!(peer_full(K, Psk::Keep, Some(ep), &allowed, None).get("preshared-key").is_none());
        // keepalive: со стенда сняты частичные правки пира; `peer_full` несёт то же поле.
        for (name, ka) in [("peer_keepalive_on", Some("25")), ("peer_keepalive_off", None)] {
            let snap = &fixture_body(&fixture, name)["interface"][N]["wireguard"]["peer"][0];
            assert_eq!(snap["key"], json!(K), "{name}");
            assert_eq!(peer_full(K, Psk::Keep, None, &allowed, ka)["keepalive-interval"], snap["keepalive-interval"], "{name}");
            assert_eq!(forms::peer(N, peer_keepalive(K, ka)), fixture_body(&fixture, name), "{name}");
        }
        // Без endpoint — поля нет (прежний ключ, R2).
        assert!(peer_full(K, Psk::Keep, None, &allowed, None).get("endpoint").is_none());
        // Смена ключа пира — один батч: снять старого, создать нового (Р14, B13).
        let swap = json!([forms::peer(N, peer_no(K)), forms::peer(N, peer_full(K, Psk::Keep, Some(ep), &allowed, None))]);
        assert_eq!(swap, fixture_body(&fixture, "peer_swap"), "peer_swap");
        // Обратно: каждая снятая форма покрыта — фикстура не расходится с таблицей молча.
        let mut covered: BTreeSet<&str> = ours.iter().map(|(n, _)| *n).collect();
        covered.extend(["psk_set", "psk_no", "peer_keepalive_on", "peer_keepalive_off", "peer_swap"]);
        let snapped: BTreeSet<&str> = fixture.as_object().unwrap().keys().map(String::as_str).filter(|k| *k != "_meta").collect();
        assert_eq!(covered, snapped);
        // `peer_no` снят только на отсутствующем ключе (ответ «no input», журнал пуст).
        let replies: Value = serde_json::from_str(REPLIES).unwrap();
        let key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        assert_eq!(forms::peer(N, peer_no(key)), fixture_body(&replies, "peer_no_absent"));
    }

    // Мутация: `interval: 0` вместо `no` → красный.
    #[test]
    fn rci_b10_keepalive_off_is_no_form() {
        let p = peer_full(K, Psk::Keep, None, &[], None);
        assert_eq!(p["keepalive-interval"], json!({"no": true}));
        assert!(!p.to_string().contains("\"interval\""), "{p}");
    }

    #[test]
    fn rci_b10_keepalive_range_sent_as_lower_bound() {
        // NDMS принимает интервал числом; диапазон AWG 3.0 — нижней границей (как 2.x).
        assert_eq!(peer_full(K, Psk::Keep, None, &[], Some("20-30"))["keepalive-interval"], json!({"interval": 20}));
    }

    #[test]
    fn rci_b10_ipv6_address_replaces_with_no_then_block() {
        let b = forms::ipv6_address(N, "fd00::2".parse().unwrap());
        assert_eq!(b["interface"][N]["ipv6"]["address"], json!([{"no": true}, {"block": "fd00::2/128"}]));
    }

    // Мутация: снятие не той формой (`{"no":true}` объектом, без массива) → красный.
    #[test]
    fn rci_b10_clear_ipv6_is_captured_no_element() {
        let fixture: Value = serde_json::from_str(FORMS).unwrap();
        let mut want = fixture_body(&fixture, "ipv6_address");
        let a = want["interface"][N]["ipv6"]["address"].as_array_mut().unwrap();
        a.truncate(1);
        assert_eq!(a[0], json!({"no": true}));
        assert_eq!(forms::clear_ipv6(N), want);
    }

    #[test]
    fn rci_b4_slash_name_stays_in_body() {
        let n = "GigabitEthernet0/Vlan2";
        for b in [forms::default_route(n, false), forms::default_route(n, true)] {
            assert_eq!(b["ip"]["route"]["interface"], json!(n), "{b}");
            assert!(!b.to_string().contains(&format!("\"{n}\":")), "id ключом: {b}");
        }
    }

    // Мутация: `||` → `&&` / без проверки backend / без проверки id → красный.
    #[test]
    fn tunnels_b1_prove_label_or_live_amneziawg() {
        let me = tid("t-aaaaaa");
        let k = link(Backend::Kernel);
        let w = link(Backend::NativeWg);
        let ok = |i: Iface, c: Claim<'_>| prove(i, &me, c).map(|o| o.id().to_owned());
        let foreign = Err(Reason::Foreign("OpkgTun3".into()));

        let lk = |amneziawg| Claim::Link { link: &k, amneziawg };
        assert_eq!(ok(iface("OpkgTun3", "home [awgm:t-aaaaaa]"), lk(false)), Ok("OpkgTun3".into()));
        for d in ["home [awgm:t-bbbbbb]", "Home VPN", ""] {
            assert_eq!(ok(iface("OpkgTun3", d), lk(false)), foreign, "{d:?}");
        }
        assert_eq!(ok(iface("OpkgTun3", "Home VPN"), lk(true)), Ok("OpkgTun3".into()));
        // Чужая метка перевешивает живое amneziawg.
        assert_eq!(ok(iface("OpkgTun3", "home [awgm:t-bbbbbb]"), lk(true)), foreign);
        assert_eq!(ok(iface("OpkgTun3", ""), Claim::Link { link: &w, amneziawg: true }), foreign);
        assert_eq!(
            ok(iface("OpkgTun4", "home [awgm:t-aaaaaa]"), lk(true)),
            Err(Reason::Foreign("OpkgTun4".into()))
        );
    }

    // Мутация: без проверки описания / без проверки id → красный. Финальное ревью I5:
    // запись без метки — только пустая. Мутации: без `conf` / адреса / держателя → красный.
    #[test]
    fn tunnels_r22_creating_claim_needs_empty_or_own_description() {
        let me = tid("t-aaaaaa");
        // Пустая, как её оставляет создание: не поднята, без адреса.
        let blank = |id: &str, d: &str| {
            let mut i = iface(id, d);
            i.conf = "disabled".into();
            i.address.clear();
            i
        };
        let c = Claim::Creating { name: "OpkgTun3", held: false };
        assert!(prove(blank("OpkgTun3", ""), &me, c).is_ok());
        assert!(prove(blank("OpkgTun3", "x [awgm:t-aaaaaa]"), &me, c).is_ok());
        for d in ["Home VPN", "x [awgm:t-bbbbbb]"] {
            assert_eq!(prove(blank("OpkgTun3", d), &me, c).unwrap_err(), Reason::Foreign("OpkgTun3".into()), "{d:?}");
        }
        assert_eq!(prove(blank("OpkgTun4", ""), &me, c).unwrap_err(), Reason::Foreign("OpkgTun4".into()));
        let foreign = Err(Reason::Foreign("OpkgTun3".into()));
        let ok = |i: Iface, c| prove(i, &me, c).map(|o| o.id().to_owned());
        let mut running = blank("OpkgTun3", "");
        running.conf = "running".into();
        let mut addressed = blank("OpkgTun3", "");
        addressed.address = "10.8.0.2".into();
        assert_eq!(ok(running, c), foreign);
        assert_eq!(ok(addressed, c), foreign);
        assert_eq!(ok(blank("OpkgTun3", ""), Claim::Creating { name: "OpkgTun3", held: true }), foreign);
        // Своя метка — наша и поднятая (прерванный старт после описания).
        let mut labelled = blank("OpkgTun3", "x [awgm:t-aaaaaa]");
        labelled.conf = "running".into();
        labelled.address = "10.8.0.2".into();
        assert_eq!(ok(labelled, Claim::Creating { name: "OpkgTun3", held: true }), Ok("OpkgTun3".into()));
    }

    fn enabled_proof() -> EnabledProof {
        let mut d = CoreData::default();
        let id = tid("t-aaaaaa");
        record::create(&mut d, id.clone(), record::sample("t"), None, 1).unwrap();
        record::set_enabled(&mut d, &id, true).unwrap();
        record::enabled_proof(&d, &id).unwrap()
    }

    #[test]
    fn tunnels_b1_owned_methods_address_own_id_only() {
        let o = OwnedIface { iface: iface("OpkgTun3", "") };
        assert_eq!(o.iface().id, "OpkgTun3");
        let v4 = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        let bodies = [
            o.describe("d"),
            o.set_description("d"),
            o.address(v4("10.0.0.2"), v4("255.255.255.255")),
            o.ipv6_address("fd00::2".parse().unwrap()),
            o.mtu_mss(1420),
            o.ip_global(),
            o.no_ip_global(),
            o.name_server("192.0.2.53".parse().unwrap(), false),
            o.default_route(false),
            o.default_route6(true),
            o.up(&enabled_proof()),
            o.down(),
            o.asc(json!({"jc": 4})),
            o.no_asc(),
            o.private_key(K),
            o.peer(peer_no(K)),
        ];
        for b in bodies {
            let s = b.to_string();
            assert!(s.contains("\"OpkgTun3\"") || s.contains("interface OpkgTun3 "), "{s}");
        }
    }
}
