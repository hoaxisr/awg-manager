//! Записи Wireguard в настройках роутера (router-tunnels B1, B2).

use std::collections::BTreeMap;

use awgm_proto::asc::{self, read};
use awgm_proto::ndms::number;

use super::*;

/// Настройки одной записи. Закрытого ключа и PSK здесь нет; `Debug` нет из-за `asc` — внутри бывает ключ защиты
/// заголовков.
pub struct WgConf {
    pub description: String,
    /// Адрес сервера — `узел:порт` первого пира, у которого он задан; `None` — запись принимает подключения сама.
    pub endpoint: Option<String>,
    /// `wireguard asc` как есть.
    pub asc: Option<Value>,
    pub port: Option<u16>,
    pub peers: usize,
}

impl WgConf {
    /// Принимает подключения сама (router-tunnels B1).
    pub fn server(&self) -> bool {
        self.endpoint.is_none()
    }

    /// Стоит маскировка. Незнакомая форма — тоже маскировка: причину скажет карточка.
    pub fn awg(&self) -> bool {
        read::asc(self.asc.as_ref()).map_or(true, |p| asc::masked(&p))
    }
}

impl Ndms {
    /// Все записи Wireguard настроек, по id.
    pub async fn wireguard_confs(&self) -> Result<BTreeMap<String, WgConf>, RciError> {
        let mut rc = self.rc_interfaces().await?;
        let all = rc.as_object_mut().ok_or_else(|| RciError::Body { op: "настройки интерфейсов".into(), msg: "не объект".into() })?;
        Ok(all.iter_mut().filter_map(|(id, v)| Some((id.clone(), conf(v)?))).collect())
    }

    /// К чему привязан пир `key` записи `id` (`connect via`), по настройкам роутера. `None` — подключён без привязки или
    /// пира нет. Форма — стенд KN-1810, NDMS 5.2.2.
    pub async fn peer_via(&self, id: &str, key: &str) -> Result<Option<String>, RciError> {
        let rc = self.rc_interfaces().await?;
        let peer = rc[id]["wireguard"]["peer"].as_array().into_iter().flatten().find(|p| p["key"] == key);
        Ok(peer.and_then(|p| p["connect"]["via"].as_str()).map(str::to_owned))
    }
}

fn conf(v: &mut Value) -> Option<WgConf> {
    let description = v["description"].as_str().unwrap_or_default().to_owned();
    let wg = v.get_mut("wireguard")?.as_object_mut()?;
    let peers = wg.get("peer").and_then(Value::as_array);
    let address = |p: &Value| p["endpoint"]["address"].as_str().filter(|a| !a.is_empty()).map(str::to_owned);
    let endpoint = peers.and_then(|p| p.iter().find_map(address));
    let (port, peers) = (wg.get("listen-port").and_then(|p| number(&p["port"])), peers.map_or(0, Vec::len));
    Some(WgConf { description, endpoint, asc: wg.remove("asc"), port, peers })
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
