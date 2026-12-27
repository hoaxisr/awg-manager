//! Чтения роутера: свой адрес, настройки HTTP и блокировки входа.

use super::*;

/// Веб-сервер роутера: где спрашивать `/auth` и сколько отказов он терпит.
#[derive(Debug, PartialEq, Eq)]
pub struct HttpConfig {
    pub port: u16,
    pub lockout: Lockout,
}

/// `ip http lockout-policy`: `threshold` отказов за скользящее `window` — бан адреса.
#[derive(Debug, PartialEq, Eq)]
pub struct Lockout {
    /// `u32::MAX` — политика выключена.
    pub threshold: u32,
    pub window: Duration,
}

/// Чтения для входа паролем роутера (П6).
impl Ndms {
    /// Смещение пояса роутера от UTC сейчас, секунды к востоку. NDMS не ответил или форма иная — `None`.
    pub async fn utc_offset(&self) -> Option<i64> {
        let v = self.rci.get("show/clock/date").await.ok()?;
        let tz = v.get("tz")?.get(0)?;
        let dst = match v.get("dst")?.as_str()? {
            "active" => tz.get("dstoffset")?.as_i64()?,
            "inactive" => 0,
            _ => return None,
        };
        tz.get("stdoffset")?.as_i64()?.checked_add(dst)
    }

    /// На каждую попытку, без кэша.
    pub async fn http_config(&self) -> Result<HttpConfig, RciError> {
        const PATH: &str = "show/rc/ip/http";
        let v = self.rci.get(PATH).await?;
        http_config(&v).ok_or_else(|| RciError::Body { op: format!("GET /rci/{PATH}"), msg: "порт или lockout-policy не разобраны".into() })
    }

    /// Адрес `Bridge0` из карты как есть: её ведут хуки, а список на каждую попытку входа держал бы очередь RCI и
    /// ждал бы `ListHold`. Годного адреса в карте нет (первый список не прочитан, запись снята, адрес уже не наш) —
    /// свежий список: записи или адреса нет и в нём — `None`, не разобран или не на этом роутере — ошибка.
    pub async fn lan_address(&self) -> Result<Option<Ipv4Addr>, RciError> {
        let known = self.ifaces.current().await?.get("Bridge0").and_then(|i| i.address.parse().ok());
        if let Some(ip) = known.filter(|ip| own_address(*ip).is_ok()) {
            return Ok(Some(ip));
        }
        let Some(i) = self.ifaces.confirm("Bridge0").await?.filter(|i| !i.address.is_empty()) else { return Ok(None) };
        let bad = |msg| RciError::Body { op: "адрес Bridge0".into(), msg };
        let ip = i.address.parse().map_err(|_| bad(format!("не IPv4: {:?}", i.address)))?;
        own_address(ip).map_err(|e| bad(format!("{ip} не на этом роутере: {e}")))?;
        Ok(Some(ip))
    }
}

/// Адрес — этого роутера: чужой ядро ОС привязать не даёт (`EADDRNOTAVAIL`), пакетов нет. Годится, пока
/// `net.ipv4.ip_nonlocal_bind` = 0, как на Keenetic. Адрес из карты бывает прежним, а пароль проверяет только сам
/// роутер.
fn own_address(ip: Ipv4Addr) -> io::Result<()> {
    UdpSocket::bind((ip, 0)).map(drop)
}

/// Числа приходят и числом, и строкой — зависит от прошивки. Порта нет — 80; политики нет — пороги
/// прошивки, 5 за 3 минуты. Есть, но не разобрано — `None`, а не догадка: порог, угаданный выше
/// настоящего, — бан. Ноль смысла не имеет нигде: ни порта, ни порога, ни окна такого нет.
fn http_config(v: &Value) -> Option<HttpConfig> {
    let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok()).filter(|n| *n != 0);
    let http = v.as_object()?;
    let port = http.get("port").map_or(Some(80), |p| number(p)?.try_into().ok())?;
    let mut lockout = Lockout { threshold: 5, window: Duration::from_secs(3 * 60) };
    match http.get("lockout-policy") {
        None => {}
        Some(p) if p["enable"] == false => lockout.threshold = u32::MAX,
        Some(p) => {
            lockout = Lockout {
                threshold: number(&p["threshold"])?.try_into().ok()?,
                window: Duration::from_secs(number(&p["observation-window"])?.checked_mul(60)?),
            };
        }
    }
    Some(HttpConfig { port, lockout })
}
