//! Туннели роутера: подключения WireGuard, заведённые в интерфейсе Keenetic. Ядро их показывает и меняет у них
//! только маскировку; в `core.json` их нет.

use awgm_proto::asc;
use std::collections::BTreeMap;
use std::time::Duration;

use awgm_proto::tunnel::TunnelState;
use serde::Serialize;
use serde_json::Value;

use super::conf::read;
use super::observe;
use super::own::foreign::RouterIface;
use super::reason::Reason;
use super::record::AwgParams;
use super::world::World;
use crate::ndms::facade::WgConf;
use crate::ndms::ifaces::{Iface, Map};
use crate::ndms::transport::RciError;
use crate::ndms::write::{WriteError, tolerate_none};
use awgm_net::wgnl::Family;

#[derive(Serialize)]
pub struct View {
    /// id записи NDMS.
    id: String,
    name: String,
    /// Маскировка задана: AmneziaWG, а не WireGuard.
    awg: bool,
    endpoint: String,
    state: TunnelState,
    /// Последнее рукопожатие, секунды Unix. Его и счётчиков нет, пока их не прочитать: запись выключена, нет
    /// устройства, отказ netlink.
    #[serde(skip_serializing_if = "Option::is_none")]
    handshake: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rx: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tx: Option<u64>,
}

/// Карточка: `asc` — поля правки, как они стоят на роутере.
#[derive(Serialize)]
pub struct Card {
    #[serde(flatten)]
    view: View,
    asc: Value,
    /// Стоят и параметры 3.x: панель их не меняет, а «убрать маскировку» снимет.
    awg3: bool,
}

pub enum Error {
    /// Такой записи нет, она наша или сервер.
    NotFound(String),
    Invalid(String),
    Failed(Reason),
}

impl From<RciError> for Error {
    fn from(e: RciError) -> Error {
        WriteError::from(e).into()
    }
}

impl From<WriteError> for Error {
    fn from(e: WriteError) -> Error {
        Error::Failed(e.into())
    }
}

type Confs = BTreeMap<String, WgConf>;

async fn read(w: &World) -> Result<(Confs, Map), RciError> {
    let confs = w.ndms.wireguard_confs().await?;
    Ok((confs, w.ndms.ifaces().snapshot(Duration::MAX).await?))
}

/// Запись `id` карты `map` и право менять её маскировку.
fn find<'a>(w: &World, confs: &'a Confs, map: &'a Map, id: &str) -> Result<(&'a Iface, &'a WgConf, RouterIface), Error> {
    let found = map.get(id).zip(confs.get(id));
    let proved = found.and_then(|(i, c)| Some((i, c, RouterIface::prove(&w.ndms, &w.store.get().tunnels, i, c)?)));
    proved.ok_or_else(|| Error::NotFound(id.to_owned()))
}

pub async fn list(w: &World) -> Result<Vec<View>, Error> {
    let (confs, map) = read(w).await?;
    let mut out = Vec::new();
    for id in map.keys() {
        if let Ok((i, c, _)) = find(w, &confs, &map, id) {
            // Незнакомая форма — тоже маскировка: причину скажет карточка.
            let awg = asc::read::asc(c.asc.as_ref()).map_or(true, |p| asc::masked(&p));
            out.push(view(w, i, c, awg).await);
        }
    }
    Ok(out)
}

pub async fn card(w: &World, id: &str) -> Result<Card, Error> {
    let (confs, map) = read(w).await?;
    let (i, c, _) = find(w, &confs, &map, id)?;
    let p = stands(c)?;
    Ok(Card { view: view(w, i, c, asc::masked(&p)).await, asc: read::shown(&p), awg3: asc::has_awg3(&p) })
}

/// Маскировка, которая стоит сейчас.
fn stands(c: &WgConf) -> Result<AwgParams, Error> {
    asc::read::asc(c.asc.as_ref()).map_err(|e| Error::Failed(Reason::Unsupported(e)))
}

async fn view(w: &World, i: &Iface, c: &WgConf, awg: bool) -> View {
    let seen = match device_of(w, i) {
        Some(dev) => observe::by_peers(w, Family::Wireguard, &dev).await,
        None => None,
    };
    let handshake = seen.and_then(|(handshake, _)| handshake);
    let state = match running(i) {
        false => TunnelState::Stopped,
        true if handshake.is_some_and(observe::fresh) => TunnelState::Running,
        true => TunnelState::Starting,
    };
    let name = if c.description.is_empty() { &i.id } else { &c.description };
    View {
        id: i.id.clone(),
        name: name.clone(),
        awg,
        endpoint: c.endpoint.clone().unwrap_or_default(),
        state,
        handshake,
        rx: seen.map(|(_, (rx, _))| rx),
        tx: seen.map(|(_, (_, tx))| tx),
    }
}

fn running(i: &Iface) -> bool {
    i.conf == "running"
}

/// Устройство ядра включённой записи.
fn device_of(w: &World, i: &Iface) -> Option<String> {
    w.ndms.ifaces().kernel_name(i).filter(|_| running(i))
}

/// Устройство для пробы и замера; `None` — туннель не работает.
pub async fn device(w: &World, id: &str) -> Result<Option<String>, Error> {
    let (confs, map) = read(w).await?;
    Ok(device_of(w, find(w, &confs, &map, id)?.0))
}

/// Маскировка целиком: `p` — поля 2.0. Параметры 3.x остаются прежними, пустая маскировка снимает и их.
pub async fn set_asc(w: &World, id: &str, p: AwgParams) -> Result<(), Error> {
    let confs = w.ndms.wireguard_confs().await?;
    let params = match confs.get(id) {
        Some(c) => params(c, p),
        None => return Err(Error::NotFound(id.to_owned())),
    };
    // Список — последним перед записью: команда по отсутствующей записи создала бы её (F546).
    let map = w.ndms.ifaces().confirm_all().await?;
    let (_, _, own) = find(w, &confs, &map, id)?;
    let cmd = params?.map_or_else(|| own.no_asc(), |v| own.asc(v));
    w.ndms.write(&cmd, tolerate_none).await?;
    Ok(())
}

/// Тело `asc`; `None` — маскировку снять.
fn params(c: &WgConf, p: AwgParams) -> Result<Option<Value>, Error> {
    if !asc::masked(&p) {
        return Ok(None);
    }
    let now = stands(c)?;
    let p = AwgParams {
        header_protection_key: now.header_protection_key,
        content_padding_addition: now.content_padding_addition,
        rekey_after_time: now.rekey_after_time,
        rekey_timeout: now.rekey_timeout,
        reject_after_time: now.reject_after_time,
        keepalive_timeout: now.keepalive_timeout,
        max_handshake_attempts: now.max_handshake_attempts,
        random_trailers: now.random_trailers,
        disable_cookies: now.disable_cookies,
        ..p
    };
    asc::check_awg(&p).map_err(Error::Invalid)?;
    Ok(asc::body(&p))
}
