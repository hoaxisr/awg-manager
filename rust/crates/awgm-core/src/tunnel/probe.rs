//! Одна проба туннеля (pingcheck B1, B7, B7а, B9): запрос по HTTP через интерфейс туннеля, только IPv4.
//! Счёт и порог — в `check`.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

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
pub const DEFAULT_URL: &str = "http://cp.cloudflare.com/generate_204";
/// Страница способа `warp`: город выхода и признак WARP одним ответом.
pub const TRACE_URL: &str = "http://cp.cloudflare.com/cdn-cgi/trace";

/// Серверы имён способа `warp`: видны изнутри WARP, что бы ни стояло в записи туннеля.
const WARP_DNS: [IpAddr; 2] = [IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), IpAddr::V4(Ipv4Addr::new(1, 0, 0, 1))];
/// Пределы ответа: адрес проверки задаёт пользователь, а отвечать может кто угодно на пути.
const BODY_MAX: usize = 4 << 10;
const HEAD_MAX: usize = 16 << 10;

const UNRECOGNIZED: &str = "ответ проверки не распознан";

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSpec {
    /// Имя устройства ядра: к нему привязаны все сокеты пробы.
    pub iface: String,
    /// Серверы имён туннеля; пусто — системный резолвер. Способу `warp` не нужны.
    pub dns: Vec<IpAddr>,
    pub method: CheckMethod,
    /// Итог [`effective_url`].
    pub url: String,
    pub exclude_colos: Vec<String>,
}

impl ProbeSpec {
    /// Проба туннеля `t` с настройками `s`; `None` — у туннеля нет интерфейса.
    pub fn of(t: &Tunnel, s: &CheckSettings) -> Option<ProbeSpec> {
        Some(ProbeSpec {
            iface: t.link()?.kernel().to_owned(),
            dns: t.interface().dns.clone(),
            method: s.method,
            url: effective_url(s),
            exclude_colos: s.exclude_colos.clone(),
        })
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
                CheckMethod::Http => spec.dns.as_slice(),
                CheckMethod::Warp => &WARP_DNS,
            };
            let servers: Vec<SocketAddr> = ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
            match timeout_at(deadline, exchange(&spec, &servers, &*dns, deadline)).await {
                Ok(Ok(a)) => judge(&spec, a),
                Ok(Err(e)) => no_link(None, e),
                Err(_) => no_link(None, "нет ответа за срок".into()),
            }
        })
    }
}

/// Адрес, по которому проверка идёт на деле (F749). Голый IP — общий адрес: умолчания 2.x разложили по
/// записям `8.8.8.8`, а веб-сервера там нет.
pub fn effective_url(s: &CheckSettings) -> String {
    let target = s.target.trim();
    match s.method {
        CheckMethod::Warp => TRACE_URL.into(),
        CheckMethod::Http if target.is_empty() || target.parse::<IpAddr>().is_ok() => DEFAULT_URL.into(),
        CheckMethod::Http if target.contains("://") => target.into(),
        CheckMethod::Http => format!("http://{target}"),
    }
}

struct Answer {
    status: StatusCode,
    latency_ms: u32,
    /// Только у `warp`; `None` — длиннее предела или оборвано.
    body: Option<Bytes>,
}

/// Запрос по HTTP. Перенаправления не выполняются: 3xx — уже ответ.
async fn exchange(spec: &ProbeSpec, servers: &[SocketAddr], dns: &dyn Resolve, deadline: Instant) -> Result<Answer, String> {
    let uri: Uri = spec.url.parse().map_err(|_| "негодный адрес проверки")?;
    let (host, port) = (uri.host().unwrap_or_default(), uri.port_u16().unwrap_or(80));
    let mut addrs = if servers.is_empty() && host.parse::<IpAddr>().is_err() {
        dns.resolve(host).await?.into_iter().map(|ip| SocketAddr::new(ip, port)).collect()
    } else {
        awgm_net::resolve_v4_via_dns(host, port, Some(&spec.iface), servers, deadline).await.map_err(|e| format!("{host}: {e}"))?
    };
    addrs.retain(SocketAddr::is_ipv4);
    // Срок и задержка — у каждого адреса свои: молчащий сосед не съедает срок остальных и в задержку не входит.
    let mut connected = Err(format!("{host}: нет адресов IPv4"));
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
    let req = Request::get(path).header(header::HOST, host).header(header::CONNECTION, "close").body(Empty::<Bytes>::new());
    let req = req.map_err(|_| "негодный адрес проверки")?;
    let broken = |_| "соединение оборвалось до ответа".to_owned();
    let (mut tx, conn) = http1::Builder::new().max_buf_size(HEAD_MAX).handshake(TokioIo::new(s)).await.map_err(broken)?;
    // Соединение hyper закрывает сам, как только брошены `tx` и ответ, — и по сроку, и вместе с пробой.
    tokio::spawn(conn);
    let r = tx.send_request(req).await.map_err(broken)?;
    let status = r.status();
    let body = match spec.method {
        CheckMethod::Http => None,
        CheckMethod::Warp => Limited::new(r.into_body(), BODY_MAX).collect().await.ok().map(|b| b.to_bytes()),
    };
    Ok(Answer { status, latency_ms, body })
}

fn judge(spec: &ProbeSpec, a: Answer) -> Outcome {
    let latency_ms = Some(a.latency_ms);
    if spec.method == CheckMethod::Http {
        return match a.status.as_u16() {
            200..=399 => Outcome { ok: true, latency_ms, colo: String::new(), loc: String::new(), cause: None, error: String::new() },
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
    Outcome { ok: cause.is_none(), latency_ms, colo: t.colo, loc: t.loc, cause, error: error.into() }
}

fn no_link(latency_ms: Option<u32>, error: String) -> Outcome {
    Outcome { ok: false, latency_ms, colo: String::new(), loc: String::new(), cause: Some(CheckCause::NoLink), error }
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
        let o = Outcome { ok: cause.is_none(), latency_ms, colo: String::new(), loc: String::new(), cause, error };
        *self.answer.lock().unwrap() = Some((after, o));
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
    use crate::testutil::{read_req, resp};
    use crate::tunnel::route::FakeResolve;
    use awgm_net::build_dns_reply;
    use std::net::Ipv6Addr;
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket};
    use tokio::sync::oneshot;

    /// Сервер на один запрос; ответ — дословно, соединение держится, пока его не закроет клиент.
    async fn serve(reply: String) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/x", l.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let (head, _) = read_req(&mut s).await.unwrap();
            assert!(head.starts_with("get /x http/1.1\r\n"), "{head}");
            let _ = s.write_all(reply.as_bytes()).await;
            let _ = read_req(&mut s).await;
        });
        url
    }

    fn spec(method: CheckMethod, url: String) -> ProbeSpec {
        ProbeSpec { iface: "lo".into(), dns: vec![], method, url, exclude_colos: vec![] }
    }

    async fn run(s: ProbeSpec) -> Outcome {
        NetProbe::new(Arc::new(FakeResolve::default())).run(s).await
    }

    async fn http(reply: String) -> Outcome {
        run(spec(CheckMethod::Http, serve(reply).await)).await
    }

    fn trace(colo: &str, warp: &str) -> String {
        format!("fl=1f1\nh=cp.cloudflare.com\nip=203.0.113.77\nts=1.0\ncolo={colo}\nloc=fi\ntls=off\n{warp}gateway=off\n")
    }

    async fn warp(body: &str, exclude: &[&str]) -> Outcome {
        let url = serve(resp("200 OK", "", body)).await;
        run(ProbeSpec { exclude_colos: exclude.iter().map(|c| (*c).to_owned()).collect(), ..spec(CheckMethod::Warp, url) }).await
    }

    // B7. 3xx — уже ответ: перенаправление не выполняется.
    #[tokio::test]
    async fn http_200_to_399_ok() {
        for status in ["200 OK", "204 No Content", "302 Found", "399 X"] {
            let o = http(resp(status, "location: http://192.0.2.1/\r\n", "")).await;
            let want = Outcome { ok: true, latency_ms: o.latency_ms, colo: String::new(), loc: String::new(), cause: None, error: String::new() };
            assert_eq!(o, want, "{status}");
            assert!(o.latency_ms.is_some_and(|ms| ms >= 1), "{status}: {o:?}");
        }
    }

    // B7. Мутация: успех до 500 → красный.
    #[tokio::test]
    async fn http_400_fails_no_link() {
        for code in [400, 404, 503] {
            let o = http(resp(&format!("{code} X"), "", "")).await;
            assert_eq!((o.ok, o.cause, o.error), (false, Some(CheckCause::NoLink), format!("ответ HTTP {code}")));
        }
        let refused = TcpSocket::new_v4().unwrap();
        refused.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let o = run(spec(CheckMethod::Http, format!("http://{}/", refused.local_addr().unwrap()))).await;
        assert_eq!((o.ok, o.cause, o.latency_ms), (false, Some(CheckCause::NoLink), None), "{o:?}");
    }

    // B1: соединение — только в интерфейсе туннеля. Имя даёт системный резолвер: до соединения интерфейс
    // не спрашивает никто. Мутация: соединение без интерфейса → красный.
    #[tokio::test(start_paused = true)]
    async fn connection_never_leaves_its_interface() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let url = format!("http://{NAME}:{}/", l.local_addr().unwrap().port());
        let p = NetProbe::new(system(&[Ipv4Addr::LOCALHOST.into()]));
        let o = p.run(ProbeSpec { iface: "awgm_no_such0".into(), ..spec(CheckMethod::Http, url) }).await;
        assert_eq!((o.ok, o.error.as_str()), (false, "соединение: интерфейс не поднят"));
        assert!(l.accept().is_err(), "соединение ушло мимо интерфейса");
    }

    // B1, B9: и запрос имени — только в нём. Мутация: запрос без интерфейса → красный.
    #[tokio::test(start_paused = true)]
    async fn name_query_never_leaves_its_interface() {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_nonblocking(true).unwrap();
        let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port: udp.local_addr().unwrap().port() };
        let s = spec(CheckMethod::Http, format!("http://{NAME}/"));
        let o = p.run(ProbeSpec { iface: "awgm_no_such0".into(), dns: vec![Ipv4Addr::LOCALHOST.into()], ..s }).await;
        assert_eq!((o.ok, o.error), (false, format!("{NAME}: интерфейс не поднят")));
        assert!(udp.recv_from(&mut [0; 512]).is_err(), "запрос имени ушёл мимо интерфейса");
    }

    // B7а. Мутация: не заполнять `colo` → красный.
    #[tokio::test]
    async fn warp_ok_reports_place() {
        let o = warp(&trace("HEL", "warp=on\n"), &["DME"]).await;
        assert_eq!((o.ok, o.colo.as_str(), o.loc.as_str(), o.cause, o.error.as_str()), (true, "HEL", "FI", None, ""));
        assert!(o.latency_ms.is_some());
    }

    #[tokio::test]
    async fn warp_plus_is_ok() {
        assert!(warp(&trace("HEL", "warp=plus\n"), &[]).await.ok);
    }

    #[tokio::test]
    async fn warp_off_is_not_warp() {
        let o = warp(&trace("HEL", "warp=off\n"), &["HEL"]).await;
        assert_eq!((o.ok, o.cause, o.colo.as_str()), (false, Some(CheckCause::NotWarp), "HEL"));
        assert!(o.latency_ms.is_some(), "{o:?}");
        assert_eq!(o.error, "сервер отвечает, но WARP на нём не работает");
    }

    // Мутация: пустой `warp` — успех (так в 2.x) → красный.
    #[tokio::test]
    async fn missing_warp_is_not_warp() {
        for w in ["", "warp=\n"] {
            let o = warp(&trace("HEL", w), &[]).await;
            assert_eq!((o.ok, o.cause), (false, Some(CheckCause::NotWarp)), "{w:?}");
        }
    }

    // Мутация: сравнение с учётом регистра → красный.
    #[tokio::test]
    async fn warp_skipped_place_fails_with_place() {
        let o = warp(&trace("dme", "warp=on\n"), &["ARN", "DME"]).await;
        assert_eq!((o.ok, o.cause, o.colo.as_str(), o.loc.as_str()), (false, Some(CheckCause::SkippedPlace), "DME", "FI"));
        assert!(o.latency_ms.is_some() && !o.error.is_empty(), "{o:?}");
    }

    // Страница-заглушка — не «WARP не работает», а «связи нет». Мутация: `not_warp` → красный.
    #[tokio::test]
    async fn warp_garbage_200_is_no_link() {
        let long = format!("colo={}\nwarp=on\n", "A".repeat(8));
        for body in ["<html>Доступ ограничен</html>", "", "warp=on\n", "colo=<b>\nwarp=on\n", &long] {
            let o = warp(body, &[]).await;
            assert_eq!((o.ok, o.cause, o.error.as_str()), (false, Some(CheckCause::NoLink), UNRECOGNIZED), "{body}");
        }
        let url = serve(resp("403 Forbidden", "", &trace("HEL", "warp=on\n"))).await;
        assert_eq!(run(spec(CheckMethod::Warp, url)).await.cause, Some(CheckCause::NoLink));
    }

    // Адрес выхода — личные данные. Мутация: тело ответа в тексте ошибки → красный.
    #[tokio::test]
    async fn trace_ip_never_leaves() {
        for (colo, w) in [("HEL", "warp=on\n"), ("DME", "warp=on\n"), ("HEL", "warp=off\n"), ("", "")] {
            let o = format!("{:?}", warp(&trace(colo, w), &["DME"]).await);
            assert!(!o.contains("203.0.113"), "{o}");
        }
    }

    // Мутация: читать тело до конца → срок пробы вместо отказа, красный.
    #[tokio::test(start_paused = true)]
    async fn body_is_capped() {
        let t = Instant::now();
        // Без длины: конец — закрытие соединения, а его не будет.
        let url = serve(format!("HTTP/1.1 200 OK\r\n\r\n{}{}", trace("HEL", "warp=on\n"), "x".repeat(1 << 20))).await;
        let o = run(spec(CheckMethod::Warp, url)).await;
        assert_eq!((o.ok, o.cause, o.error.as_str()), (false, Some(CheckCause::NoLink), UNRECOGNIZED));
        assert!(t.elapsed() < CONNECT_BOUND, "{:?}", t.elapsed());
    }

    // Мутация: снять `max_buf_size` → красный.
    #[tokio::test]
    async fn head_is_capped() {
        let o = http(resp("200 OK", &format!("x: {}\r\n", "x".repeat(4 * HEAD_MAX)), "")).await;
        assert_eq!((o.ok, o.cause), (false, Some(CheckCause::NoLink)), "{o:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn silent_server_ends_at_bound() {
        let url = serve(String::new()).await;
        let t = Instant::now();
        let o = run(spec(CheckMethod::Http, url)).await;
        assert_eq!((t.elapsed(), o.ok, o.cause), (Duration::from_secs(7), false, Some(CheckCause::NoLink)), "{o:?}");
    }

    /// Сервер, до которого не дойти: очередь приёма занята, и ядро молча отбрасывает следующий SYN.
    async fn deaf(at: SocketAddr) -> (TcpListener, TcpStream) {
        let l = TcpSocket::new_v4().unwrap();
        l.bind(at).unwrap();
        let l = l.listen(0).unwrap();
        let held = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        (l, held)
    }

    // Мутация: срок соединения — срок пробы → красный.
    #[tokio::test(start_paused = true)]
    async fn connect_ends_at_its_bound() {
        let d = deaf("127.0.0.1:0".parse().unwrap()).await;
        let at = d.0.local_addr().unwrap();
        let t = Instant::now();
        let o = run(spec(CheckMethod::Http, format!("http://{at}/"))).await;
        assert_eq!((t.elapsed(), o.cause, o.latency_ms), (Duration::from_secs(3), Some(CheckCause::NoLink), None), "{o:?}");
    }

    // B7. Мутации: срок соединения — один на все адреса; задержка — от первого адреса; снят срок пробы → красный.
    #[tokio::test(start_paused = true)]
    async fn silent_address_leaves_the_next_its_bound() {
        let url = named().await;
        let port = url.parse::<Uri>().unwrap().port_u16().unwrap();
        let ip = |n| Ipv4Addr::new(127, 0, 0, n);
        let mut held = vec![];
        for n in 2..=4 {
            held.push(deaf((ip(n), port).into()).await);
        }
        let probe = |ips: [u8; 3]| {
            let p = NetProbe::new(system(&ips.map(|n| ip(n).into())));
            p.run(spec(CheckMethod::Http, url.clone()))
        };
        let t = Instant::now();
        let o = probe([2, 1, 3]).await;
        assert_eq!((o.ok, t.elapsed()), (true, CONNECT_BOUND), "{o:?}");
        assert!(o.latency_ms.is_some_and(|ms| ms < 100), "{o:?}");
        let t = Instant::now();
        let o = probe([2, 3, 4]).await;
        assert_eq!((o.ok, t.elapsed()), (false, PROBE_BOUND), "{o:?}");
    }

    /// Сервер, который после `reply` молчит: адрес, «запрос получен», «клиент закрыл соединение».
    async fn hold(reply: &'static str) -> (String, oneshot::Receiver<()>, oneshot::Receiver<()>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/x", l.local_addr().unwrap());
        let ((asked, on_asked), (closed, on_closed)) = (oneshot::channel(), oneshot::channel());
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            read_req(&mut s).await.unwrap();
            s.write_all(reply.as_bytes()).await.unwrap();
            asked.send(()).unwrap();
            assert!(read_req(&mut s).await.is_none());
            closed.send(()).unwrap();
        });
        (url, on_asked, on_closed)
    }

    // П1: пробу снимают `abort`. Мутация: запрос — в отдельной задаче, проба ждёт её итога → красный.
    #[tokio::test(start_paused = true)]
    async fn aborted_probe_closes_connection() {
        let (url, asked, closed) = hold("").await;
        let t = tokio::spawn(run(spec(CheckMethod::Http, url)));
        asked.await.unwrap();
        t.abort();
        tokio::time::timeout(Duration::from_secs(60), closed).await.expect("соединение осталось").unwrap();
    }

    // И по сроку: до ответа и посреди тела. Мутация та же.
    #[tokio::test(start_paused = true)]
    async fn expired_probe_closes_connection() {
        let mut got = vec![];
        for (method, reply) in [(CheckMethod::Http, ""), (CheckMethod::Warp, "HTTP/1.1 200 OK\r\ncontent-length: 99\r\n\r\ncolo=")] {
            let (url, _asked, closed) = hold(reply).await;
            let t = Instant::now();
            assert!(!run(spec(method, url)).await.ok);
            assert_eq!(t.elapsed(), PROBE_BOUND, "{method:?}");
            got.push(tokio::time::timeout(Duration::from_secs(60), closed).await.is_ok());
        }
        assert_eq!(got, [true, true], "соединение осталось");
    }

    const NAME: &str = "probe.example.test";

    /// Системный резолвер, знающий только [`NAME`].
    fn system(ips: &[IpAddr]) -> Arc<FakeResolve> {
        Arc::new(FakeResolve { answers: [(NAME.to_owned(), Ok(ips.to_vec()))].into(), ..FakeResolve::default() })
    }

    /// `serve` под именем [`NAME`].
    async fn named() -> String {
        serve(resp("204 No Content", "", "")).await.replace("127.0.0.1", NAME)
    }

    /// DNS на loopback: каждый ответ — через `pause`, `rcode` 0 — с адресом 127.0.0.1.
    async fn dns(pause: Duration, rcode: u16) -> u16 {
        dns_at("127.0.0.1:0".parse().unwrap(), pause, rcode, None, LOOPBACK).await
    }

    const LOOPBACK: &[IpAddr] = &[IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)];

    /// То же на заданном адресе и с адресами `ips`; на запросы типа `mute` — молчание.
    async fn dns_at(at: SocketAddr, pause: Duration, rcode: u16, mute: Option<u8>, ips: &'static [IpAddr]) -> u16 {
        let udp = UdpSocket::bind(at).await.unwrap();
        let port = udp.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0; 512];
            loop {
                let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
                // Тип — предпоследнее поле вопроса.
                if mute == Some(buf[n - 3]) {
                    continue;
                }
                tokio::time::sleep(pause).await;
                udp.send_to(&build_dns_reply(&buf[..n], rcode, false, ips), peer).await.unwrap();
            }
        });
        port
    }

    // B7. Мутация: счёт от начала пробы → красный.
    #[tokio::test(start_paused = true)]
    async fn latency_excludes_dns() {
        let dns_port = dns(Duration::from_millis(400), 0).await;
        let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port };
        let t = Instant::now();
        let o = p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..spec(CheckMethod::Http, named().await) }).await;
        assert!(o.ok && t.elapsed() >= Duration::from_millis(400), "{o:?}");
        assert!(o.latency_ms.is_some_and(|ms| ms < 100), "{o:?}");
    }

    // Потеря ответа AAAA пробу не держит, а потеря A ведёт ко второму серверу. Мутация: спрашивать и AAAA → красный.
    #[tokio::test(start_paused = true)]
    async fn only_ipv4_is_asked() {
        let (a, aaaa) = (1, 28);
        let port = dns_at("127.0.0.1:0".parse().unwrap(), Duration::ZERO, 0, Some(aaaa), LOOPBACK).await;
        dns_at((Ipv4Addr::new(127, 0, 0, 2), port).into(), Duration::ZERO, 0, Some(a), LOOPBACK).await;
        let mut got = vec![];
        for first in [1, 2] {
            let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port: port };
            let servers = [first, 1].map(|n| Ipv4Addr::new(127, 0, 0, n).into()).to_vec();
            let s = ProbeSpec { dns: servers, ..spec(CheckMethod::Http, named().await) };
            let t = Instant::now();
            let o = p.run(s).await;
            got.push((o.ok, t.elapsed().as_secs(), o.error));
        }
        assert_eq!(got, [(true, 0, String::new()), (true, 5, String::new())]);
    }

    // B1, B9: имя — у серверов туннеля; их нет — системный резолвер, из ответа только IPv4. Отказ серверов
    // туннеля к системному не ведёт. Мутации: не звать резолвер; звать его и при отказе; не отсеивать IPv6.
    #[tokio::test]
    async fn names_asked_at_tunnel_dns_else_system() {
        let sys = system(&[Ipv6Addr::LOCALHOST.into(), Ipv4Addr::LOCALHOST.into()]);
        let p = NetProbe { dns: sys.clone(), dns_port: dns(Duration::ZERO, 2).await };
        let o = p.run(spec(CheckMethod::Http, named().await)).await;
        assert_eq!((o.ok, sys.calls()), (true, 1), "{o:?}");
        let o = p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..spec(CheckMethod::Http, named().await) }).await;
        assert_eq!((o.ok, o.cause, sys.calls()), (false, Some(CheckCause::NoLink), 1), "{o:?}");
        let v6 = NetProbe::new(system(&[Ipv6Addr::LOCALHOST.into()]));
        let o = v6.run(spec(CheckMethod::Http, named().await)).await;
        assert_eq!(o.error, format!("{NAME}: нет адресов IPv4"));
    }

    // Имя только с IPv6 и имя, которого нет, — разные причины. Мутация: пустой ответ на `A` — «не найдено» → красный.
    #[tokio::test(start_paused = true)]
    async fn name_without_ipv4_is_not_missing() {
        let mut got = vec![];
        for rcode in [0, 3] {
            let port = dns_at("127.0.0.1:0".parse().unwrap(), Duration::ZERO, rcode, None, &LOOPBACK[1..]).await;
            let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port: port };
            let s = spec(CheckMethod::Http, format!("http://{NAME}/"));
            got.push(p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..s }).await.error);
        }
        assert_eq!(got, [format!("{NAME}: нет адресов IPv4"), format!("{NAME}: имя не найдено")]);
    }

    // B7а: серверы имён туннеля способу `warp` не указ. Мутация: взять их → красный.
    #[tokio::test(start_paused = true)]
    async fn warp_asks_its_own_dns() {
        let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port: dns(Duration::ZERO, 0).await };
        let o = p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..spec(CheckMethod::Warp, named().await) }).await;
        // 1.1.1.1 из `lo` не ответит, и страница не запрошена.
        assert_eq!((o.ok, o.latency_ms), (false, None), "{o:?}");
        assert_ne!(o.error, UNRECOGNIZED);
    }

    // F749.
    #[test]
    fn effective_url_table() {
        for (target, want) in [
            ("", DEFAULT_URL),
            (" ", DEFAULT_URL),
            ("8.8.8.8", DEFAULT_URL),
            ("2001:db8::1", DEFAULT_URL),
            ("example.com/x", "http://example.com/x"),
            ("8.8.8.8:80/x", "http://8.8.8.8:80/x"),
            ("http://a/b", "http://a/b"),
        ] {
            let s = CheckSettings { target: target.into(), ..CheckSettings::default() };
            assert_eq!(effective_url(&s), want, "{target:?}");
            assert_eq!(effective_url(&CheckSettings { method: CheckMethod::Warp, ..s }), TRACE_URL);
        }
    }
}
