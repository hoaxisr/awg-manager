//! Секреты устройства: закрытый ключ и PSK пиров. Настройки роутера их не отдают, ядро Linux — отдаёт в том же дампе,
//! что и счётчики. У типов нет `Debug`: содержимое не для журнала.

use super::parse::*;
use super::{Family, WgError, WgRead};

/// Незаданное — `None`: ядро отдаёт его нулями.
#[derive(Clone)]
pub struct Keys {
    pub private: Option<[u8; 32]>,
    pub peers: Vec<PeerKeys>,
}

#[derive(Clone)]
pub struct PeerKeys {
    pub public_key: [u8; 32],
    pub preshared: Option<[u8; 32]>,
}

/// Блокирующий, как [`WgRead`]. Отдельно от него: кому нужны счётчики, тому ключей не видно.
pub trait WgKeys: WgRead {
    fn keys(&self, family: Family, dev: &str) -> Result<Keys, WgError>;
}

pub(super) fn parse_keys(msgs: &[u8], o: Order) -> Result<Keys, WgError> {
    let mut all = Keys { private: None, peers: Vec::new() };
    device_attrs(msgs, o, |ty, v| {
        match ty {
            WGDEVICE_A_PRIVATE_KEY => all.private = set(v)?,
            WGDEVICE_A_PEERS => {
                let mut list = v;
                while !list.is_empty() {
                    let p = peer(next_attr(&mut list, o)?.1, o)?;
                    match all.peers.last_mut() {
                        // Продолжение пира из прошлого сообщения: PSK в нём нет.
                        Some(last) if last.public_key == p.public_key => last.preshared = last.preshared.or(p.preshared),
                        _ => all.peers.push(p),
                    }
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(all)
}

fn peer(mut buf: &[u8], o: Order) -> Result<PeerKeys, WgError> {
    let (mut key, mut preshared) = (None, None);
    while !buf.is_empty() {
        match next_attr(&mut buf, o)? {
            (WGPEER_A_PUBLIC_KEY, v) => key = Some(exact(v, "длина ключа")?),
            (WGPEER_A_PRESHARED_KEY, v) => preshared = set(v)?,
            _ => {}
        }
    }
    Ok(PeerKeys { public_key: key.ok_or(WgError::Malformed("пир без ключа"))?, preshared })
}

fn set(v: &[u8]) -> Result<Option<[u8; 32]>, WgError> {
    exact(v, "длина ключа").map(|key| Some(key).filter(|key| *key != [0; 32]))
}
