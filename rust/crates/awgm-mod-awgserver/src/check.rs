//! Проверки записи сервера без роутера (B9, B11): всё, что роутер мог бы отвергнуть или принять
//! молча неверно, отвергается до первой команды (B5). Тексты отказов ключей не содержат (B7).

use std::net::IpAddr;

use awgm_proto::asc::check_awg;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::{WireguardOut, described};

use crate::data::Server;
use crate::module::NAME;
use crate::occupied::bare;
use crate::subnet::{Occupied, free_of, is_host, server_net};

fn bad(field: &str, message: impl Into<String>) -> Fail {
    Fail::common(Code::InvalidBody, message).at_field(field)
}

/// Адрес для клиентов: IP или имя, без порта. Скобки вокруг IPv6 снимаются — их ставит `.conf`.
pub fn host(value: &str) -> Result<String, Fail> {
    let value = value.trim();
    let inner = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')).filter(|v| v.contains(':'));
    let value = inner.unwrap_or(value);
    if value.parse::<IpAddr>().is_ok() || is_name(value) {
        return Ok(value.to_owned());
    }
    Err(bad("endpointHost", format!("адрес для клиентов — IP или доменное имя без порта: {value:?}")))
}

/// Адрес для клиентов в записи; пустой — не задан.
pub fn stored_host(value: Option<String>) -> Result<Option<String>, Fail> {
    value.filter(|h| !h.trim().is_empty()).map(|h| host(&h)).transpose()
}

/// Последняя метка — буквы или punycode: из одних цифр она пропустила бы битый IPv4.
fn is_name(value: &str) -> bool {
    let label = |l: &str| l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') && !l.starts_with('-') && !l.ends_with('-') && !l.is_empty();
    let Some((head, tld)) = value.rsplit_once('.') else { return false };
    let punycode = tld.len() > 4 && tld[..4].eq_ignore_ascii_case("xn--");
    head.split('.').all(label) && label(tld) && (punycode || (tld.len() >= 2 && tld.bytes().all(|c| c.is_ascii_alphabetic())))
}

/// DNS — список IP в каноническом виде; уходит в `.conf` дословно, поэтому ничего иного.
pub fn ips(values: &[String]) -> Result<Vec<String>, Fail> {
    let ip = |v: &String| v.trim().parse::<IpAddr>().map(|a| a.to_string()).map_err(|_| bad("dns", format!("DNS — IP-адреса: {v:?}")));
    values.iter().filter(|v| !v.trim().is_empty()).map(ip).collect()
}

/// Запись сервера перед созданием или правкой. `servers` — все записи (своя не в счёт по id),
/// `occupied` — занятые сети роутера и записей без самого сервера.
pub fn server(s: &Server, servers: &[Server], occupied: &[Occupied]) -> Result<(), Fail> {
    if s.name.trim().is_empty() {
        return Err(bad("name", "имя сервера не задано"));
    }
    described(&s.name, &NAME.parse().expect("имя модуля"), &s.id).map_err(|e| bad("name", e))?;
    if !s.address.is_private() {
        return Err(bad("address", format!("адрес {} не из частных сетей 10/8, 172.16/12, 192.168/16", s.address)));
    }
    if !(16..=30).contains(&s.prefix) {
        return Err(bad("prefix", format!("префикс /{}: нужен /16…/30", s.prefix)));
    }
    let net = server_net(s.address, s.prefix);
    if !is_host(net, s.address) {
        return Err(bad("address", format!("{} — не адрес хоста в {net}", s.address)));
    }
    free_of(net, occupied).map_err(|e| e.at_field("address"))?;
    if s.port == 0 {
        return Err(bad("port", "порт: 1…65535"));
    }
    port(s, servers, &[], None)?;
    if !(1280..=1500).contains(&s.mtu) {
        return Err(bad("mtu", format!("MTU {}: нужно 1280…1500", s.mtu)));
    }
    if let Some(h) = &s.endpoint_host {
        host(h)?;
    }
    ips(&s.dns)?;
    check_awg(&s.asc).map_err(|e| bad("asc", e))
}

/// Порт не занят ни своим сервером, ни записью роутера, кроме `own` — интерфейса самого сервера. Роутер отвергает
/// порт любой записи WireGuard, и выключенной, и клиентской.
pub fn port(s: &Server, servers: &[Server], router: &[WireguardOut], own: Option<&str>) -> Result<(), Fail> {
    let refuse = |by: String| Err(Fail::common(Code::Conflict, format!("порт {} занят {by}", s.port)).at_field("port"));
    if let Some(other) = servers.iter().find(|o| o.id != s.id && o.port == s.port) {
        return refuse(format!("сервером «{}»", other.name));
    }
    match router.iter().find(|w| w.port == Some(s.port) && Some(w.id.as_str()) != own) {
        None => Ok(()),
        Some(w) => match bare(&w.description) {
            "" => refuse(format!("на роутере: {}", w.id)),
            name => refuse(format!("на роутере: «{name}» ({})", w.id)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{record, server as fixture};
    use crate::subnet::own_servers;

    fn refusal(change: impl FnOnce(&mut Server)) -> String {
        let mut s = record(fixture());
        change(&mut s);
        server(&s, &[], &[]).map_or_else(|e| format!("{} {}", e.0.as_u16(), e.1.message), |()| "ok".into())
    }

    // Мутации: любая из проверок `server` снята или предел сдвинут на единицу: красный.
    #[test]
    fn check_b9_limits() {
        assert_eq!(refusal(|_| ()), "ok");
        assert_eq!(refusal(|s| s.name = "  ".into()), "400 имя сервера не задано");
        assert!(refusal(|s| s.name = "я".repeat(130)).contains("длиннее 256"));
        assert!(refusal(|s| s.name = "a [awgm:x/y]".into()).contains("запрещены"));
        assert!(refusal(|s| s.address = [8, 8, 8, 8].into()).contains("частных"));
        assert!(refusal(|s| s.address = [10, 8, 0, 0].into()).contains("не адрес хоста"));
        assert!(refusal(|s| s.address = [10, 8, 0, 255].into()).contains("не адрес хоста"));
        for (prefix, ok) in [(15, false), (16, true), (30, true), (31, false)] {
            assert_eq!(refusal(|s| s.prefix = prefix) == "ok", ok, "/{prefix}");
        }
        assert!(refusal(|s| s.port = 0).contains("порт"));
        for (mtu, ok) in [(1279, false), (1280, true), (1500, true), (1501, false)] {
            assert_eq!(refusal(|s| s.mtu = mtu) == "ok", ok, "MTU {mtu}");
        }
        assert!(refusal(|s| s.endpoint_host = Some("vpn.example.org:51820".into())).contains("без порта"));
        assert!(refusal(|s| s.dns = vec!["1.1.1.1\nPostUp = id".into()]).contains("DNS"));
        assert!(refusal(|s| s.asc.h2 = "1".into()).contains("пересекаются"));
    }

    // B9, B44: пересечение и занятый порт называют первый сервер; свой id не мешает правке.
    // Мутации: `o.id != s.id` снято; подсети не проверяются: красный.
    #[test]
    fn check_b9_b44_second_server() {
        let first = record(fixture());
        let mut second = record(fixture());
        second.id = "s-00000002".parse().expect("id");
        second.name = "Дача".into();
        let servers = [first];
        let e = server(&second, &servers, &own_servers(&servers, Some(&second.id))).unwrap_err();
        assert_eq!(e.1.code, "awgserver.subnet_occupied");
        assert!(e.1.message.contains("сервер «Дом»"), "{}", e.1.message);
        second.address = [10, 9, 0, 1].into();
        let e = server(&second, &servers, &own_servers(&servers, Some(&second.id))).unwrap_err();
        assert_eq!((e.0.as_u16(), e.1.message.as_str()), (409, "порт 51820 занят сервером «Дом»"));
        assert!(server(&servers[0], &servers, &own_servers(&servers, Some(&servers[0].id))).is_ok());
    }

    // B7: в тексте отказа нет ни ключей, ни PSK, ни ключа защиты заголовков.
    // Мутация: значение ключа в текст отказа → красный.
    #[test]
    fn check_b7_refusals_carry_no_keys() {
        let text = refusal(|s| s.asc.header_protection_key = "HPK-SECRET".into());
        assert!(text.contains("HeaderProtectionKey"), "{text}");
        for secret in ["HPK-SECRET", "SERVER-PRIVATE", "PEER-PRIVATE", "PEER-PSK"] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    // B9, B15 (`servers_settings`): IPv6 без скобок, имя с punycode; хвост из цифр — не имя.
    // Мутации: скобки не снимаются; punycode отвергается; цифры приняты за имя: красный.
    #[test]
    fn check_b9_endpoint_host() {
        for (given, want) in [("[2001:db8::7]", "2001:db8::7"), (" vpn.example.org ", "vpn.example.org"), ("x.xn--p1ai", "x.xn--p1ai"), ("198.51.100.7", "198.51.100.7")] {
            assert_eq!(host(given).ok().as_deref(), Some(want), "{given}");
        }
        for wrong in ["", "host", "not a host", "1.2.3.999", "a..ru", "-a.ru", "[vpn.example.org]"] {
            assert!(host(wrong).is_err(), "{wrong}");
        }
        assert_eq!(ips(&[" 2001:DB8::1 ".into(), String::new()]).ok(), Some(vec!["2001:db8::1".to_owned()]));
    }
}
