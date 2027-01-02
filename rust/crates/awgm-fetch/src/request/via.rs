//! Куда соединяться вместо разрешения домена и через какой локальный вход SOCKS5 (MODULES.md §8).
//! SNI, `Host` и проверка сертификата в обоих случаях остаются по домену из `url`.

use std::net::{IpAddr, Ipv4Addr};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout_at};

use super::RequestError;

#[derive(Clone, Copy, Default)]
pub(crate) struct Via {
    /// Адрес узла из `url`; перенаправление на другой узел идёт обычным разрешением.
    pub address: Option<IpAddr>,
    /// Порт входа на 127.0.0.1.
    pub socks: Option<u16>,
}

impl Via {
    pub(super) fn parse(address: Option<&str>, socks: Option<u16>, interface: bool, dns: bool) -> Result<Via, RequestError> {
        let usage = |why: &str| RequestError::Usage(why.into());
        let address = match address {
            None => None,
            Some(a) => {
                let ip: IpAddr = a.parse().map_err(|_| usage("неверный address"))?;
                if ip.is_unspecified() || ip.is_multicast() {
                    return Err(usage("неверный address"));
                }
                if dns {
                    return Err(usage("address с dns не задаётся"));
                }
                Some(ip)
            }
        };
        match socks {
            Some(0) => return Err(usage("неверный socksPort")),
            // Соединение идёт на 127.0.0.1: интерфейс к нему неприменим.
            Some(_) if interface => return Err(usage("socksPort с interface не задаётся")),
            _ => {}
        }
        Ok(Via { address, socks })
    }
}

fn entry() -> RequestError {
    RequestError::Socks("вход SOCKS отказал".into())
}

fn silent(why: &str) -> RequestError {
    RequestError::Network(why.into())
}

/// SOCKS5 без пароля до узла `address`, а без него — `host` как есть (имя разрешает вход).
///
/// Отказ самого входа (не слушает, не SOCKS5, требует пароль, не умеет запрошенное) — `Socks`;
/// принял `CONNECT`, а узла не достал — `Network`, как и без входа.
pub(super) async fn connect(socks: u16, host: &str, address: Option<IpAddr>, port: u16, deadline: Instant) -> Result<TcpStream, RequestError> {
    let greet = async {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, socks)).await?;
        s.write_all(&[5, 1, 0]).await?;
        let mut answer = [0; 2];
        s.read_exact(&mut answer).await?;
        Ok::<_, std::io::Error>((s, answer))
    };
    let (mut s, answer) = timeout_at(deadline, greet).await.map_err(|_| entry())?.map_err(|_| entry())?;
    if answer != [5, 0] {
        return Err(entry());
    }

    let mut ask = vec![5, 1, 0];
    match address.or_else(|| host.parse().ok()) {
        Some(IpAddr::V4(ip)) => {
            ask.push(1);
            ask.extend(ip.octets());
        }
        Some(IpAddr::V6(ip)) => {
            ask.push(4);
            ask.extend(ip.octets());
        }
        None => {
            ask.push(3);
            ask.push(u8::try_from(host.len()).map_err(|_| silent("неверный домен"))?);
            ask.extend(host.as_bytes());
        }
    }
    ask.extend(port.to_be_bytes());

    let reply = async {
        s.write_all(&ask).await?;
        let mut head = [0; 4];
        s.read_exact(&mut head).await?;
        if head[0] != 5 || head[1] != 0 {
            return Ok(Err(head));
        }
        // Адрес привязки входа: не нужен, но стоит в потоке перед данными узла.
        let len = match head[3] {
            1 => 4,
            4 => 16,
            3 => usize::from(s.read_u8().await?),
            _ => return Ok(Err(head)),
        };
        s.read_exact(&mut vec![0; len + 2]).await?;
        Ok::<_, std::io::Error>(Ok(()))
    };
    match timeout_at(deadline, reply).await.map_err(|_| silent("таймаут"))? {
        Ok(Ok(())) => Ok(s),
        // 1 — общий сбой, 3–6 — сеть, узел, отказ, TTL (RFC 1928 §6): вход работает, узла нет.
        Ok(Err([5, 1 | 3..=6, ..])) | Err(_) => Err(silent("узел через вход SOCKS не ответил")),
        Ok(Err(_)) => Err(entry()),
    }
}
