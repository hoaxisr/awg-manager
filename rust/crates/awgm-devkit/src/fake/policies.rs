//! Политики доступа фейка (`ip policy`). Поведение — стенд KN-1810, NDMS 5.2.2, 31.12.

use super::*;

fn denied(id: &str) -> Value {
    json!({"no": true, "enabled": false, "interface": id})
}

fn said(status: &str, code: &str, message: String) -> Value {
    json!({"status": [{"status": status, "code": code, "ident": "Network::PolicyTable", "message": message}]})
}

impl FakeState {
    /// Интерфейсы, которые роутер даёт разрешить в политике: с `global: true`.
    fn globals(&self) -> impl Iterator<Item = &str> {
        self.list.values().filter(|e| e["global"] == true).filter_map(|e| e["id"].as_str())
    }

    pub(crate) fn rc_policies(&self) -> Value {
        if self.policies.is_empty() { json!([]) } else { Value::Object(self.policies.clone()) }
    }

    /// Снесённый интерфейс роутер убирает и из политик (стенд 01.01.2027).
    pub(crate) fn policies_of_gone(&mut self, id: &str) {
        for list in self.policies.values_mut().filter_map(|v| v["permit"].as_array_mut()) {
            list.retain(|e| e["interface"] != id);
        }
    }

    /// Команда `ip policy <имя>`; `None` — команда не о них. Несуществующую политику любая
    /// команда СОЗДАЁТ, с записью `no` на каждый global-интерфейс.
    pub(crate) fn policy_cmd(&mut self, cmd: &Value) -> Option<Value> {
        let names = cmd.pointer("/ip/policy")?.as_object()?;
        // Список permit массивом шлют только модули — фейк его не моделирует.
        if names.values().any(|v| v["permit"].is_array()) {
            return None;
        }
        let mut out = serde_json::Map::new();
        for (name, v) in names {
            if v["no"] == true {
                self.policies.remove(name);
                self.hotspot.devices.iter_mut().filter(|d| d.policy.as_ref() == Some(name)).for_each(|d| d.policy = None);
                out.insert(name.clone(), said("message", "25362435", format!("removed policy \"{name}\".")));
                continue;
            }
            let mut of = if self.policies.contains_key(name) {
                said("message", "25362434", format!("policy \"{name}\" exists."))
            } else {
                let permit: Vec<Value> = self.globals().map(denied).collect();
                self.policies.insert(name.clone(), json!({"permit": permit}));
                said("message", "25362433", format!("created policy \"{name}\"."))
            };
            if let Some(d) = v["description"].as_str() {
                self.policies.get_mut(name)?["description"] = json!(d);
                of["description"] = said("message", "25362443", format!("\"{name}\": updated description."));
            }
            match &v["standalone"] {
                Value::Bool(true) => self.policies.get_mut(name)?["standalone"] = json!(true),
                s if s["no"] == true => drop(self.policies.get_mut(name)?.as_object_mut()?.remove("standalone")),
                _ => {}
            }
            if let Some(p) = v.get("permit") {
                of["permit"] = self.permit_cmd(name, p);
            }
            out.insert(name.clone(), of);
        }
        Some(json!({"ip": {"policy": out}}))
    }

    /// Разрешённые стоят первыми по порядку, снятые — в конце; `order` — место среди
    /// разрешённых, не больше их числа.
    fn permit_cmd(&mut self, name: &str, p: &Value) -> Value {
        let id = p["interface"].as_str().unwrap_or_default().to_owned();
        let no = p["no"] == true;
        if !self.globals().any(|g| g == id) {
            let code = if no { "25362490" } else { "25362475" };
            return said("error", code, format!("\"{name}\": no such global interface: {id}."));
        }
        let Some(list) = self.policies.get_mut(name).and_then(|v| v["permit"].as_array_mut()) else { return json!({}) };
        let allowed = list.iter().filter(|e| e["no"] != true).count();
        let at = list.iter().position(|e| e["interface"] == id.as_str());
        let listed = at.is_some_and(|i| list[i]["no"] != true);
        let order = p["order"].as_u64().map(|n| n as usize);
        if no {
            if listed || at.is_none() {
                if let Some(i) = at {
                    list.remove(i);
                }
                list.push(denied(&id));
            }
            return said("message", "25362487", format!("\"{name}\": set no permission to use {id}."));
        }
        if let Some(n) = order.filter(|n| *n > allowed) {
            return said("error", "25362479", format!("\"{name}\": invalid order: {n}."));
        }
        if order.is_some() || !listed {
            if let Some(i) = at {
                list.remove(i);
            }
            let rest = list.iter().filter(|e| e["no"] != true).count();
            list.insert(order.map_or(rest, |n| n.min(rest)), json!({"enabled": true, "interface": id}));
        }
        said("message", "25362472", format!("\"{name}\": set permission to use {id}."))
    }
}

impl FakeNdms {
    /// Политики доступа — посмотреть или поправить, как человек в веб-интерфейсе.
    pub fn policies<T>(&self, f: impl FnOnce(&mut serde_json::Map<String, Value>) -> T) -> T {
        f(&mut self.st.lock().unwrap().policies)
    }
}

#[cfg(test)]
#[path = "policies_tests.rs"]
mod tests;
