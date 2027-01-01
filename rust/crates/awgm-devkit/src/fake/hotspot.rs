//! Устройства домашней сети и политики, по которым они идут (`ip hotspot`). Поведение — стенд KN-1810, NDMS 5.2.2, 01.01.2027.

use super::*;

/// Устройство в `show/ip/hotspot`; в настройках (`show/rc/ip/hotspot`) — только зарегистрированные.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    pub mac: String,
    pub name: String,
    pub ip: String,
    pub active: bool,
    pub registered: bool,
    pub policy: Option<String>,
}

#[derive(Debug, Default)]
pub struct Hotspot {
    pub devices: Vec<Device>,
    /// `ip hotspot policy`: интерфейс и политика.
    pub segments: Vec<(String, String)>,
}

impl FakeState {
    pub(crate) fn hotspot_at(&self, path: &str) -> Option<Value> {
        let h = &self.hotspot;
        let of = |d: &Device, mut v: Value| {
            if let Some(p) = &d.policy {
                v["policy"] = json!(p);
            }
            v
        };
        Some(match path {
            "/rci/show/rc/ip/hotspot" => {
                let hosts: Vec<Value> = h.devices.iter().filter(|d| d.registered).map(|d| of(d, json!({"mac": d.mac, "access": "permit", "permit": true}))).collect();
                let segments: Vec<Value> = h.segments.iter().map(|(i, p)| json!({"interface": i, "policy": p})).collect();
                json!({"policy": segments, "host": hosts, "auto-register": {"disable": false}})
            }
            "/rci/show/ip/hotspot" => {
                let of = |d: &Device| of(d, json!({"mac": d.mac, "name": d.name, "ip": d.ip, "active": d.active, "registered": d.registered}));
                json!({"host": h.devices.iter().map(of).collect::<Vec<_>>()})
            }
            _ => return None,
        })
    }

    /// Команда `ip hotspot host`; `None` — команда не о ней. Политику, которой нет, она не создаёт.
    pub(crate) fn hotspot_cmd(&mut self, cmd: &Value) -> Option<Value> {
        let host = cmd.pointer("/ip/hotspot/host")?;
        let mac = host["mac"].as_str()?;
        let said = |status: &str, message: String| json!({"ip": {"hotspot": {"host": {"policy": {"status": [{"status": status, "message": message}]}}}}});
        let Some(d) = self.hotspot.devices.iter_mut().find(|d| d.mac == mac && d.registered) else {
            return Some(said("error", format!("host \"{mac}\" is unregistered.")));
        };
        let policy = host["policy"].as_str();
        if policy.is_some_and(|p| !self.policies.contains_key(p)) {
            return Some(said("error", "no input.".into()));
        }
        d.policy = policy.map(str::to_owned);
        Some(said("message", format!("policy of host \"{mac}\" has been changed.")))
    }
}

impl FakeNdms {
    /// Устройства и сегменты — посмотреть или поправить, как человек в веб-интерфейсе.
    pub fn hotspot<T>(&self, f: impl FnOnce(&mut Hotspot) -> T) -> T {
        f(&mut self.st.lock().unwrap().hotspot)
    }

    /// Зарегистрированное устройство в сети.
    pub fn set_device(&self, mac: &str, name: &str, policy: Option<&str>) {
        let d = Device { mac: mac.into(), name: name.into(), ip: "192.168.1.20".into(), active: true, registered: true, policy: policy.map(str::to_owned) };
        self.hotspot(|h| h.devices.push(d));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{call, post};

    const MAC: &str = "02:00:00:00:00:0a";

    async fn bind(f: &FakeNdms, mac: &str, policy: Value) -> String {
        let r = post(f, json!({"ip": {"hotspot": {"host": {"mac": mac, "policy": policy}}}})).await;
        r["ip"]["hotspot"]["host"]["policy"]["status"][0]["message"].as_str().unwrap().to_owned()
    }

    async fn rc(f: &FakeNdms) -> Value {
        serde_json::from_str::<Value>(&call(f.addr(), "GET", "/rci/show/rc/ip/hotspot", "").await.1).unwrap()["host"][0]["policy"].clone()
    }

    // Мутации: незарегистрированное принять; политику, которой нет, принять или создать; удаление политики не снимает
    // привязок — красный.
    #[tokio::test]
    async fn binding_refusals_and_policy_removal_as_router() {
        let f = FakeNdms::start(KN1810).await;
        f.set_device(MAC, "Ноутбук", None);
        assert_eq!(bind(&f, "02:00:00:00:00:0b", json!("Policy9")).await, "host \"02:00:00:00:00:0b\" is unregistered.");
        assert_eq!(bind(&f, MAC, json!("Policy9")).await, "no input.");
        assert!(f.policies(|p| p.is_empty()));
        post(&f, json!({"ip": {"policy": {"Policy9": {"description": "Дети", "standalone": true}}}})).await;
        assert_eq!(f.policies(|p| p["Policy9"]["standalone"].clone()), true);
        post(&f, json!({"ip": {"policy": {"Policy9": {"standalone": {"no": true}}}}})).await;
        assert!(f.policies(|p| p["Policy9"].get("standalone").is_none()));
        bind(&f, MAC, json!("Policy9")).await;
        assert_eq!(rc(&f).await, "Policy9");
        bind(&f, MAC, json!({"no": true})).await;
        assert_eq!(rc(&f).await, Value::Null);
        bind(&f, MAC, json!("Policy9")).await;
        post(&f, json!({"ip": {"policy": {"Policy9": {"no": true}}}})).await;
        assert_eq!((rc(&f).await, f.policies(|p| p.is_empty())), (Value::Null, true));
    }
}
