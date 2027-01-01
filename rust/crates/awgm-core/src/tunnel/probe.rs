//! Одна проба туннеля (pingcheck B1, B7, B7а, B8, B9): запрос по HTTP или ping через интерфейс туннеля, только
//! IPv4. Счёт и порог — в `check`.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use awgm_proto::check::{CheckCause, CheckMethod, CheckSettings};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Request, StatusCode, Uri, header};
use hyper_util::rt::TokioIo;
use tokio::time::{Instant, timeout_at};

use super::record::Tunnel;
use super::route::Resolve;

/// Срок пробы целиком и срок соединения с каждым адресом внутри него (B7).
pub const PROBE_BOUND: Duration = Duration::from_secs(7);
pub const CONNECT_BOUND: Duration = Duration::from_secs(3);
/// Срок ping (два запроса по половине срока) внутри [`PROBE_BOUND`].
const PING_BOUND: Duration = Duration::from_secs(5);
pub const DEFAULT_URL: &str = "http://cp.cloudflare.com/generate_204";
/// Страница способа `warp`: город выхода и признак WARP одним ответом.
pub const TRACE_URL: &str = "http://cp.cloudflare.com/cdn-cgi/trace";

/// Серверы имён способа `warp`: видны изнутри WARP, что бы ни стояло в записи туннеля.
const WARP_DNS: [IpAddr; 2] = [IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), IpAddr::V4(Ipv4Addr::new(1, 0, 0, 1))];
/// Пределы ответа: адрес проверки задаёт пользователь, а отвечать может кто угодно на пути.
const BODY_MAX: usize = 4 << 10;
const HEAD_MAX: usize = 16 << 10;

/// Без `User-Agent` узел общего адреса отвечает через WARP 403 на живой связи (KN-1810, 31.12). Имя панели
/// чужим узлам не называется.
const AGENT: &str = "Mozilla/5.0";

const UNRECOGNIZED: &str = "ответ проверки не распознан";

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSpec {
    /// Имя устройства ядра: к нему привязаны все сокеты пробы.
    pub iface: String,
    /// Серверы имён туннеля; пусто — системный резолвер. Способу `warp` не нужны.
    pub dns: Vec<IpAddr>,
    pub method: CheckMethod,
    /// Итог [`effective_target`].
    pub target: String,
    pub exclude_colos: Vec<String>,
}

impl ProbeSpec {
    /// Проба туннеля `t` с настройками `s` и общим адресом `common`; `None` — у туннеля нет интерфейса.
    pub fn of(t: &Tunnel, s: &CheckSettings, common: &str) -> Option<ProbeSpec> {
        Some(ProbeSpec { dns: t.interface().dns.clone(), ..ProbeSpec::direct(t.link()?.kernel().to_owned(), s, common) })
    }

    /// Проба через устройство `iface` с системным резолвером.
    pub fn direct(iface: String, s: &CheckSettings, common: &str) -> ProbeSpec {
        ProbeSpec { iface, dns: Vec::new(), method: s.method, target: effective_target(s, common), exclude_colos: s.exclude_colos.clone() }
    }
}

/// Итог пробы. Адреса выхода из ответа trace здесь нет.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub ok: bool,
    /// Время TCP-соединения без DNS; `None` — ответа не было.
    pub latency_ms: Option<u32>,
    pub colo: String,
    pub loc: String,
    pub cause: Option<CheckCause>,
    pub error: String,
    /// Время сервера из ответа, секунды Unix: по нему диагностика сверяет часы.
    pub date: Option<u64>,
}

pub trait Probe: Send + Sync {
    /// Кончается не позже [`PROBE_BOUND`]; брошенная — закрывает соединение.
    fn run(&self, spec: ProbeSpec) -> BoxFuture<Outcome>;
}

/// Прод: сеть роутера.
pub struct NetProbe {
    /// Для туннеля без своих серверов имён.
    dns: Arc<dyn Resolve>,
    dns_port: u16,
}

impl NetProbe {
    pub fn new(dns: Arc<dyn Resolve>) -> Self {
        NetProbe { dns, dns_port: 53 }
    }
}

impl Probe for NetProbe {
    fn run(&self, spec: ProbeSpec) -> BoxFuture<Outcome> {
        let deadline = Instant::now() + PROBE_BOUND;
        let (dns, port) = (self.dns.clone(), self.dns_port);
        Box::pin(async move {
            let ips = match spec.method {
                CheckMethod::Http | CheckMethod::Icmp => spec.dns.as_slice(),
                CheckMethod::Warp => &WARP_DNS,
            };
            let servers: Vec<SocketAddr> = ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
            let probe = async {
                match spec.method {
                    CheckMethod::Icmp => ping(&spec, &servers, &*dns, deadline).await.map(reached),
                    CheckMethod::Http | CheckMethod::Warp => exchange(&spec, &servers, &*dns, deadline).await.map(|a| judge(&spec, a)),
                }
            };
            match timeout_at(deadline, probe).await {
                Ok(Ok(o)) => o,
                Ok(Err(e)) => no_link(None, e),
                Err(_) => no_link(None, "нет ответа за срок".into()),
            }
        })
    }
}

/// Адрес, по которому проверка идёт на деле (F749); `common` — общий (`settings.checks.url`). У `http` голый IP —
/// тоже он: умолчания 2.x разложили по записям `8.8.8.8`, а веб-сервера там нет. У `icmp` — узел без схемы и пути,
/// пустой — узел общего адреса.
pub fn effective_target(s: &CheckSettings, common: &str) -> String {
    let target = s.target.trim();
    match s.method {
        CheckMethod::Warp => TRACE_URL.into(),
        CheckMethod::Icmp if target.is_empty() => common.parse::<Uri>().ok().and_then(|u| u.host().map(str::to_owned)).unwrap_or_default(),
        CheckMethod::Icmp => target.into(),
        CheckMethod::Http if target.is_empty() || target.parse::<IpAddr>().is_ok() => common.into(),
        CheckMethod::Http if target.contains("://") => target.into(),
        CheckMethod::Http => format!("http://{target}"),
    }
}

struct Answer {
    status: StatusCode,
    latency_ms: u32,
    date: Option<u64>,
    /// Только у `warp`; `None` — длиннее предела или оборвано.
    body: Option<Bytes>,
}

/// Запрос по HTTP. Перенаправления не выполняются: 3xx — уже ответ.
async fn exchange(spec: &ProbeSpec, servers: &[SocketAddr], dns: &dyn Resolve, deadline: Instant) -> Result<Answer, String> {
    let uri: Uri = spec.target.parse().map_err(|_| "негодный адрес проверки")?;
    let (host, port) = (uri.host().unwrap_or_default(), uri.port_u16().unwrap_or(80));
    let addrs = addresses(spec, host, port, servers, dns, deadline).await?;
    // Срок и задержка — у каждого адреса свои: молчащий сосед не съедает срок остальных и в задержку не входит.
    let mut connected = Err(no_addresses(host));
    for addr in addrs {
        let start = Instant::now();
        let s = awgm_net::connect_tcp_addrs(&[addr], Some(&spec.iface), start + CONNECT_BOUND).await;
        connected = s.map(|s| (s, (start.elapsed().as_millis() as u32).max(1))).map_err(|e| format!("соединение: {e}"));
        if connected.is_ok() {
            break;
        }
    }
    let (s, latency_ms) = connected?;

    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    let host = uri.authority().map_or("", |a| a.as_str());
    let req = Request::get(path).header(header::HOST, host).header(header::USER_AGENT, AGENT).header(header::CONNECTION, "close").body(Empty::<Bytes>::new());
    let req = req.map_err(|_| "негодный адрес проверки")?;
    let broken = |_| "соединение оборвалось до ответа".to_owned();
    let (mut tx, conn) = http1::Builder::new().max_buf_size(HEAD_MAX).handshake(TokioIo::new(s)).await.map_err(broken)?;
    // Соединение hyper закрывает сам, как только брошены `tx` и ответ, — и по сроку, и вместе с пробой.
    tokio::spawn(conn);
    let r = tx.send_request(req).await.map_err(broken)?;
    let status = r.status();
    let date = r.headers().get(header::DATE).and_then(|v| httpdate::parse_http_date(v.to_str().ok()?).ok());
    let date = date.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs());
    let body = match spec.method {
        CheckMethod::Http | CheckMethod::Icmp => None,
        CheckMethod::Warp => Limited::new(r.into_body(), BODY_MAX).collect().await.ok().map(|b| b.to_bytes()),
    };
    Ok(Answer { status, latency_ms, date, body })
}

/// Адреса IPv4 узла проверки: у серверов имён пробы; их нет — системный резолвер.
async fn addresses(spec: &ProbeSpec, host: &str, port: u16, servers: &[SocketAddr], dns: &dyn Resolve, deadline: Instant) -> Result<Vec<SocketAddr>, String> {
    let mut addrs = if servers.is_empty() && host.parse::<IpAddr>().is_err() {
        dns.resolve(host).await?.into_iter().map(|ip| SocketAddr::new(ip, port)).collect()
    } else {
        awgm_net::resolve_v4_via_dns(host, port, Some(&spec.iface), servers, deadline).await.map_err(|e| format!("{host}: {e}"))?
    };
    addrs.retain(SocketAddr::is_ipv4);
    Ok(addrs)
}

fn no_addresses(host: &str) -> String {
    format!("{host}: нет адресов IPv4")
}

/// Ping первого адреса узла: задержка ответа, мс.
async fn ping(spec: &ProbeSpec, servers: &[SocketAddr], dns: &dyn Resolve, deadline: Instant) -> Result<u32, String> {
    let host = spec.target.as_str();
    let addrs = addresses(spec, host, 0, servers, dns, deadline).await?;
    let Some(IpAddr::V4(ip)) = addrs.first().map(SocketAddr::ip) else { return Err(no_addresses(host)) };
    let got = awgm_net::ping_v4(&[ip], Some(&spec.iface), PING_BOUND).await.map_err(|e| format!("ping: {e}"))?;
    got.get(&ip).copied().ok_or_else(|| "нет ответа на ping".into())
}

/// Связь есть: ответ за `latency_ms`.
fn reached(latency_ms: u32) -> Outcome {
    Outcome { ok: true, latency_ms: Some(latency_ms), colo: String::new(), loc: String::new(), cause: None, error: String::new(), date: None }
}

fn judge(spec: &ProbeSpec, a: Answer) -> Outcome {
    let date = a.date;
    Outcome { date, ..verdict(spec, a) }
}

fn verdict(spec: &ProbeSpec, a: Answer) -> Outcome {
    let latency_ms = Some(a.latency_ms);
    if spec.method == CheckMethod::Http {
        return match a.status.as_u16() {
            200..=399 => reached(a.latency_ms),
            code => no_link(latency_ms, format!("ответ HTTP {code}")),
        };
    }
    let t = parse_trace(a.body.as_deref().unwrap_or_default());
    // Так отвечает и страница-заглушка провайдера: код 200, но не Cloudflare.
    if a.status != StatusCode::OK || t.colo.is_empty() {
        return no_link(latency_ms, UNRECOGNIZED.into());
    }
    let (cause, error) = if !matches!(t.warp.as_str(), "on" | "plus") {
        (Some(CheckCause::NotWarp), "сервер отвечает, но WARP на нём не работает")
    } else if spec.exclude_colos.contains(&t.colo) {
        (Some(CheckCause::SkippedPlace), "выход в пропускаемом городе")
    } else {
        (None, "")
    };
    Outcome { ok: cause.is_none(), latency_ms, colo: t.colo, loc: t.loc, cause, error: error.into(), date: None }
}

fn no_link(latency_ms: Option<u32>, error: String) -> Outcome {
    Outcome { ok: false, latency_ms, colo: String::new(), loc: String::new(), cause: Some(CheckCause::NoLink), error, date: None }
}

/// Нужное из `cdn-cgi/trace`; `ip` не берётся намеренно.
#[derive(Default)]
struct Trace {
    colo: String,
    loc: String,
    warp: String,
}

/// Строки `ключ=значение`. Коды — в верхнем регистре; не похожее на код — как не было.
fn parse_trace(body: &[u8]) -> Trace {
    let code = |v: &str| match v.len() {
        1..=7 if v.bytes().all(|c| c.is_ascii_alphanumeric()) => v.to_ascii_uppercase(),
        _ => String::new(),
    };
    let mut t = Trace::default();
    for (k, v) in String::from_utf8_lossy(body).lines().filter_map(|l| l.trim().split_once('=')) {
        match k {
            "colo" => t.colo = code(v),
            "loc" => t.loc = code(v),
            "warp" => t.warp = v.to_owned(),
            _ => {}
        }
    }
    t
}

/// Фейк: запоминает пробы, отвечает текущим `answer` через его паузу; `None` — проба висит.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeProbe {
    runs: std::sync::Mutex<Vec<(Instant, ProbeSpec)>>,
    answer: std::sync::Mutex<Option<(Duration, Outcome)>>,
    /// Пробы в полёте: брошенная — уже нет.
    live: Arc<()>,
}

#[cfg(test)]
impl FakeProbe {
    /// Проба длиной `after`: `cause` — провал, `None` — успех за 40 мс.
    pub fn answer(&self, after: Duration, cause: Option<CheckCause>) {
        let error = cause.map(|c| format!("{c:?}")).unwrap_or_default();
        let latency_ms = (cause != Some(CheckCause::NoLink)).then_some(40);
        let o = Outcome { ok: cause.is_none(), latency_ms, colo: String::new(), loc: String::new(), cause, error, date: None };
        *self.answer.lock().unwrap() = Some((after, o));
    }

    /// Время сервера в ответах.
    pub fn dated(&self, date: u64) {
        if let Some((_, o)) = &mut *self.answer.lock().unwrap() {
            o.date = Some(date);
        }
    }

    /// Время ответа.
    pub fn latency(&self, ms: u32) {
        if let Some((_, o)) = &mut *self.answer.lock().unwrap() {
            o.latency_ms = Some(ms);
        }
    }

    pub fn hang(&self) {
        *self.answer.lock().unwrap() = None;
    }

    pub fn runs(&self) -> Vec<(Instant, ProbeSpec)> {
        self.runs.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.runs.lock().unwrap().len()
    }

    pub fn live(&self) -> usize {
        Arc::strong_count(&self.live) - 1
    }
}

#[cfg(test)]
impl Probe for FakeProbe {
    fn run(&self, spec: ProbeSpec) -> BoxFuture<Outcome> {
        self.runs.lock().unwrap().push((Instant::now(), spec));
        let (answer, live) = (self.answer.lock().unwrap().clone(), self.live.clone());
        Box::pin(async move {
            let _live = live;
            let Some((after, o)) = answer else { return std::future::pending().await };
            tokio::time::sleep(after).await;
            o
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    mod harness;
    mod answers;
    mod names;
    mod icmp;

    use harness::*;
    use crate::testutil::{read_req, resp};
    use crate::tunnel::route::FakeResolve;
    use awgm_net::build_dns_reply;
    use std::net::Ipv6Addr;
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket};
    use tokio::sync::oneshot;
}
