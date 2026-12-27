//! Хуки NDMS (rci B13): скрипт `50-awgm-core.sh` в `/opt/etc/ndm/*.d/` дописывает по строке
//! на событие в spool на tmpfs, ядро читает файл через inotify. Каталоги и файлы Go 2.x
//! (`50-awg-manager.sh`, `/var/run/awg-manager/`) не читаются и не трогаются.

mod script;
mod spool;

pub use script::{install, remove};
pub use spool::{SpoolLock, SpoolReader, spawn_reader};

pub const SPOOL_FILE: &str = "ndm-hooks";
pub const SCRIPT_NAME: &str = "50-awgm-core.sh";
pub const NDM_DIR: &str = "/opt/etc/ndm";

/// Имена — как каталоги хуков NDMS (`ifcreated.d` …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    IfCreated,
    IfDestroyed,
    IfLayerChanged,
    IfIpChanged,
    /// Роутер сверил часы по NTP. Не об интерфейсе: остальные поля `Hook` пусты.
    Time,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub kind: HookKind,
    pub id: String,
    pub system_name: String,
    pub layer: String,
    pub level: String,
    pub address: String,
}

/// Ёмкость канала к потребителю (у читателя и у приёмника фасада, Р23): при медленном
/// потребителе читатель ждёт, строки лежат в файле.
pub const HOOKS_CAP: usize = 64;

/// Строка spool: пары через `&`, ключ до первого `=`. Значения сырые, без percent-декодирования:
/// скрипт пишет их как есть, а `%` в IPv6 с зоной (`fe80::1%br0`) декодер отверг бы или исказил.
/// `t=` (аптайм в момент хука) — диагностика, не разбирается.
/// Повтор ключа — побеждает первое значение (как `url.Values.Get` в Go 2.x).
pub fn parse_line(line: &str) -> Option<Hook> {
    let [mut kind, mut id, mut system_name, mut layer, mut level, mut address] = [None::<&str>; 6];
    for kv in line.split('&') {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let slot = match k {
            "type" => &mut kind,
            "id" => &mut id,
            "system_name" => &mut system_name,
            "layer" => &mut layer,
            "level" => &mut level,
            "address" => &mut address,
            _ => continue,
        };
        slot.get_or_insert(v);
    }
    let kind = match kind.unwrap_or_default() {
        "ifcreated" => HookKind::IfCreated,
        "ifdestroyed" => HookKind::IfDestroyed,
        "iflayerchanged" => HookKind::IfLayerChanged,
        "ifipchanged" => HookKind::IfIpChanged,
        "time" => HookKind::Time,
        _ => return None,
    };
    Some(Hook {
        kind,
        id: id.unwrap_or_default().into(),
        system_name: system_name.unwrap_or_default().into(),
        layer: layer.unwrap_or_default().into(),
        level: level.unwrap_or_default().into(),
        address: address.unwrap_or_default().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rci_b13_parse_line_all_fields() {
        let h = parse_line("type=ifipchanged&id=Wireguard0&system_name=nwg0&layer=ipv4&level=running&address=10.0.0.1&t=1.5")
            .unwrap();
        assert_eq!(h.kind, HookKind::IfIpChanged);
        assert_eq!(h.id, "Wireguard0");
        assert_eq!(h.system_name, "nwg0");
        assert_eq!(h.layer, "ipv4");
        assert_eq!(h.level, "running");
        assert_eq!(h.address, "10.0.0.1");
        for (t, k) in [
            ("ifcreated", HookKind::IfCreated),
            ("ifdestroyed", HookKind::IfDestroyed),
            ("iflayerchanged", HookKind::IfLayerChanged),
            ("ifipchanged", HookKind::IfIpChanged),
            ("time", HookKind::Time),
        ] {
            assert_eq!(parse_line(&format!("type={t}&id=X")).unwrap().kind, k);
        }
    }

    #[test]
    fn rci_b13_ipv6_zone_not_decoded() {
        let h = parse_line("type=ifipchanged&id=X&address=fe80::1%25br0&t=").unwrap();
        assert_eq!(h.address, "fe80::1%25br0");
        let h = parse_line("type=ifipchanged&id=X&address=fe80::1%br0").unwrap();
        assert_eq!(h.address, "fe80::1%br0");
    }

    #[test]
    fn rci_b13_unknown_type_ignored() {
        assert_eq!(parse_line("type=ifrenamed&id=X"), None);
        assert_eq!(parse_line("id=X&system_name=y"), None);
        // §6: обрезанный и мусорный ввод — None, не паника.
        for s in ["", "&", "=", "type", "type=", "type=ifcreated=x", "\u{0}\u{ff}&&==", "t=1&&&"] {
            assert_eq!(parse_line(s), None, "{s:?}");
        }
    }

    #[test]
    fn rci_b13_duplicate_key_first_wins() {
        let h = parse_line("type=ifcreated&id=A&type=bogus&id=B&address=1&address=2").unwrap();
        assert_eq!((h.kind, h.id.as_str(), h.address.as_str()), (HookKind::IfCreated, "A", "1"));
        assert_eq!(parse_line("type=bogus&type=ifcreated&id=A"), None);
    }
}
