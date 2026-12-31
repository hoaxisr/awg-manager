//! Адрес endpoint и маршрут до него мимо туннеля (tunnels B16–B18, Q8). Маршрут — в main
//! ядра, своя строка `proto boot`; копии NDMS в таблицах 4096/16384+ не трогаем (B17).

use std::future::Future;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::pin::Pin;
use std::time::Duration;

use super::record::{EndpointRoute, TunnelId};
use crate::sys::exec::{Cmd, ExecError, IP, Runner};

/// Срок одного запроса имени (global-constraints): одиночное ожидание, не повтор.
pub const DNS_TIMEOUT: Duration = Duration::from_secs(5);
/// Метрика страховочного `unreachable` (B18): ниже любого настоящего маршрута.
const GUARD_METRIC: &str = "4095";

pub trait Resolve: Send + Sync {
    fn resolve<'a>(&'a self, host: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>>;
}

/// Прод: системный резолвер (`getaddrinfo`) в пуле блокирующих задач. Литерал IP
/// `ToSocketAddrs` разбирает сам, без запроса.
pub struct SysResolve;

impl Resolve for SysResolve {
    fn resolve<'a>(&'a self, host: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
        let owned = host.to_owned();
        Box::pin(async move {
            let lookup = tokio::task::spawn_blocking(move || (owned.as_str(), 0).to_socket_addrs());
            // По сроку поток getaddrinfo доживает сам: прервать его нельзя, ответ выбрасывается.
            match tokio::time::timeout(DNS_TIMEOUT, lookup).await {
                Err(_) => Err(format!("{host}: нет ответа DNS за срок")),
                Ok(Err(e)) => Err(format!("{host}: {e}")),
                Ok(Ok(Err(e))) => Err(format!("{host}: {e}")),
                Ok(Ok(Ok(addrs))) => Ok(addrs.map(|a| a.ip()).collect()),
            }
        })
    }
}

/// `host:port` или `[v6]:port` → адрес: литерал — без DNS; имя — первый IPv4 ответа, нет
/// IPv4 — первый IPv6 (Q8).
pub async fn resolve_endpoint(dns: &dyn Resolve, endpoint: &str) -> Result<SocketAddr, String> {
    resolve_keeping(dns, endpoint, None).await
}

/// То же, но `known` (адрес, на котором туннель работает) остаётся, пока имя на него указывает: порядок
/// нескольких адресов меняется от ответа к ответу, а смена адреса — запись на флеш (pingcheck B11).
pub async fn resolve_keeping(dns: &dyn Resolve, endpoint: &str, known: Option<IpAddr>) -> Result<SocketAddr, String> {
    let bad = || format!("{endpoint}: не host:port");
    let (host, port) = endpoint.rsplit_once(':').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    let host = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(h) => h,
        // IPv6 без скобок с портом (`2001:db8::1:51820`) неоднозначен: где кончается адрес.
        None if host.contains(':') => return Err(bad()),
        None => host,
    };
    if host.is_empty() {
        return Err(bad());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let ips = dns.resolve(host).await?;
    let kept = known.filter(|k| ips.contains(k));
    let ip = kept.or_else(|| ips.iter().find(|ip| ip.is_ipv4()).or(ips.first()).copied()).ok_or_else(|| format!("{host}: нет адресов"))?;
    Ok(SocketAddr::new(ip, port))
}

#[derive(Debug, thiserror::Error)]
pub enum RouteError {
    /// Путь до endpoint ведёт в сам туннель: маршрут дал бы петлю.
    #[error("маршрут до endpoint ведёт в туннель {dev}")]
    Loop { dev: String },
    /// Тот же адрес уже ведёт другой туннель в другое устройство: `replace` перезаписал
    /// бы его строку (ключ main — префикс и метрика).
    #[error("{ip}: маршрут до endpoint уже ведёт в {dev}")]
    Conflict { ip: IpAddr, dev: String },
    #[error("{0}: недопустимый адрес endpoint")]
    BadTarget(IpAddr),
    /// Ответ `ip route get` без `dev`.
    #[error("нет пути до endpoint: {0}")]
    NoGateway(String),
    #[error(transparent)]
    Exec(#[from] ExecError),
}

impl EndpointRoute {
    /// Через WAN `id` (B16).
    pub fn via_wan(ip: IpAddr, id: &str, dev: &str) -> Self {
        EndpointRoute { ip, dev: dev.to_owned(), wan: Some(id.to_owned()), guard: false, parent: None }
    }

    /// В родителя (B18); страховку ставит `guard`.
    pub fn via_parent(ip: IpAddr, parent: &TunnelId, dev: &str) -> Self {
        EndpointRoute { ip, dev: dev.to_owned(), wan: None, guard: true, parent: Some(parent.clone()) }
    }

    /// Та же строка: тот же адрес через тот же WAN или того же родителя, хотя бы и под другим именем устройства —
    /// его пересоздали, и строку переставляет каждый туннель за собой.
    pub fn same_way(&self, o: &Self) -> bool {
        self.ip == o.ip && self.parent == o.parent && self.wan == o.wan && (self.wan.is_some() || self.parent.is_some())
    }
}

/// Команда, ставящая `new` через WAN (B16): путь — `ip route get` с источником WAN (F612).
/// `others` — маршруты других туннелей (без своего): туда же — строка общая (F130), в другое место —
/// `Conflict` без команд.
pub async fn through_wan(
    run: &dyn Runner,
    new: &EndpointRoute,
    src: Option<IpAddr>,
    tunnel_dev: &str,
    others: &[&EndpointRoute],
) -> Result<Cmd, RouteError> {
    let ip = new.ip;
    check_target(ip)?;
    check_shared(new, others)?;
    let mut get = vec!["route".to_owned(), "get".to_owned(), ip.to_string()];
    if let Some(src) = src {
        get.extend(["from".to_owned(), src.to_string()]);
    }
    get.extend(["oif".to_owned(), new.dev.clone()]);
    let out = run.run(&ip_cmd(ip, get)).await?.stdout;
    let words: Vec<&str> = out.split_whitespace().collect();
    let after = |k: &str| words.windows(2).find(|w| w[0] == k).map(|w| w[1]);
    let dev = after("dev").ok_or_else(|| RouteError::NoGateway(out.trim().to_owned()))?;
    if dev == tunnel_dev {
        return Err(RouteError::Loop { dev: dev.to_owned() });
    }
    let mut replace = vec!["route".to_owned(), "replace".to_owned(), host(ip)];
    // Нет `via` — точка-точка (PPPoE): маршрут прямо в устройство.
    if let Some(gw) = after("via") {
        replace.extend(["via".to_owned(), gw.to_owned()]);
    }
    replace.extend(["dev".to_owned(), new.dev.clone()]);
    Ok(ip_cmd(ip, replace))
}

/// Команда, ставящая `new` в интерфейс родителя (B18); `guard` — следом. `others` — как у `through_wan`.
pub fn into_parent(new: &EndpointRoute, others: &[&EndpointRoute]) -> Result<Cmd, RouteError> {
    // Проверки — как у `through_wan`: маршрут на loopback/link-local ломает роутер и здесь, чужая
    // строка того же адреса перезаписалась бы и здесь.
    check_target(new.ip)?;
    check_shared(new, others)?;
    Ok(ip_cmd(new.ip, args(&["route", "replace", &host(new.ip), "dev", &new.dev])))
}

/// Страховочный `unreachable` к маршруту в родителя (B18): лёг родитель — пакеты к endpoint не уходят мимо
/// него в main.
pub async fn guard(run: &dyn Runner, ip: IpAddr) -> Result<(), RouteError> {
    run.run(&ip_cmd(ip, args(&["route", "replace", "unreachable", &host(ip), "metric", GUARD_METRIC]))).await?;
    Ok(())
}

/// Снимает свою строку (B17). Тот же адрес держит другой туннель — строка общая и
/// остаётся (F130). `others` — маршруты других туннелей; свой маршрут туда класть нельзя:
/// он «держал бы» сам себя, и строка не снялась бы никогда.
pub async fn unset(run: &dyn Runner, r: &EndpointRoute, others: &[&EndpointRoute]) -> Result<(), RouteError> {
    let shared: Vec<&&EndpointRoute> = others.iter().filter(|o| o.ip == r.ip).collect();
    if !shared.is_empty() {
        // Отступление от «команд нет» брифа: свой `unreachable` снимаем, если его не
        // держит другой. Иначе страховка переживёт последнего держателя (его `guard`
        // ложен — он её не снимет) и закроет адрес до перезагрузки.
        if r.guard && !shared.iter().any(|o| o.guard) {
            del(run, r.ip, args(&["route", "del", "unreachable", &host(r.ip), "metric", GUARD_METRIC])).await?;
        }
        return Ok(());
    }
    del(run, r.ip, args(&["route", "del", &host(r.ip), "dev", &r.dev, "proto", "boot"])).await?;
    if r.guard {
        del(run, r.ip, args(&["route", "del", "unreachable", &host(r.ip), "metric", GUARD_METRIC])).await?;
    }
    Ok(())
}

/// Строки уже нет (снята извне, перезагрузка, ушла вместе с устройством) — снимать нечего, не ошибка.
async fn del(run: &dyn Runner, ip: IpAddr, a: Vec<String>) -> Result<(), RouteError> {
    match run.run(&ip_cmd(ip, a)).await {
        Err(ExecError::Failed { stderr, .. }) if ["No such process", "Cannot find device"].iter().any(|s| stderr.contains(s)) => Ok(()),
        r => r.map(drop).map_err(RouteError::from),
    }
}

/// Строка `new` свободна или общая: ведёт туда же.
pub fn check_shared(new: &EndpointRoute, others: &[&EndpointRoute]) -> Result<(), RouteError> {
    match others.iter().find(|o| o.ip == new.ip && o.dev != new.dev && !new.same_way(o)) {
        Some(o) => Err(RouteError::Conflict { ip: new.ip, dev: o.dev.clone() }),
        None => Ok(()),
    }
}

/// F227/F230: маршрут на такой адрес ломает роутер или не имеет смысла. Набор — как Go
/// `netutil.SkipHostRoute`: loopback, link-local unicast и multicast, unspecified.
pub(super) fn check_target(ip: IpAddr) -> Result<(), RouteError> {
    let bad = ip.is_loopback()
        || ip.is_unspecified()
        || match ip {
            // 224.0.0.0/24 — link-local multicast (Go `IsLinkLocalMulticast`).
            IpAddr::V4(v4) => v4.is_link_local() || v4.octets()[..3] == [224, 0, 0],
            // ffX2::/16 — multicast с областью link-local, флаги X любые (как Go).
            IpAddr::V6(v6) => v6.is_unicast_link_local() || v6.segments()[0] & 0xff0f == 0xff02,
        };
    if bad { Err(RouteError::BadTarget(ip)) } else { Ok(()) }
}

fn host(ip: IpAddr) -> String {
    format!("{ip}/{}", if ip.is_ipv4() { 32 } else { 128 })
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_owned()).collect()
}

fn ip_cmd(ip: IpAddr, mut a: Vec<String>) -> Cmd {
    if ip.is_ipv6() {
        a.insert(0, "-6".to_owned());
    }
    Cmd { program: IP, args: a, stdin: None }
}

#[cfg(test)]
pub(crate) use fake::FakeResolve;

#[cfg(test)]
mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Ответы по имени; имени нет в таблице — ошибка. `calls` — число запросов.
    #[derive(Default)]
    pub(crate) struct FakeResolve {
        pub(crate) answers: HashMap<String, Result<Vec<IpAddr>, String>>,
        pub(crate) calls: AtomicUsize,
    }

    impl FakeResolve {
        pub(crate) fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Resolve for FakeResolve {
        fn resolve<'a>(&'a self, host: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let r = self.answers.get(host).cloned().unwrap_or_else(|| Err(format!("{host}: нет такого имени")));
            Box::pin(async move { r })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::exec::{Output, Recorder, Reply};

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn parent() -> TunnelId {
        "t-bbbbbb".parse().unwrap()
    }

    /// Маршрут через WAN: команда и её исполнение.
    async fn set(
        rec: &Recorder,
        ip: IpAddr,
        wan: (&str, &str),
        src: Option<IpAddr>,
        others: &[&EndpointRoute],
    ) -> Result<EndpointRoute, RouteError> {
        let new = EndpointRoute::via_wan(ip, wan.0, wan.1);
        rec.run(&through_wan(rec, &new, src, "opkgtun3", others).await?).await?;
        Ok(new)
    }

    /// То же в родителя.
    async fn set_via_parent(rec: &Recorder, ip: IpAddr, p: &TunnelId, dev: &str, others: &[&EndpointRoute]) -> Result<EndpointRoute, RouteError> {
        let new = EndpointRoute::via_parent(ip, p, dev);
        rec.run(&into_parent(&new, others)?).await?;
        Ok(new)
    }

    #[tokio::test]
    async fn tunnels_b16_route_argv_exact() {
        let rec = Recorder::default();
        rec.rule("route get", Reply::Ok("203.0.113.5 via 10.0.0.1 dev ppp0 src 10.0.0.2 uid 0 \n    cache \n"));
        let r = set(&rec, ip("203.0.113.5"), ("PPPoE0", "ppp0"), Some(ip("10.0.0.2")), &[]).await.unwrap();
        assert_eq!(
            rec.lines(),
            [
                "/opt/sbin/ip route get 203.0.113.5 from 10.0.0.2 oif ppp0",
                "/opt/sbin/ip route replace 203.0.113.5/32 via 10.0.0.1 dev ppp0",
            ]
        );
        assert_eq!(r, EndpointRoute { ip: ip("203.0.113.5"), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false, parent: None });

        // Точка-точка: без `via`. IPv6: `-6` и `/128`. Без источника — без `from`.
        let rec = Recorder::default();
        rec.rule("route get", Reply::Ok("2001:db8::5 from :: dev ppp0 proto kernel src 2001:db8::2 metric 256 pref medium"));
        set(&rec, ip("2001:db8::5"), ("PPPoE0", "ppp0"), None, &[]).await.unwrap();
        assert_eq!(
            rec.lines(),
            ["/opt/sbin/ip -6 route get 2001:db8::5 oif ppp0", "/opt/sbin/ip -6 route replace 2001:db8::5/128 dev ppp0"]
        );

        // Мусор и пустой ответ `route get` — без `dev`: отказ, replace нет.
        for out in ["", "garbage", "203.0.113.5 via 10.0.0.1 dev"] {
            let rec = Recorder::default();
            rec.rule("route get", Reply::Ok(out));
            let e = set(&rec, ip("203.0.113.5"), ("PPPoE0", "ppp0"), None, &[]).await.unwrap_err();
            assert!(matches!(e, RouteError::NoGateway(_)), "{out:?}: {e:?}");
            assert_eq!(rec.lines().len(), 1, "{out:?}");
        }
        // Отказ `route get` — Exec, replace нет.
        let rec = Recorder::default();
        rec.rule("route get", Reply::Fail);
        let e = set(&rec, ip("203.0.113.5"), ("PPPoE0", "ppp0"), None, &[]).await.unwrap_err();
        assert!(matches!(e, RouteError::Exec(_)), "{e:?}");
        assert_eq!(rec.lines().len(), 1);
    }

    // Мутация: без проверки `dev == tunnel_dev` → replace вызван, красный.
    #[tokio::test]
    async fn tunnels_b16_route_into_tunnel_is_loop() {
        let rec = Recorder::default();
        rec.rule("route get", Reply::Ok("203.0.113.5 dev opkgtun3 src 10.8.0.2"));
        let e = set(&rec, ip("203.0.113.5"), ("PPPoE0", "ppp0"), None, &[]).await.unwrap_err();
        assert!(matches!(&e, RouteError::Loop { dev } if dev == "opkgtun3"), "{e:?}");
        assert!(!rec.lines().iter().any(|l| l.contains("replace")), "{:?}", rec.lines());
    }

    // Мутация: без `check_target` / без link-local → команды есть, красный.
    #[tokio::test]
    async fn tunnels_b16_bad_targets_run_nothing() {
        for t in ["127.0.0.1", "169.254.1.1", "0.0.0.0", "fe80::1", "::", "::1", "224.0.0.251", "ff02::1", "ff12::1"] {
            let rec = Recorder::default();
            let e = set(&rec, ip(t), ("PPPoE0", "ppp0"), None, &[]).await.unwrap_err();
            assert!(matches!(e, RouteError::BadTarget(a) if a == ip(t)), "{t}: {e:?}");
            let e = set_via_parent(&rec, ip(t), &parent(), "opkgtun1", &[]).await.unwrap_err();
            assert!(matches!(e, RouteError::BadTarget(_)), "{t}: {e:?}");
            assert!(rec.lines().is_empty(), "{t}: {:?}", rec.lines());
        }
    }

    fn wan_route(s: &str) -> EndpointRoute {
        EndpointRoute { ip: ip(s), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false, parent: None }
    }

    /// Отказ с заданным stderr — Recorder знает только stderr «recorder».
    struct FailWith(&'static str);

    impl Runner for FailWith {
        fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
            let e = ExecError::Failed { line: cmd.line(), code: 2, stderr: self.0.into() };
            Box::pin(async move { Err(e) })
        }
    }

    #[tokio::test]
    async fn tunnels_b17_unset_only_own_row_proto_boot() {
        let rec = Recorder::default();
        unset(&rec, &wan_route("203.0.113.5"), &[]).await.unwrap();
        assert_eq!(rec.lines(), ["/opt/sbin/ip route del 203.0.113.5/32 dev ppp0 proto boot"]);
        // Строки уже нет — не ошибка; иной отказ — ошибка.
        for gone in ["RTNETLINK answers: No such process", "Cannot find device \"ppp0\""] {
            unset(&FailWith(gone), &wan_route("203.0.113.5"), &[]).await.unwrap();
        }
        let e = unset(&FailWith("RTNETLINK answers: Operation not permitted"), &wan_route("203.0.113.5"), &[]).await;
        assert!(matches!(e, Err(RouteError::Exec(_))), "{e:?}");
    }

    // Мутация: без проверки `others` → del вызван, красный.
    #[tokio::test]
    async fn tunnels_b16_shared_route_kept_while_other_holds() {
        let rec = Recorder::default();
        let other = wan_route("203.0.113.5");
        let unrelated = wan_route("203.0.113.9");
        unset(&rec, &wan_route("203.0.113.5"), &[&unrelated, &other]).await.unwrap();
        assert!(rec.lines().is_empty(), "{:?}", rec.lines());
        // Постановка: тот же адрес в то же устройство — общая строка, ставится.
        let put = Recorder::default();
        put.rule("route get", Reply::Ok("203.0.113.5 via 10.0.0.1 dev ppp0"));
        set(&put, ip("203.0.113.5"), ("PPPoE0", "ppp0"), None, &[&other]).await.unwrap();
        assert_eq!(put.lines().len(), 2);
        // Чужой адрес в `others` — своя строка снимается.
        unset(&rec, &wan_route("203.0.113.5"), &[&unrelated]).await.unwrap();
        assert_eq!(rec.lines().len(), 1);
    }

    // Мутация: без `check_shared` → команды есть, красный.
    #[tokio::test]
    async fn tunnels_b16_shared_ip_other_dev_is_conflict() {
        let other = wan_route("203.0.113.5");
        let rec = Recorder::default();
        rec.rule("route get", Reply::Ok("203.0.113.5 via 10.0.0.1 dev eth3"));
        let e = set(&rec, ip("203.0.113.5"), ("ISP", "eth3"), None, &[&other]).await.unwrap_err();
        assert!(matches!(&e, RouteError::Conflict { dev, .. } if dev == "ppp0"), "{e:?}");
        let e = set_via_parent(&rec, ip("203.0.113.5"), &parent(), "opkgtun1", &[&other]).await.unwrap_err();
        assert!(matches!(e, RouteError::Conflict { .. }), "{e:?}");
        assert!(rec.lines().is_empty(), "{:?}", rec.lines());
    }

    // Родитель пересоздан под другим именем: дети одного сервера переставляют общую строку по одному, и строка
    // первого второму не помеха. Через другого родителя — помеха. Мутация: сверять одно устройство → красный.
    #[tokio::test]
    async fn tunnels_b18_shared_route_of_one_parent_moves_with_it() {
        let rec = Recorder::default();
        let sibling = set_via_parent(&rec, ip("203.0.113.5"), &parent(), "opkgtun1", &[]).await.unwrap();
        let r = set_via_parent(&rec, ip("203.0.113.5"), &parent(), "opkgtun9", &[&sibling]).await;
        assert_eq!(r.unwrap().dev, "opkgtun9");
        let other: TunnelId = "t-cccccc".parse().unwrap();
        let e = set_via_parent(&rec, ip("203.0.113.5"), &other, "opkgtun9", &[&sibling]).await.unwrap_err();
        assert!(matches!(e, RouteError::Conflict { .. }), "{e:?}");
    }

    #[tokio::test]
    async fn tunnels_b18_parent_route_with_unreachable_guard() {
        let rec = Recorder::default();
        let r = set_via_parent(&rec, ip("203.0.113.5"), &parent(), "opkgtun1", &[]).await.unwrap();
        guard(&rec, ip("203.0.113.5")).await.unwrap();
        assert_eq!(r, EndpointRoute { ip: ip("203.0.113.5"), dev: "opkgtun1".into(), wan: None, guard: true, parent: Some(parent()) });
        assert_eq!(
            rec.lines(),
            [
                "/opt/sbin/ip route replace 203.0.113.5/32 dev opkgtun1",
                "/opt/sbin/ip route replace unreachable 203.0.113.5/32 metric 4095",
            ]
        );
        let rec = Recorder::default();
        unset(&rec, &r, &[]).await.unwrap();
        assert_eq!(
            rec.lines(),
            [
                "/opt/sbin/ip route del 203.0.113.5/32 dev opkgtun1 proto boot",
                "/opt/sbin/ip route del unreachable 203.0.113.5/32 metric 4095",
            ]
        );
        // Общий адрес: свою страховку снимает, если другой держатель без страховки; строку
        // маршрута — нет.
        let rec = Recorder::default();
        unset(&rec, &r, &[&wan_route("203.0.113.5")]).await.unwrap();
        assert_eq!(rec.lines(), ["/opt/sbin/ip route del unreachable 203.0.113.5/32 metric 4095"]);
        let rec = Recorder::default();
        unset(&rec, &r, &[&r.clone()]).await.unwrap();
        assert!(rec.lines().is_empty(), "{:?}", rec.lines());
    }

    #[tokio::test]
    async fn tunnels_q8_resolve_prefers_ipv4_and_skips_dns_for_literal() {
        let mut dns = FakeResolve::default();
        dns.answers.insert("vpn.example".into(), Ok(vec![ip("2001:db8::1"), ip("198.51.100.1")]));
        dns.answers.insert("v6.example".into(), Ok(vec![ip("2001:db8::2")]));
        dns.answers.insert("empty.example".into(), Ok(vec![]));
        for (ep, want) in [("203.0.113.5:51820", "203.0.113.5:51820"), ("[2001:db8::9]:443", "[2001:db8::9]:443")] {
            assert_eq!(resolve_endpoint(&dns, ep).await.unwrap(), want.parse::<SocketAddr>().unwrap());
        }
        assert_eq!(dns.calls(), 0, "литерал — без DNS");
        assert_eq!(resolve_endpoint(&dns, "vpn.example:51820").await.unwrap(), "198.51.100.1:51820".parse().unwrap());
        assert_eq!(resolve_endpoint(&dns, "v6.example:1").await.unwrap(), "[2001:db8::2]:1".parse().unwrap());
        assert_eq!(dns.calls(), 2);
        // Известный адрес держится, пока имя на него указывает; литерал его не спрашивает.
        for (ep, known, want) in [
            ("vpn.example:1", "2001:db8::1", "[2001:db8::1]:1"),
            ("vpn.example:1", "192.0.2.9", "198.51.100.1:1"),
            ("203.0.113.5:1", "192.0.2.9", "203.0.113.5:1"),
        ] {
            assert_eq!(resolve_keeping(&dns, ep, Some(ip(known))).await.unwrap(), want.parse().unwrap(), "{ep} {known}");
        }
        for host in ["empty.example", "missing.example"] {
            let e = resolve_endpoint(&dns, &format!("{host}:51820")).await.unwrap_err();
            assert!(e.contains(host), "{e}");
        }
        // Усечённый и мусорный ввод — отказ без DNS.
        let before = dns.calls();
        let bad = ["", "vpn.example", "vpn.example:", ":51820", "vpn.example:99999", "[]:1", "vpn.example:x", "2001:db8::1:51820"];
        for ep in bad {
            assert!(resolve_endpoint(&dns, ep).await.is_err(), "{ep:?}");
        }
        assert_eq!(dns.calls(), before);
    }

    #[tokio::test]
    async fn tunnels_q8_sys_resolve_literal_without_dns() {
        assert_eq!(SysResolve.resolve("192.0.2.1").await.unwrap(), [ip("192.0.2.1")]);
    }
}
