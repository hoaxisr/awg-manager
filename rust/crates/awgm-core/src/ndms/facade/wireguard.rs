//! Записи Wireguard в настройках роутера (router-tunnels B1, B2).

use std::collections::BTreeMap;

use super::*;

/// Настройки одной записи. Закрытого ключа и PSK здесь нет; `Debug` нет из-за `asc` — внутри бывает ключ защиты
/// заголовков.
pub struct WgConf {
    pub description: String,
    /// Адрес сервера — `узел:порт` первого пира, у которого он задан; `None` — запись принимает подключения сама.
    pub endpoint: Option<String>,
    /// `wireguard asc` как есть.
    pub asc: Option<Value>,
}

impl Ndms {
    /// Все записи Wireguard настроек, по id.
    pub async fn wireguard_confs(&self) -> Result<BTreeMap<String, WgConf>, RciError> {
        let mut rc = self.rc_interfaces().await?;
        let all = rc.as_object_mut().ok_or_else(|| RciError::Body { op: "настройки интерфейсов".into(), msg: "не объект".into() })?;
        Ok(all.iter_mut().filter_map(|(id, v)| Some((id.clone(), conf(v)?))).collect())
    }
}

fn conf(v: &mut Value) -> Option<WgConf> {
    let description = v["description"].as_str().unwrap_or_default().to_owned();
    let wg = v.get_mut("wireguard")?.as_object_mut()?;
    let peers = wg.get("peer").and_then(Value::as_array);
    let address = |p: &Value| p["endpoint"]["address"].as_str().filter(|a| !a.is_empty()).map(str::to_owned);
    let endpoint = peers.and_then(|p| p.iter().find_map(address));
    Some(WgConf { description, endpoint, asc: wg.remove("asc") })
}

/// `Debug` у типа не бывает и по недосмотру: с ним вызов ниже стал бы двусмысленным.
#[cfg(test)]
const _: fn() = || {
    trait Known<A> {
        fn it() {}
    }
    impl<T: ?Sized> Known<()> for T {}
    impl<T: ?Sized + std::fmt::Debug> Known<u8> for T {}
    <WgConf as Known<_>>::it();
};
