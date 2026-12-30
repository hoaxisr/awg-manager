//! Пиры Wireguard фейка: команды, чтения и правка, как в веб-морде.

use super::*;

pub(super) struct FakePeer {
    pub(super) iface: String,
    key: String,
    address: String,
    /// Сколько чтений ещё увидят `0.0.0.0`.
    lag: u32,
    /// Привязка (`connect`) в настройках: `{"via": …}`; `null` — подключён без неё.
    connect: Value,
}

impl FakePeer {
    /// Пир в `show/rc/interface/`.
    pub(super) fn rc(&self) -> Value {
        if self.connect.is_null() { json!({"key": self.key}) } else { json!({"key": self.key, "connect": self.connect}) }
    }
}

impl FakeState {
    /// Пиры команды, как у роутера (стенд KN-1810, NDMS 5.2.2, 27.12): снятие отсутствующего — отказ; любое
    /// другое поле заводит пира с этим ключом, и отвергнутое (`ok: false`) тоже — но без адреса.
    pub(super) fn peer_cmd(&mut self, cmd: &Value, ok: bool) -> Option<Value> {
        let mut said = None;
        for (id, v) in cmd.get("interface")?.as_object()? {
            for p in v["wireguard"]["peer"].as_array().into_iter().flatten() {
                let key = p["key"].as_str().unwrap_or_default();
                let at = self.peers.iter().position(|q| q.iface == *id && q.key == key);
                if p["no"] == true {
                    match at {
                        Some(n) if ok => drop(self.peers.remove(n)),
                        None if ok => {
                            let why = json!({"status": "error", "code": "7471107", "ident": "Command::Root", "message": "no input [http/rci 127.0.0.1]."});
                            said = Some(json!({"interface": {id.as_str(): {"wireguard": {"peer": {"status": [why]}}}}}));
                        }
                        _ => {}
                    }
                    continue;
                }
                let n = at.unwrap_or(self.peers.len());
                if at.is_none() {
                    self.peers.push(FakePeer { iface: id.clone(), key: key.into(), address: "0.0.0.0".into(), lag: 0, connect: Value::Null });
                }
                let address = p["endpoint"]["address"].as_str().and_then(|a| a.rsplit_once(':'));
                if let Some((ip, _)) = address.filter(|_| ok) {
                    (self.peers[n].address, self.peers[n].lag) = (ip.into(), self.peer_lag);
                }
                if let Some(c) = p.get("connect").filter(|_| ok) {
                    self.peers[n].connect = if c["via"].is_string() { c.clone() } else { Value::Null };
                }
            }
        }
        said
    }

    /// Ответ на `show/interface/<id>/wireguard/peer` (путь — в нижнем регистре); `None` — путь не тот.
    pub(crate) fn peers_at(&mut self, path: &str) -> Option<Value> {
        let id = path.strip_prefix("/rci/show/interface/")?.strip_suffix("/wireguard/peer")?;
        let mut out = Vec::new();
        for p in self.peers.iter_mut().filter(|p| p.iface.to_lowercase() == id) {
            let address = if p.lag > 0 { "0.0.0.0" } else { &p.address };
            out.push(json!({"public-key": p.key, "remote-endpoint-address": address}));
            p.lag = p.lag.saturating_sub(1);
        }
        Some(Value::Array(out))
    }

    /// Записи `id` не стало: ушли её пиры, а привязку к ней роутер стирает и у чужих (стенд KN-1810).
    pub(super) fn peers_of_gone(&mut self, id: &str) {
        self.peers.retain(|p| p.iface != id);
        for p in self.peers.iter_mut().filter(|p| p.connect["via"] == id) {
            p.connect = Value::Null;
        }
    }
}

impl FakeNdms {
    /// Пиры записи по порядку: ключ и адрес сервера.
    pub fn peers(&self, iface: &str) -> Vec<(String, String)> {
        self.st.lock().unwrap().peers.iter().filter(|p| p.iface == iface).map(|p| (p.key.clone(), p.address.clone())).collect()
    }

    /// Пиров записи сняли в веб-морде.
    pub fn drop_peers(&self, iface: &str) {
        self.st.lock().unwrap().peers.retain(|p| p.iface != iface);
    }

    /// Пир записи, уже с адресом в ядре.
    pub fn set_peer(&self, iface: &str, key: &str, address: &str) {
        self.st.lock().unwrap().peers.push(FakePeer { iface: iface.into(), key: key.into(), address: address.into(), lag: 0, connect: Value::Null });
    }

    /// Адрес, поставленный командой дальше, первые `n` чтений ещё `0.0.0.0`: NDMS отвечает на
    /// команду раньше, чем отдаёт адрес ядру.
    pub fn peer_lag(&self, n: u32) {
        self.st.lock().unwrap().peer_lag = n;
    }

    /// Пиры записи привязаны (`connect`) к интерфейсу `via`.
    pub fn bind_peers(&self, iface: &str, via: &str) {
        for p in self.st.lock().unwrap().peers.iter_mut().filter(|p| p.iface == iface) {
            p.connect = json!({"via": via});
        }
    }
}
