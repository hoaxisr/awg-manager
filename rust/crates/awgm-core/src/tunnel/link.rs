//! Связь записи с системой и метка владения (ADR-0010). Имена интерфейсов строятся и
//! разбираются ТОЛЬКО здесь: остальной код берёт их из `Link` (страж ниже).

use std::collections::{BTreeMap, BTreeSet};

use awgm_proto::ndms::{DESCRIPTION_MAX, IfaceClass, LABEL_OPEN};

use serde::{Deserialize, Serialize};

use super::record::{Backend, Records, TunnelId};
use crate::ndms::ifaces::Iface;

/// Интерфейс туннеля в системе: id NDMS и имя ядра, как их назвала система.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    backend: Backend,
    ndms: String,
    kernel: String,
}

impl Link {
    pub fn backend(&self) -> Backend {
        self.backend
    }

    pub fn ndms(&self) -> &str {
        &self.ndms
    }

    pub fn kernel(&self) -> &str {
        &self.kernel
    }

    /// Только из наблюдения системы (подтверждённое создание, проверка записи).
    pub(in crate::tunnel) fn from_system(backend: Backend, ndms: String, kernel: String) -> Link {
        Link { backend, ndms, kernel }
    }
}

/// Описание интерфейса NDMS: `<имя> [awgm:<id>]`, всё ≤ 256 байт. Режется имя, не метка:
/// без метки запись перестала бы быть нашей (tunnels B1).
pub fn description(name: &str, id: &TunnelId) -> String {
    let label = format!(" {LABEL_OPEN}{id}]");
    let mut end = name.len().min(DESCRIPTION_MAX - label.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{label}", &name[..end])
}

/// Имя, которое даёт импорт nativewg: только WireguardN (П5, кредит импорта).
pub fn nativewg_name(id: &str) -> bool {
    id.starts_with("Wireguard")
}

/// Владелец записи NDMS по описанию. Метка — только в самом конце: импорт и чужая правка
/// пишут произвольный текст, метка в середине — не наша (tunnels B1).
pub fn owner(description: &str) -> Option<TunnelId> {
    description.strip_suffix(']')?.rsplit_once(LABEL_OPEN)?.1.parse().ok()
}

/// `owner` интерфейса вида, который заводит туннель.
pub fn tunnel_of(i: &Iface) -> Option<TunnelId> {
    let class = [IfaceClass::OpkgTun, IfaceClass::Wireguard].iter().any(|c| c.as_str() == i.kind);
    owner(&i.description).filter(|_| class)
}

/// Младший свободный номер класса (В3): `<Класс><N>` нет в свежем списке `listed`, не
/// `taken` (`link`/`creating` туннелей ядра) и у `OpkgTun` нет устройства `opkgtun<N>` —
/// живое устройство без записи создание не переживёт (rci B7). Таблиц пределов нет: предел
/// знает прошивка (`index N is too large`). Верхней границы нет — `listed` конечен, цикл
/// кончается.
pub fn guest_free(class: IfaceClass, listed: &BTreeMap<String, Iface>, taken: &dyn Fn(&str) -> bool, device_exists: &dyn Fn(&str) -> bool) -> String {
    let free = |n: u32| {
        let id = format!("{}{n}", class.as_str());
        let busy = listed.contains_key(&id) || taken(&id) || (class == IfaceClass::OpkgTun && device_exists(&format!("opkgtun{n}")));
        (!busy).then_some(id)
    };
    (0..).find_map(free).expect("номер найдётся: занятых конечное число")
}

/// Младший свободный `OpkgTun<N>` туннеля ядра — правило `guest_free`; id занят и `link`
/// другого туннеля: запись могла пропасть мимо нас (потерянный IfDestroyed), и новый туннель
/// на том же id стал бы «чужим» для прежнего (F517), — и `creating` другого туннеля: номер
/// выбран им и создаётся сейчас (или его создание прервалось, Р22).
pub fn free_opkgtun(listed: &BTreeMap<String, Iface>, records: &Records, device_exists: &dyn Fn(&str) -> bool) -> String {
    guest_free(IfaceClass::OpkgTun, listed, &|id| taken_by_tunnels(records, id), device_exists)
}

/// id NDMS занят туннелем ядра: его `link` или его `creating` (пул общий с модулями, В3).
pub fn taken_by_tunnels(records: &Records, id: &str) -> bool {
    records.iter().any(|(_, t)| t.link().is_some_and(|l| l.ndms() == id) || t.creating() == Some(id))
}

/// Устройства `opkgtun<N>` из перечня sysfs — снимок для `free_opkgtun` внутри мутатора
/// хранилища (там sysfs не читаем: мутатор чистый и быстрый).
pub fn live_opkgtun_devices(sysfs_names: &[String]) -> BTreeSet<String> {
    sysfs_names
        .iter()
        .filter(|d| d.strip_prefix("opkgtun").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CoreData;
    use crate::ndms::ifaces::map_from_fixture;
    use crate::testutil::prod_sources;
    use crate::tunnel::record;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");

    fn id(s: &str) -> TunnelId {
        s.parse().unwrap()
    }

    #[test]
    fn tunnels_adr13_description_truncates_on_char_boundary() {
        // "a" сдвигает чётность: байт 240 (256 − метка 16) — середина "я", без отступа к
        // границе символа срез паникует.
        let name = format!("a{}", "я".repeat(150));
        assert_eq!(name.len(), 301);
        assert!(!name.is_char_boundary(DESCRIPTION_MAX - " [awgm:t-aaaaaa]".len()));
        let d = description(&name, &id("t-aaaaaa"));
        assert!(d.len() <= DESCRIPTION_MAX, "{}", d.len());
        assert!(d.ends_with(" [awgm:t-aaaaaa]"), "{d}");
        let kept = d.strip_suffix(" [awgm:t-aaaaaa]").unwrap();
        assert_eq!(kept, format!("a{}", "я".repeat(119)));
        assert_eq!(owner(&d), Some(id("t-aaaaaa")));
        // Короткое имя — целиком.
        assert_eq!(description("home", &id("t-aaaaaa")), "home [awgm:t-aaaaaa]");
    }

    // Мутация: первая метка вместо последней / метка не в конце → красный.
    #[test]
    fn tunnels_b1_owner_label_only_at_end() {
        assert_eq!(owner("x [awgm:t-bbbbbb] y [awgm:t-aaaaaa]"), Some(id("t-aaaaaa")));
        for d in ["[awgm:t-aaaaaa] x", "awg0", "", "x [awgm:awg0]", "x [awgm:t-aaaaaa"] {
            assert_eq!(owner(d), None, "{d:?}");
        }
    }

    // Метка интерфейса модуля (`awgm_proto::ndms::labeled`) туннелю ядра не принадлежит.
    // Мутация: `TunnelId::from_str` принимает любую строку → `Some`, красный.
    #[test]
    fn tunnels_module_label_is_not_tunnel_owner() {
        assert_eq!(owner("x [awgm:hello/srv-1]"), None);
    }

    // Мутация: без проверки устройства → OpkgTun1, красный.
    #[test]
    fn tunnels_adr10_free_opkgtun_skips_listed_and_live_devices() {
        let mut m = map_from_fixture(KN1810);
        assert!(m.contains_key("OpkgTun10"));
        let mut i = m["OpkgTun10"].clone();
        i.id = "OpkgTun0".into();
        m.insert(i.id.clone(), i);
        let none = Records::default();
        assert_eq!(free_opkgtun(&m, &none, &|d| d == "opkgtun1"), "OpkgTun2");
    }

    // В3: пула нет — заняты `OpkgTun0…16` → `OpkgTun17`. Мутация: вернуть границу 16 → красный.
    #[test]
    fn tunnels_opkgtun_number_has_no_pool_limit() {
        let mut m = map_from_fixture(KN1810);
        for n in 0..=16 {
            let mut i = m["OpkgTun10"].clone();
            i.id = format!("OpkgTun{n}");
            m.insert(i.id.clone(), i);
        }
        assert_eq!(free_opkgtun(&m, &Records::default(), &|_| false), "OpkgTun17");
        let names = ["opkgtun3", "opkgtun20", "eth0", "opkgtun", "opkgtunx"].map(String::from);
        assert_eq!(live_opkgtun_devices(&names), ["opkgtun3".to_owned(), "opkgtun20".to_owned()].into());
    }

    // В3: пул общий с туннелями ядра. Мутация: не спрашивать `taken` → OpkgTun1, красный.
    #[test]
    fn guest_free_shared_pool() {
        let mut m = map_from_fixture(KN1810);
        let mut i = m["OpkgTun10"].clone();
        i.id = "OpkgTun0".into();
        m.insert(i.id.clone(), i);
        let taken = |id: &str| id == "OpkgTun1" || id == "Wireguard1";
        assert_eq!(guest_free(IfaceClass::OpkgTun, &m, &taken, &|d| d == "opkgtun2"), "OpkgTun3");
        // Подряд занято до 40 — границы нет.
        assert_eq!(guest_free(IfaceClass::OpkgTun, &m, &|id| id != "OpkgTun40" && id != "OpkgTun10", &|d| d == "opkgtun10"), "OpkgTun40");
        assert!(m.contains_key("Wireguard0"));
        assert_eq!(guest_free(IfaceClass::Wireguard, &m, &taken, &|_| true), "Wireguard2");
        assert_eq!(guest_free(IfaceClass::Proxy, &m, &taken, &|_| true), "Proxy0");
    }

    // Мутация: без проверки `link` записей → OpkgTun2, красный.
    #[test]
    fn tunnels_f517_free_opkgtun_skips_ids_linked_by_records() {
        let mut m = map_from_fixture(KN1810);
        let mut i = m["OpkgTun10"].clone();
        i.id = "OpkgTun0".into();
        m.insert(i.id.clone(), i);
        let mut d = CoreData::default();
        for (n, t) in ["t-aaaaaa", "t-bbbbbb"].into_iter().enumerate() {
            record::create(&mut d, id(t), record::sample(&format!("tun{n}")), None, 1).unwrap();
        }
        let l = Link::from_system(Backend::Kernel, "OpkgTun1".into(), "opkgtun1".into());
        record::set_link(&mut d, &id("t-aaaaaa"), Some(l)).unwrap();
        assert_eq!(free_opkgtun(&m, &d.tunnels, &|d| d == "opkgtun2"), "OpkgTun3");
        // Номер, выбранный другим туннелем (`creating`), тоже занят.
        record::set_creating(&mut d, &id("t-bbbbbb"), Some("OpkgTun3".into())).unwrap();
        assert_eq!(free_opkgtun(&m, &d.tunnels, &|d| d == "opkgtun2"), "OpkgTun4");
    }

    const NAMES: [&str; 7] = ["OpkgTun", "opkgtun", "Wireguard", "nwg", "wg", "awg", "t2s"];

    /// Р17: единственное исключение — тело `fn vpn_by_kernel_name` в `tunnel/wan.rs`.
    /// Вырезается ровно оно (до парной скобки), остальной файл проверяется.
    const R17_FILE: &str = "tunnel/wan.rs";
    const R17_FN: &str = "fn vpn_by_kernel_name(";

    fn without_r17_fn(code: &str) -> String {
        let Some(at) = code.find(R17_FN) else { return code.to_owned() };
        let Some(open) = code[at..].find('{').map(|i| at + i) else { return code.to_owned() };
        let mut depth = 0;
        for (i, c) in code[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => continue,
            }
            if depth == 0 {
                return format!("{}{}", &code[..at], &code[open + i + 1..]);
            }
        }
        code.to_owned()
    }

    /// Сборка имени форматированием (`OpkgTun{…}`) и разбор строкой
    /// (`strip_prefix("OpkgTun…`, …). Сравнение `type == "Wireguard"` — не разбор.
    /// Ограничение: страж текстовый — префикс через константу (`const P = "OpkgTun"`,
    /// `strip_prefix(P)`), `concat!` или `format!("{P}{n}")` он не видит; это ловит ревью.
    fn name_violations(code: &str) -> Vec<String> {
        let mut out = Vec::new();
        for n in NAMES {
            if code.contains(&format!("{n}{{")) {
                out.push(format!("{n}{{"));
            }
            for f in ["strip_prefix(", "trim_start_matches(", "starts_with("] {
                let mut rest = code;
                while let Some(at) = rest.find(f) {
                    rest = &rest[at + f.len()..];
                    if rest.trim_start().starts_with(&format!("\"{n}")) {
                        out.push(format!("{f}\"{n}"));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn tunnels_adr10_names_formatted_only_in_link() {
        // Самотест: подложенные нарушения страж находит, разрешённое — нет.
        assert!(!name_violations(r#"let s = format!("OpkgTun{n}");"#).is_empty());
        assert!(!name_violations(r#"id.strip_prefix( "Wireguard")"#).is_empty());
        assert!(!name_violations(r#"d.starts_with("nwg")"#).is_empty());
        assert!(name_violations(r#"if t == "Wireguard" { x.starts_with("Proxy") }"#).is_empty());
        // Исключение Р17: литерал внутри `vpn_by_kernel_name` пропущен, снаружи — пойман.
        let r17 = r#"fn vpn_by_kernel_name(n: &str) -> bool { if n.is_empty() { return false } n.starts_with("wg") }
            fn other(n: &str) -> bool { n.starts_with("awg") }"#;
        assert_eq!(name_violations(&without_r17_fn(r17)), [r#"starts_with("awg"#]);
        let mut bad = Vec::new();
        for (rel, code) in prod_sources() {
            if rel == "tunnel/link.rs" {
                continue;
            }
            let code = if rel == R17_FILE { without_r17_fn(&code) } else { code };
            for v in name_violations(&code) {
                bad.push(format!("{rel}: {v}"));
            }
        }
        assert!(bad.is_empty(), "имя интерфейса вне tunnel/link.rs (ADR-0010): {bad:?}");
    }
}
