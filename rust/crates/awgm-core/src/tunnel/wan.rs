//! Модель WAN (tunnels B26, B27): какие интерфейсы NDMS — выходы в интернет и какие из них
//! подняты. Обычная структура: владелец — супервизор, обновляет её синхронно до решения.

use std::collections::{BTreeMap, BTreeSet};

use awgm_proto::ndms::vpn_by_kernel_name;

use super::record::{TunnelId, WanRef};
use crate::ndms::hooks::{Hook, HookKind};
use crate::ndms::ifaces::Iface;

/// Поле `type` интерфейсов, которые не WAN при любом `security-level` (Р17): туннели
/// WireGuard, наши OpkgTun, прокси sing-box. `type` классов OpenVPN/SSTP/IPsec на стенде
/// снять не удалось (задача 2) — они отсеиваются `vpn_by_kernel_name`.
pub const NON_WAN_KINDS: &[&str] = &["Wireguard", "OpkgTun", "Proxy"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wan {
    pub id: String,
    pub up: bool,
    pub global: bool,
    pub priority: i64,
    pub address: String,
}

/// Выходы в интернет (`ip global`), поднятые и нет: на них открываются порты модулей.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Wans {
    /// Текущий: поднятый с наибольшим `priority`.
    pub now: Option<String>,
    pub all: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WanChange {
    Up(String),
    Down(String),
    /// Поднятый WAN сменил адрес или стал основным: сменили приоритеты, сами WAN не падали.
    Addr(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WanWait {
    NoneUp,
    BoundDown(String),
    ViaTunnel(TunnelId),
}

pub(super) fn running(i: &Iface) -> bool {
    i.state == "up" && i.ipv4 == "running"
}

/// Ключ — id NDMS (Q12).
#[derive(Debug, Default)]
pub struct WanModel {
    wans: BTreeMap<String, Wan>,
}

impl WanModel {
    /// Хук говорит о падении WAN, а карта `map` — уже о поднятом: он упал и поднялся до разбора. Упавшим он и
    /// запоминается, и `update` по той же карте даст `Up`: маршрут ушёл с устройством, адрес пира прошивка сбила.
    pub fn fell(&mut self, h: &Hook, map: &BTreeMap<String, Iface>) {
        let fall = match h.kind {
            HookKind::IfLayerChanged => matches!(h.layer.as_str(), "ctrl" | "ipv4") && h.level != "running",
            HookKind::IfDestroyed => true,
            _ => false,
        };
        if fall
            && map.get(&h.id).is_some_and(running)
            && let Some(w) = self.wans.get_mut(&h.id)
        {
            w.up = false;
        }
    }

    /// Пересобирает модель по карте; отдаёт только реальные переходы (B26). `own` — id NDMS
    /// наших туннелей. `kernel` — имя ядра записи (`Ifaces::kernel_name`); имени нет
    /// (резолвер не ответил, устройства нет) — запись не WAN, как в Go (interfaces.go:1005):
    /// иначе VPN без имени прошёл бы в WAN. Имя появится — следующий `update` даст `Up`.
    ///
    /// `address` в модели — последний непустой: пустой адрес между двумя одинаковыми не даёт
    /// `Addr`, а `ifipchanged` на стенде приходит 2–3 раза подряд с тем же адресом.
    pub fn update(
        &mut self,
        map: &BTreeMap<String, Iface>,
        own: &BTreeSet<String>,
        kernel: &dyn Fn(&Iface) -> Option<String>,
    ) -> Vec<WanChange> {
        let mut next = BTreeMap::new();
        for i in map.values() {
            if i.security_level != "public" || NON_WAN_KINDS.contains(&i.kind.as_str()) || own.contains(&i.id) {
                continue;
            }
            if kernel(i).is_none_or(|n| vpn_by_kernel_name(&n)) {
                continue;
            }
            let prev = self.wans.get(&i.id).map(|w| w.address.as_str()).unwrap_or_default();
            let address = if i.address.is_empty() { prev } else { &i.address };
            next.insert(i.id.clone(), Wan { id: i.id.clone(), up: running(i), global: i.global, priority: i.priority, address: address.to_owned() });
        }
        let main = self.global().now;
        let was_up = |id: &str| self.wans.get(id).is_some_and(|w| w.up);
        let mut changes = Vec::new();
        for (id, w) in &self.wans {
            if w.up && !next.get(id).is_some_and(|n| n.up) {
                changes.push(WanChange::Down(id.clone()));
            }
        }
        for (id, w) in &next {
            if !w.up {
                continue;
            }
            if !was_up(id) {
                changes.push(WanChange::Up(id.clone()));
            } else if self.wans[id].address != w.address {
                changes.push(WanChange::Addr(id.clone()));
            }
        }
        self.wans = next;
        // Прочие перемены и так повод выбрать WAN заново.
        if changes.is_empty()
            && let Some(now) = self.global().now.filter(|now| main.as_ref() != Some(now))
        {
            changes.push(WanChange::Addr(now));
        }
        changes
    }

    /// Все выходы в интернет модели, по возрастанию id.
    pub fn all(&self) -> impl Iterator<Item = &Wan> {
        self.wans.values()
    }

    /// Поднятый с наибольшим `priority`, при равенстве — меньший id.
    pub fn preferred(&self) -> Option<&Wan> {
        self.best(|w| w.up)
    }

    fn best(&self, ok: impl Fn(&Wan) -> bool) -> Option<&Wan> {
        // Обход по возрастанию id; `max_by_key` отдаёт последний из равных — поэтому `rev`.
        self.wans.values().rev().filter(|w| ok(w)).max_by_key(|w| w.priority)
    }

    pub fn global(&self) -> Wans {
        Wans {
            now: self.best(|w| w.up && w.global).map(|w| w.id.clone()),
            all: self.wans.values().filter(|w| w.global).map(|w| w.id.clone()).collect(),
        }
    }

    pub fn is_up(&self, id: &str) -> bool {
        self.wans.get(id).is_some_and(|w| w.up)
    }

    /// WAN для туннеля (B27): явная привязка ждёт свой WAN, авто — любой поднятый.
    pub fn pick(&self, r: &WanRef) -> Result<String, WanWait> {
        match r {
            WanRef::Auto => self.preferred().map(|w| w.id.clone()).ok_or(WanWait::NoneUp),
            WanRef::Iface(id) if self.is_up(id) => Ok(id.clone()),
            WanRef::Iface(id) => Err(WanWait::BoundDown(id.clone())),
            WanRef::Tunnel(t) => Err(WanWait::ViaTunnel(t.clone())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::ifaces::map_from_fixture;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");

    /// Имя ядра не из списка VPN — у каждой записи.
    fn plain_kernel(_: &Iface) -> Option<String> {
        Some("eth3".into())
    }

    fn ids(m: &WanModel) -> Vec<&str> {
        m.wans.keys().map(String::as_str).collect()
    }

    fn up_clone(m: &BTreeMap<String, Iface>, from: &str, id: &str) -> Iface {
        let mut i = m[from].clone();
        i.id = id.into();
        i.state = "up".into();
        i.ipv4 = "running".into();
        i
    }

    // Мутация: без проверки `kind` / без `vpn_by_kernel_name` / `up` без ipv4 → красный.
    #[test]
    fn tunnels_b26_wan_is_public_non_tunnel() {
        let mut map = map_from_fixture(KN1810);
        // Р17: `type` VPN-классов на стенде не снят — случай по имени ядра вместо записи
        // с `kind` из снятых типов. Тип неизвестен модели, `security-level public`.
        let mut vpn = up_clone(&map, "PPPoE0", "Vpn0");
        vpn.kind = "Unknown".into();
        map.insert(vpn.id.clone(), vpn);
        let kernel = |i: &Iface| Some(if i.id == "Vpn0" { "sstp0" } else { "eth3" }.to_owned());
        let mut m = WanModel::default();
        m.update(&map, &BTreeSet::new(), &kernel);
        assert_eq!(ids(&m), ["GigabitEthernet1", "PPPoE0", "WifiMaster0/AccessPoint0", "WifiMaster0/WifiStation0"]);
        assert!(!m.is_up("GigabitEthernet1"), "ipv4 pending — не поднят");
        assert!(m.is_up("PPPoE0"));
        // Тот же интерфейс с не-VPN именем — WAN (цена Р17); без имени ядра — не WAN (M5).
        let mut m = WanModel::default();
        m.update(&map, &BTreeSet::new(), &plain_kernel);
        assert!(m.is_up("Vpn0"));
        let mut m = WanModel::default();
        m.update(&map, &BTreeSet::new(), &|i: &Iface| (i.id != "PPPoE0").then(|| "eth3".to_owned()));
        assert!(!ids(&m).contains(&"PPPoE0") && m.is_up("Vpn0"));
        // Свой туннель по `own` — не WAN, даже с чужим `type`.
        let own = BTreeSet::from(["Vpn0".to_owned()]);
        let mut m = WanModel::default();
        m.update(&map, &own, &plain_kernel);
        assert!(!ids(&m).contains(&"Vpn0"));
        // Каждое начало из списка Go отсеивается, PPTP/L2TP — нет.
        for n in ["opkgtun3", "awgm0", "nwg1", "wg0", "wireguard0", "ipsec0", "sstp0", "openvpn0", "proxy0", "t2s0"] {
            assert!(vpn_by_kernel_name(n), "{n}");
        }
        for n in ["ppp0", "eth3", "l2tp0", "pptp0", "br0"] {
            assert!(!vpn_by_kernel_name(n), "{n}");
        }
    }

    // Мутация: Down для любого неподнятого / Up при повторе → красный.
    #[test]
    fn tunnels_b26_only_real_transitions_reported() {
        let mut map = map_from_fixture(KN1810);
        let mut m = WanModel::default();
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), [WanChange::Up("PPPoE0".into())]);
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), []);
        map.get_mut("Bridge0").unwrap().ipv4 = "pending".into();
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), []);
        map.get_mut("PPPoE0").unwrap().ipv4 = "pending".into();
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), [WanChange::Down("PPPoE0".into())]);
        // Пропавший поднятый — тоже Down; пропавший лежащий — ничего.
        map.get_mut("PPPoE0").unwrap().ipv4 = "running".into();
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), [WanChange::Up("PPPoE0".into())]);
        map.remove("PPPoE0");
        map.remove("GigabitEthernet1");
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), [WanChange::Down("PPPoE0".into())]);
    }

    // Мутация: сравнение с адресом карты прошлого списка вместо запомненного / Addr на
    // пустой → красный.
    #[test]
    fn tunnels_q2_same_address_twice_is_one_addr_change() {
        let mut map = map_from_fixture(KN1810);
        let mut m = WanModel::default();
        m.update(&map, &BTreeSet::new(), &plain_kernel);
        map.get_mut("PPPoE0").unwrap().address = "198.51.100.7".into();
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), [WanChange::Addr("PPPoE0".into())]);
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), []);
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), []);
        // Пустой между двумя одинаковыми — не смена.
        map.get_mut("PPPoE0").unwrap().address = String::new();
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), []);
        map.get_mut("PPPoE0").unwrap().address = "198.51.100.7".into();
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), []);
        // Адрес лежащего WAN — не Addr.
        let gi = map.get_mut("GigabitEthernet1").unwrap();
        gi.address = "192.0.2.1".into();
        assert_eq!(m.update(&map, &BTreeSet::new(), &plain_kernel), []);
    }

    #[test]
    fn tunnels_b27_bound_waits_own_wan_auto_takes_any() {
        let mut map = map_from_fixture(KN1810);
        map.get_mut("PPPoE0").unwrap().ipv4 = "pending".into();
        let isp2 = up_clone(&map, "GigabitEthernet1", "ISP2");
        map.insert(isp2.id.clone(), isp2);
        let mut m = WanModel::default();
        m.update(&map, &BTreeSet::new(), &plain_kernel);
        assert_eq!(m.pick(&WanRef::Iface("PPPoE0".into())), Err(WanWait::BoundDown("PPPoE0".into())));
        assert_eq!(m.pick(&WanRef::Iface("Nope0".into())), Err(WanWait::BoundDown("Nope0".into())));
        assert_eq!(m.pick(&WanRef::Auto), Ok("ISP2".into()));
        let t: TunnelId = "t-aaaaaa".parse().unwrap();
        assert_eq!(m.pick(&WanRef::Tunnel(t.clone())), Err(WanWait::ViaTunnel(t)));
        map.remove("ISP2");
        m.update(&map, &BTreeSet::new(), &plain_kernel);
        assert_eq!(m.pick(&WanRef::Auto), Err(WanWait::NoneUp));
    }

    #[test]
    fn tunnels_b26_preferred_by_priority_then_id() {
        let base = map_from_fixture(KN1810);
        let mut map = BTreeMap::new();
        for (id, prio) in [("B", 10), ("A", 10), ("C", 5)] {
            let mut i = up_clone(&base, "PPPoE0", id);
            i.priority = prio;
            map.insert(id.to_owned(), i);
        }
        let mut down = up_clone(&base, "PPPoE0", "D");
        down.priority = 100;
        down.ipv4 = "pending".into();
        map.insert("D".into(), down);
        let mut m = WanModel::default();
        m.update(&map, &BTreeSet::new(), &plain_kernel);
        assert_eq!(m.preferred().map(|w| w.id.as_str()), Some("A"));
        map.get_mut("C").unwrap().priority = 11;
        m.update(&map, &BTreeSet::new(), &plain_kernel);
        assert_eq!(m.preferred().map(|w| w.id.as_str()), Some("C"));
    }

    // Мутации: о смене основного не сообщать; сообщать и рядом с переходом → красный.
    #[test]
    fn tunnels_b54_new_main_wan_is_a_change() {
        let mut map = map_from_fixture(KN1810);
        map.get_mut("PPPoE0").unwrap().priority = 10;
        let mut isp2 = up_clone(&map, "PPPoE0", "ISP2");
        isp2.priority = 20;
        map.insert(isp2.id.clone(), isp2);
        let mut m = WanModel::default();
        let mut next = |map: &_| m.update(map, &BTreeSet::new(), &plain_kernel);
        next(&map);
        map.get_mut("ISP2").unwrap().priority = 5;
        assert_eq!((next(&map), next(&map)), (vec![WanChange::Addr("PPPoE0".into())], vec![]));
        map.remove("PPPoE0");
        assert_eq!(next(&map), [WanChange::Down("PPPoE0".into())]);
    }
}
