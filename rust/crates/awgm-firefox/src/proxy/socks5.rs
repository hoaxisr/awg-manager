use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use zeroize::Zeroizing;

use crate::proxy::{ConnGuard, ProxyAuth, relay_bidirectional};
use crate::upstream::{UpstreamController, UpstreamError, validate_connect_authority};

const IO_TIMEOUT: Duration = Duration::from_secs(15);

const VER_SOCKS5: u8 = 0x05;
const AUTH_NONE: u8 = 0x00;
const AUTH_USERPASS: u8 = 0x02;
const AUTH_NO_ACCEPTABLE: u8 = 0xFF;

const CMD_CONNECT: u8 = 0x01;

const ATYP_IPV4: u8 = 0x01;
const ATYP_DOMAIN: u8 = 0x03;
const ATYP_IPV6: u8 = 0x04;

const REP_SUCCEEDED: u8 = 0x00;
const REP_GENERAL_FAILURE: u8 = 0x01;
const REP_NOT_ALLOWED: u8 = 0x02;
const REP_CONN_REFUSED: u8 = 0x05;
const REP_CMD_NOT_SUPPORTED: u8 = 0x07;
const REP_ATYP_NOT_SUPPORTED: u8 = 0x08;

pub async fn handle(
    mut stream: TcpStream,
    ctrl: Arc<UpstreamController>,
    auth: Option<Arc<ProxyAuth>>,
) -> Result<()> {
    let _guard = ConnGuard::new(Arc::clone(&ctrl));

    let mut hdr = [0u8; 2];
    tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut hdr))
        .await
        .context("SOCKS5 greeting timeout")??;
    if hdr[0] != VER_SOCKS5 {
        bail!("invalid SOCKS version {}", hdr[0]);
    }
    let nmethods = hdr[1] as usize;
    let mut methods = vec![0u8; nmethods];
    tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut methods))
        .await
        .context("SOCKS5 methods timeout")??;

    if let Some(expected) = auth.as_deref() {
        if !methods.contains(&AUTH_USERPASS) {
            let _ = stream.write_all(&[VER_SOCKS5, AUTH_NO_ACCEPTABLE]).await;
            bail!("SOCKS5 client does not support username/password auth");
        }
        stream.write_all(&[VER_SOCKS5, AUTH_USERPASS]).await?;
        authenticate_userpass(&mut stream, expected).await?;
    } else if methods.contains(&AUTH_NONE) {
        stream.write_all(&[VER_SOCKS5, AUTH_NONE]).await?;
    } else {
        let _ = stream.write_all(&[VER_SOCKS5, AUTH_NO_ACCEPTABLE]).await;
        bail!("SOCKS5 client offered no acceptable auth method");
    }

    let mut req = [0u8; 4];
    tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut req))
        .await
        .context("SOCKS5 request header timeout")??;
    if req[0] != VER_SOCKS5 {
        bail!("invalid SOCKS5 request version {}", req[0]);
    }
    let cmd = req[1];
    let atyp = req[3];

    let host = match atyp {
        ATYP_IPV4 => {
            let mut addr = [0u8; 4];
            tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut addr)).await??;
            Ipv4Addr::from(addr).to_string()
        }
        ATYP_DOMAIN => {
            let mut len = [0u8; 1];
            tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut len)).await??;
            let mut domain = vec![0u8; len[0] as usize];
            tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut domain)).await??;
            String::from_utf8(domain).context("non-UTF8 SOCKS5 domain")?
        }
        ATYP_IPV6 => {
            let mut addr = [0u8; 16];
            tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut addr)).await??;
            format!("[{}]", Ipv6Addr::from(addr))
        }
        _ => {
            send_reply(&mut stream, REP_ATYP_NOT_SUPPORTED).await;
            bail!("unsupported SOCKS5 ATYP {atyp}");
        }
    };

    let mut port_buf = [0u8; 2];
    tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut port_buf)).await??;
    let port = u16::from_be_bytes(port_buf);

    if cmd != CMD_CONNECT {
        send_reply(&mut stream, REP_CMD_NOT_SUPPORTED).await;
        bail!("unsupported SOCKS5 command {cmd}");
    }

    let authority = format!("{host}:{port}");
    let canonical = match validate_connect_authority(&authority) {
        Ok(c) => c,
        Err(err) => {
            send_reply(&mut stream, REP_NOT_ALLOWED).await;
            bail!("rejected malformed SOCKS5 target: {err}");
        }
    };
    match ctrl.open_tunnel(&canonical).await {
        Ok(mut upstream) => {
            send_reply(&mut stream, REP_SUCCEEDED).await;
            relay_bidirectional(&mut stream, &mut upstream, &ctrl).await
        }
        Err(UpstreamError::InvalidAuthority(_)) => {
            send_reply(&mut stream, REP_NOT_ALLOWED).await;
            Ok(())
        }
        Err(UpstreamError::TargetRefused { status, .. }) => {
            let rep = if status == 403 {
                REP_NOT_ALLOWED
            } else {
                REP_CONN_REFUSED
            };
            send_reply(&mut stream, rep).await;
            Ok(())
        }
        Err(err) => {
            send_reply(&mut stream, REP_GENERAL_FAILURE).await;
            Err(err.into())
        }
    }
}

async fn authenticate_userpass(stream: &mut TcpStream, expected: &ProxyAuth) -> Result<()> {
    let mut ver_ulen = [0u8; 2];
    tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut ver_ulen))
        .await
        .context("SOCKS5 auth header timeout")??;
    if ver_ulen[0] != 0x01 {
        let _ = stream.write_all(&[0x01, 0x01]).await;
        bail!("unsupported SOCKS5 auth subnegotiation version");
    }
    let mut user = vec![0u8; ver_ulen[1] as usize];
    tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut user)).await??;
    let mut plen = [0u8; 1];
    tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut plen)).await??;
    let mut pass = Zeroizing::new(vec![0u8; plen[0] as usize]);
    tokio::time::timeout(IO_TIMEOUT, stream.read_exact(pass.as_mut())).await??;

    let u_str = std::str::from_utf8(&user).unwrap_or("");
    let p_str = std::str::from_utf8(pass.as_ref()).unwrap_or("");
    if expected.verify(u_str, p_str) {
        stream.write_all(&[0x01, 0x00]).await?;
        Ok(())
    } else {
        let _ = stream.write_all(&[0x01, 0x01]).await;
        bail!("SOCKS5 authentication failed");
    }
}

async fn send_reply(stream: &mut TcpStream, rep: u8) {
    let _ = stream
        .write_all(&[VER_SOCKS5, rep, 0x00, ATYP_IPV4, 0, 0, 0, 0, 0, 0])
        .await;
}
