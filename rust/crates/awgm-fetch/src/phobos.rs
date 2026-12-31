//! `awgm-fetch phobos-package`: забрать с панели Phobos пакет установки и отдать два его текста (MODULES.md §8).
//!
//! Только здесь сертификат принимается по отпечатку. Поэтому адрес собирается из узла и токена, а внутренние
//! адреса и перенаправления — отказ: другой запрос этой подкомандой не сделать.

use std::future::Future;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;

use awgm_net::NetError;
use awgm_proto::fetch::phobos::{PhobosPackage, PhobosRequest, exit};
use awgm_proto::fetch::is_sha256;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Bytes};
use hyper::header::{HOST, USER_AGENT};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout, timeout_at};

use crate::fetch::{self, CONNECT_TIMEOUT, IDLE_TIMEOUT};
use crate::file::fail;
use crate::frame;
use crate::module::{Fail, io_fail};
use crate::request::{self, RequestError, RunConfig};
use crate::tarball::bad;

mod pinned;
mod targz;

/// Предел сжатого пакета.
const PACKED_MAX: u64 = 8 << 20;

/// Сеть. У теста своя: внешний адрес в ней ведёт на сервер теста.
trait Net {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>>;
    /// Адреса самого роутера.
    fn own(&self) -> io::Result<Vec<IpAddr>>;
    async fn connect(&self, addrs: &[SocketAddr], deadline: Instant) -> Result<TcpStream, NetError>;
}

struct System;

impl Net for System {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((host, port)).await?.collect())
    }

    fn own(&self) -> io::Result<Vec<IpAddr>> {
        awgm_net::own_addrs()
    }

    async fn connect(&self, addrs: &[SocketAddr], deadline: Instant) -> Result<TcpStream, NetError> {
        awgm_net::connect_tcp_addrs(addrs, None, deadline).await
    }
}

pub(crate) fn cmd(args: &[String]) -> ExitCode {
    frame::cmd("phobos-package", args, parse, async |job, mut term| {
        let stop = async {
            term.recv().await;
        };
        run(&job, RunConfig::web().roots, &System, &mut io::stdout().lock(), stop).await
    })
}

fn parse(input: &[u8]) -> Result<PhobosRequest, Fail> {
    let line = request::extract_single_line(input).map_err(|e| fail("", e))?;
    let r: PhobosRequest = serde_json::from_slice(line).map_err(|e| fail("", request::json_error(&e)))?;
    let usage = |m: &str| Err(Fail::Usage(m.to_owned()));
    // IPv6 годен для сертификата, но не здесь.
    if r.host.contains(':') || rustls::pki_types::ServerName::try_from(r.host.as_str()).is_err() {
        return usage("неверный host");
    }
    if r.port == 0 {
        return usage("неверный port");
    }
    if r.token.len() != 32 || !r.token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return usage("неверный token");
    }
    if r.pin.as_deref().is_some_and(|p| !is_sha256(p)) {
        return usage("неверный pin");
    }
    Ok(r)
}

/// `stop` — SIGTERM: соединение закрывается, ответа нет.
async fn run(job: &PhobosRequest, roots: rustls::RootCertStore, net: &impl Net, out: &mut dyn Write, stop: impl Future<Output = ()>) -> Result<(), Fail> {
    tokio::select! {
        biased;
        () = stop => Err(Fail::Download("прервано".into())),
        r = package(job, roots, net, out) => r,
    }
}

async fn package(job: &PhobosRequest, roots: rustls::RootCertStore, net: &impl Net, out: &mut dyn Write) -> Result<(), Fail> {
    let host = job.host.as_str();
    let network = |m: String| fail(host, RequestError::Network(m));
    let deadline = Instant::now() + CONNECT_TIMEOUT;

    // Имя разрешается один раз: на второй вопрос DNS мог бы ответить внутренним адресом.
    let addrs = timeout_at(deadline, net.resolve(host, job.port))
        .await
        .map_err(|_| network("таймаут".into()))?
        .map_err(|e| network(format!("имя узла не разрешилось: {}", e.kind())))?;
    let own = net.own().map_err(|e| io_fail("адреса роутера", e))?;
    if !addrs.iter().all(|a| awgm_net::is_outside(a.ip(), &own)) {
        return Err(Fail::Phobos(exit::INTERNAL, format!("{host}: адрес внутренний")));
    }
    let tcp = net.connect(&addrs, deadline).await.map_err(|e| fail(host, request::map_net_err(e)))?;

    let mut tls = fetch::build_tls_config(&roots).map_err(|e| network(e.to_string()))?;
    let verifier = Arc::new(pinned::Verifier::new(roots, tls.crypto_provider().clone(), job.pin.clone()).map_err(network)?);
    tls.dangerous().set_certificate_verifier(verifier.clone());
    let tls = match request::handshake(tls, host, tcp, deadline).await {
        Ok(s) => s,
        Err(e) => {
            if let Some(cert) = verifier.refused() {
                answer(out, serde_json::to_string(&cert))?;
            }
            return Err(fail(host, e));
        }
    };

    let req = hyper::Request::get(format!("/api/install/{}/package.tar.gz", job.token))
        .header(HOST, request::host_header(host, job.port))
        .header(USER_AGENT, "awgm-fetch")
        .body(Full::new(Bytes::new()))
        .map_err(|_| Fail::Usage("неверный http-запрос".into()))?;
    let resp = request::send(tls, req, deadline).await.map_err(|e| fail(host, e))?;
    match resp.status() {
        s if s.is_success() => {}
        hyper::StatusCode::NOT_FOUND => return Err(Fail::Phobos(exit::GONE, format!("{host}: ссылки нет или она истекла"))),
        s => return Err(network(format!("статус HTTP {}", s.as_u16()))),
    }
    let packed = collect(resp.into_body(), host).await?;
    let package: PhobosPackage = targz::read(&packed)?;
    answer(out, serde_json::to_string(&package))
}

fn answer(out: &mut dyn Write, line: serde_json::Result<String>) -> Result<(), Fail> {
    let line = line.map_err(|_| Fail::Other("кодирование ответа".into()))?;
    writeln!(out, "{line}").and_then(|()| out.flush()).map_err(|e| io_fail("stdout", e))
}

/// Пакет в памяти, до [`PACKED_MAX`].
async fn collect<B: Body<Data = Bytes> + Unpin>(mut body: B, host: &str) -> Result<Vec<u8>, Fail> {
    let network = |m: &str| fail(host, RequestError::Network(m.to_owned()));
    // У тела с `Content-Length` нижняя граница — он.
    let declared = body.size_hint().lower();
    let fits = |n: u64| if n > PACKED_MAX { Err(bad(format!("пакет больше предела {PACKED_MAX}"))) } else { Ok(()) };
    fits(declared)?;
    let mut packed = Vec::with_capacity(declared as usize);
    while let Some(frame) = timeout(IDLE_TIMEOUT, body.frame()).await.map_err(|_| network("таймаут"))? {
        if let Ok(data) = frame.map_err(|_| network("обрыв тела ответа"))?.into_data() {
            fits((packed.len() + data.len()) as u64)?;
            packed.extend_from_slice(&data);
        }
    }
    Ok(packed)
}

#[cfg(test)]
mod tests;
