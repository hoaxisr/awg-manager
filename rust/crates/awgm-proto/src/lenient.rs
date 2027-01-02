//! Разбор ответов ядра и каталога компонентов: неизвестные поля пропускаются на любой глубине, даже если тип их запрещает
//! (`deny_unknown_fields`). Те же типы лежат в телах запросов и в файлах — там запрет нужен, а ответ
//! нового ядра с новым полем старый модуль обязан прочитать.

use serde::de::value::{MapDeserializer, SeqDeserializer};
use serde::de::{DeserializeOwned, Deserializer, IntoDeserializer, Visitor};
use serde::{Deserialize, forward_to_deserialize_any};
use serde_json::{Error, Value};

pub fn from_slice<T: DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    from_value(serde_json::from_slice(body)?)
}

pub fn from_value<T: DeserializeOwned>(from: Value) -> Result<T, Error> {
    T::deserialize(Lenient(from))
}

/// `deserialize_with` поля частичной правки, которое `null` стирает: `Some(None)` — прислан `null`,
/// `None` (с `default`) — не прислано.
pub fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(from: D) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(from).map(Some)
}

struct Lenient(Value);

impl IntoDeserializer<'_, Error> for Lenient {
    type Deserializer = Lenient;

    fn into_deserializer(self) -> Lenient {
        self
    }
}

impl<'de> Deserializer<'de> for Lenient {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.0 {
            Value::Array(items) => visitor.visit_seq(SeqDeserializer::new(items.into_iter().map(Lenient))),
            Value::Object(map) => visitor.visit_map(MapDeserializer::new(map.into_iter().map(|(k, v)| (k, Lenient(v))))),
            plain => plain.deserialize_any(visitor),
        }
    }

    fn deserialize_struct<V: Visitor<'de>>(mut self, _: &'static str, fields: &'static [&'static str], visitor: V) -> Result<V::Value, Error> {
        if let Value::Object(map) = &mut self.0 {
            map.retain(|k, _| fields.contains(&k.as_str()));
        }
        self.deserialize_any(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if self.0.is_null() { visitor.visit_none() } else { visitor.visit_some(self) }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _: &'static str, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    // Внутрь варианта терпимость не идёт: вариантов с полями в ответах ядра нет.
    fn deserialize_enum<V: Visitor<'de>>(self, name: &'static str, variants: &'static [&'static str], visitor: V) -> Result<V::Value, Error> {
        self.0.deserialize_enum(name, variants, visitor)
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        unit unit_struct seq tuple tuple_struct map identifier ignored_any
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exclusive::ExclusiveState;
    use crate::ndms::{AclSet, CreatedIface, Egress, IfaceOut, WireguardOut, WriteReply};
    use crate::ports::PortView;
    use crate::publications::PublicationView;
    use crate::tunnel::Tunnel;
    use serde::Serialize;
    use serde_json::json;

    /// Лишнее поле в каждом объекте, кроме вариантов перечислений.
    fn grown(v: &Value) -> Value {
        let added = ("addedLater".to_owned(), json!({"a": [1]}));
        let deeper = |k: &str, v: &Value| if ["wan", "target"].contains(&k) { v.clone() } else { grown(v) };
        match v {
            Value::Array(a) => a.iter().map(grown).collect(),
            Value::Object(m) => m.iter().map(|(k, v)| (k.clone(), deeper(k, v))).chain([added]).collect(),
            plain => plain.clone(),
        }
    }

    fn reads_grown<T: DeserializeOwned + Serialize>(v: &Value) {
        let read: T = from_slice(grown(v).to_string().as_bytes()).unwrap_or_else(|e| panic!("{v}: {e}"));
        assert_eq!(&serde_json::to_value(&read).unwrap(), v);
    }

    // Все ответы, которые читает `Core`. Мутации: не отбирать поля; отдавать вложенное как `Value` → красный.
    #[test]
    fn replies_with_added_fields_are_read() {
        let tunnel: Value = serde_json::from_str(include_str!("../testdata/tunnel.json")).unwrap();
        assert!(serde_json::from_value::<Tunnel>(grown(&tunnel)).is_err(), "сам тип строгий");
        reads_grown::<Vec<Tunnel>>(&json!([tunnel]));
        reads_grown::<ExclusiveState>(&json!({"group": "engine", "holder": "shoes"}));
        reads_grown::<AclSet>(&json!({"permit": [{"from": "10.0.0.0/24", "to": "0.0.0.0/0"}]}));
        reads_grown::<Egress>(&json!({"nat": true, "static": ["PPPoE0"], "policy": "Policy0"}));
        reads_grown::<CreatedIface>(&json!({"id": "Wireguard2", "kernel": "nwg2"}));
        reads_grown::<Vec<PortView>>(&json!([{"proto": "tcp", "port": 2053, "state": "applied"}]));
        let route = json!({"pathPrefix": "/", "target": {"port": 8080}});
        reads_grown::<Vec<PublicationView>>(&json!([{"name": "cloud", "state": "applied", "routes": [route]}]));
        let iface = json!({"id": "PPPoE0", "type": "PPPoE", "description": "", "state": "up", "linkUp": true, "conf": "running", "address": "", "mask": "", "kernel": null, "global": false, "own": false, "owner": "srv-1"});
        reads_grown::<Vec<IfaceOut>>(&json!([iface]));
        let wg = json!({"id": "Wireguard0", "description": "", "port": 51820, "peers": 1, "awg": false, "server": true, "own": false, "builtin": true});
        reads_grown::<Vec<WireguardOut>>(&json!([wg]));
        let kept = json!({"replies": [{"any": {"thing": 1}}]});
        assert_eq!(serde_json::to_value(from_slice::<WriteReply>(kept.to_string().as_bytes()).unwrap()).unwrap(), kept, "сырое тело — как есть");
    }

    #[test]
    fn missing_and_malformed_are_still_refused() {
        for bad in ["{}", r#"{"id":"Wireguard2"}"#, r#"{"id":1,"kernel":"nwg2"}"#, "{"] {
            assert!(from_slice::<CreatedIface>(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
