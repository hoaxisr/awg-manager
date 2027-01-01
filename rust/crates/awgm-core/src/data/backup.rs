//! Часть ядра в резервной копии (backup B2, B3): что уходит в архив из `core.json` и что из него
//! возвращается. Разборы без `..`: новое поле не компилируется, пока его не отнесли сюда или к забытым.

use super::*;
use crate::tunnel::guest::record::Checks as GuestChecks;
use crate::tunnel::record::{TunnelBackup, TunnelId};

/// Без `Debug`: внутри ключи туннелей.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreBackup {
    pub schema: u32,
    pub tunnels: BTreeMap<TunnelId, TunnelBackup>,
    pub settings: SettingsBackup,
    pub exclusive: BTreeMap<String, ModuleName>,
    /// Проверка связи туннелей модулей; в архивах до неё поля нет.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "guestChecks")]
    pub guest_checks: GuestChecks,
    /// Принятые интерфейсы: без них серверы из копии не свои и на том же роутере. На другом не совпадёт ключ.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub adopted: adopt::Records,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsBackup {
    pub auth: AuthBackup,
    pub checks: ChecksSettings,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AuthBackup {
    #[serde(deserialize_with = "ttl_hours")]
    pub session_ttl_hours: u16,
}

impl CoreData {
    pub fn backup(&self) -> CoreBackup {
        let CoreData { schema, settings, listen: _, tunnels, guest_tunnels, exclusive, adopted, ports: _, publications: _, restoring: _ } = self;
        CoreBackup {
            schema: *schema,
            tunnels: tunnels.iter().map(|(id, t)| (id.clone(), t.backup())).collect(),
            settings: settings.backup(),
            exclusive: exclusive.clone(),
            // Название и вид скажет сам модуль.
            guest_checks: guest_tunnels.iter().map(|(id, r)| (id.clone(), r.check.clone())).collect(),
            adopted: adopted.clone(),
        }
    }
}

impl Settings {
    /// Хэш ключа API не уходит и не возвращается (решение В2): ключ выпускают заново. Как и туннель загрузок: после
    /// восстановления его может не быть. Меняется здесь — вместе с `restore` ниже.
    fn backup(&self) -> SettingsBackup {
        let Settings { auth: AuthSettings { session_ttl_hours, api_key_hash: _ }, checks, updates: _ } = self;
        SettingsBackup { auth: AuthBackup { session_ttl_hours: *session_ttl_hours }, checks: checks.clone() }
    }

    pub fn restore(&mut self, b: SettingsBackup) {
        let SettingsBackup { auth: AuthBackup { session_ttl_hours }, checks } = b;
        self.auth.session_ttl_hours = session_ttl_hours;
        self.checks = checks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const PSK: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";
    /// Ключ прежней конфигурации — только в `owned.working`.
    const OLD: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDA=";

    fn interface(key: &str) -> Value {
        let awg = json!({"qlen": 0, "jc": 4, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0, "h1": "1", "h2": "", "h3": "", "h4": ""});
        json!({"privateKey": key, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": ["1.1.1.1"], "awg": awg})
    }

    fn peer() -> Value {
        json!({"publicKey": KEY, "presharedKey": PSK, "endpoint": "vpn.example.net:51820", "allowedIps": ["0.0.0.0/0"], "persistentKeepalive": "25"})
    }

    /// Намерение о туннеле: все поля, кроме `adoptedBy` — он у принятого (`taken`), а создателя там нет.
    fn intent() -> Value {
        let check = json!({"enabled": true, "method": "http", "target": "http://a/", "intervalSec": 60, "failThreshold": 3, "excludeColos": ["DME"], "hold": true, "maxLatencyMs": 150});
        json!({
            "name": "Финляндия", "enabled": true, "backend": "nativewg", "defaultRoute": false, "wan": {"iface": "PPPoE0"},
            "interface": interface(KEY), "peer": peer(), "relayPort": 20000, "check": check, "createdAt": 1798000000, "createdBy": "freevpn",
        })
    }

    fn taken() -> Value {
        let mut t = intent();
        t.as_object_mut().unwrap().remove("createdBy");
        t["adoptedBy"] = json!("phobos");
        t
    }

    fn adopted() -> Value {
        json!({"Wireguard0": {"module": "x-servers", "ownId": "s-1", "publicKey": KEY}})
    }

    /// `core.json` со всеми разделами.
    fn full() -> CoreData {
        let mut t = intent();
        t["intentRev"] = json!(7);
        t["owned"] = json!({
            "link": {"backend": "nativewg", "ndms": "Wireguard3", "kernel": "nwg3"},
            "stale": true,
            "working": {"interface": interface(OLD), "peer": peer(), "wan": "auto"},
            "holds": [{"policy": "Policy0", "name": "Дом", "order": 1}],
        });
        serde_json::from_value(json!({
            "schema": CORE_SCHEMA,
            "settings": {"auth": {"sessionTtlHours": 48, "apiKeyHash": "cafebabe"}, "checks": {"url": "http://b/"}, "updates": {"via": "t-bbbbbb"}},
            "listen": {"port": 2223, "interfaces": ["Bridge1"]},
            "tunnels": {"t-aaaaaa": t, "t-cccccc": taken()},
            "guestTunnels": {"x-foo:de-1": {"name": "Берлин", "kind": "WDTT", "check": intent()["check"]}},
            "exclusive": {"routing": "shoes"},
            "adopted": adopted(),
            "ports": {"tcp/2053": {"module": "shoes", "on": ["PPPoE0"], "closed": []}},
            "restoring": ["awgserver"],
            "publications": {"owned": ["cloud"], "claims": {"cloud": {"shoes": [{"pathPrefix": "/", "target": {"port": 8080}}]}}},
        }))
        .unwrap()
    }

    // B2: в архив — только намерение. Мутации: добавить в `TunnelBackup` `intent_rev`; не положить `relay_port` или `adopted_by`;
    // положить `api_key_hash` или `updates`; взять интерфейс из `working` → красный.
    #[test]
    fn backup_is_intent_only() {
        let mut v = serde_json::to_value(full().backup()).unwrap();
        let settings = json!({"auth": {"sessionTtlHours": 48}, "checks": {"url": "http://b/"}});
        assert_eq!(v, json!({"schema": CORE_SCHEMA, "tunnels": {"t-aaaaaa": intent(), "t-cccccc": taken()}, "settings": settings, "exclusive": {"routing": "shoes"}, "guestChecks": {"x-foo:de-1": intent()["check"]}, "adopted": adopted()}));
        for hidden in [OLD, "cafebabe", "Wireguard3", "Policy0", "Bridge1", "2053", "cloud", "Берлин", "awgserver", "t-bbbbbb"] {
            assert!(!v.to_string().contains(hidden), "{hidden}");
        }
        assert!(serde_json::from_value::<CoreBackup>(v.clone()).unwrap() == full().backup());
        // Архив до этих полей. Мутация: без `default` → красный.
        for late in ["guestChecks", "adopted"] {
            v.as_object_mut().unwrap().remove(late);
        }
        let old = serde_json::from_value::<CoreBackup>(v).unwrap();
        assert!(old.guest_checks.is_empty() && old.adopted.is_empty());
    }

    // Мутации: снять `deserialize_with` → `0` принят, красный; `restore` трогает хэш ключа API или туннель загрузок → красный.
    #[test]
    fn settings_restore_checks_ttl_and_keeps_key() {
        let mut v = serde_json::to_value(full().backup()).unwrap();
        v["settings"]["auth"]["sessionTtlHours"] = json!(0);
        assert!(serde_json::from_value::<CoreBackup>(v).is_err());

        let mut s = Settings { auth: AuthSettings { session_ttl_hours: 1, api_key_hash: Some("ab".into()) }, checks: ChecksSettings::default(), updates: UpdatesSettings { via: "t-cccccc".parse().ok() } };
        s.restore(full().backup().settings);
        assert_eq!((s.auth.session_ttl_hours, s.auth.api_key_hash.as_deref(), &*s.checks.url), (48, Some("ab"), "http://b/"));
        assert_eq!(s.updates.via, "t-cccccc".parse().ok());
    }
}
