//! `AllowedIPs` клиента (B42): то, что он ведёт к нам. «Весь трафик» — пустой список.
#![cfg_attr(not(test), expect(dead_code, reason = "потребитель — М4"))]

use std::net::{IpAddr, Ipv4Addr};

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::net::Net;

use crate::subnet::cidr;

/// Адреса, которыми движки подменяют сайты из правил: в «только домашнюю сеть» входит всегда,
/// работает движок или нет — файл клиента от движка не зависит.
const ENGINE_POOL: Net = Net { address: IpAddr::V4(Ipv4Addr::new(198, 18, 0, 0)), prefix: 15 };

pub struct Presets {
    pub home_only: Vec<String>,
    pub all_but_home: Vec<String>,
}

/// `dns` — резолверы, которые пропишет `.conf`: попавший в вычтенное остаётся `/32`, иначе
/// клиент без DNS.
pub fn presets(server: Net, segments: &[Net], dns: &[Ipv4Addr]) -> Presets {
    let mut home: Vec<Net> = Vec::new();
    for net in std::iter::once(&server).chain(segments) {
        if !home.contains(net) {
            home.push(*net);
        }
    }
    let mut all_but_home = Vec::new();
    exclude(Net { address: IpAddr::V4(Ipv4Addr::UNSPECIFIED), prefix: 0 }, &home, &mut all_but_home);
    let inside = |a: &Ipv4Addr| home.iter().any(|h| h.contains(&Net::host((*a).into())));
    for a in dns.iter().filter(|a| inside(a)) {
        let host = Net::host((*a).into());
        if !all_but_home.contains(&host) {
            all_but_home.push(host);
        }
    }
    let text = |nets: &[Net]| nets.iter().map(Net::to_string).collect::<Vec<_>>();
    let mut home_only = text(&home);
    home_only.push(ENGINE_POOL.to_string());
    let mut all_but_home = text(&all_but_home);
    all_but_home.push("::/0".to_owned());
    Presets { home_only, all_but_home }
}

/// Минимальное покрытие IPv4-сети `base` без `minus`, по возрастанию.
fn exclude(base: Net, minus: &[Net], out: &mut Vec<Net>) {
    if minus.iter().any(|m| m.contains(&base)) {
        return;
    }
    if !minus.iter().any(|m| m.overlaps(&base)) {
        out.push(base);
        return;
    }
    // Здесь `base` шире вычитаемой, то есть не /32: делится пополам.
    let IpAddr::V4(first) = base.address else { return };
    let prefix = base.prefix + 1;
    let second = Ipv4Addr::from(u32::from(first) | 1 << (32 - u32::from(prefix)));
    exclude(Net { prefix, ..base }, minus, out);
    exclude(Net { address: second.into(), prefix }, minus, out);
}

/// Свой список клиента: CIDR обоих семейств, в `.conf` уходит только разобранное. Пересечения
/// допустимы — WireGuard берёт самый длинный префикс.
pub fn allowed(list: &[String]) -> Result<Vec<String>, Fail> {
    let net = |t: &str| cidr(t).map(|n| n.to_string()).ok_or_else(|| Fail::common(Code::InvalidBody, format!("AllowedIPs клиента — CIDR: {t:?}")));
    list.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).map(net).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(s: &str) -> Net {
        Net::parse(s).expect("сеть")
    }

    // `TestBuildPresets`. Мутации: пул не добавляется или попал в вычитаемое; дубли остаются; DNS
    // вне вычтенного тоже /32; `::/0` пропал: красный.
    #[test]
    fn presets_b42_home_and_all_but_home() {
        let dns: Vec<Ipv4Addr> = ["192.168.1.1", "192.168.1.1", "8.8.8.8"].iter().map(|a| a.parse().expect("адрес")).collect();
        let p = presets(net("10.9.0.0/24"), &[net("192.168.1.0/24"), net("192.168.1.0/24")], &dns);
        assert_eq!(p.home_only, ["10.9.0.0/24", "192.168.1.0/24", "198.18.0.0/15"]);
        let rest = &p.all_but_home;
        assert_eq!(rest.last().map(String::as_str), Some("::/0"));
        assert_eq!(rest.iter().filter(|n| *n == "192.168.1.1/32").count(), 1, "{rest:?}");
        assert!(!rest.iter().any(|n| n == "8.8.8.8/32" || n == "10.9.0.0/24"), "{rest:?}");
        assert!(rest.iter().any(|n| net(n).contains(&net("198.18.0.1/32"))), "{rest:?}");
    }

    // `TestExclude_*`. Мутации: ранний выход снят; половины перепутаны; вторая половина с тем же
    // битом: красный.
    #[test]
    fn presets_b42_exclude_covers_the_rest_once() {
        let run = |minus: &[&str]| {
            let mut out = Vec::new();
            exclude(net("0.0.0.0/0"), &minus.iter().map(|m| net(m)).collect::<Vec<_>>(), &mut out);
            out
        };
        let text: Vec<String> = run(&["10.0.0.0/8"]).iter().map(Net::to_string).collect();
        assert_eq!(text, ["0.0.0.0/5", "8.0.0.0/7", "11.0.0.0/8", "12.0.0.0/6", "16.0.0.0/4", "32.0.0.0/3", "64.0.0.0/2", "128.0.0.0/1"]);
        assert!(run(&["0.0.0.0/0"]).is_empty());
        // Свойство: вместе с вычтенным — каждый адрес ровно один раз.
        let minus = ["10.9.0.0/24", "10.9.0.128/25", "192.168.1.0/24", "172.16.0.0/12"];
        let got = run(&minus);
        let size = |n: &Net| 1u64 << (32 - n.prefix);
        let union = size(&net("10.9.0.0/24")) + size(&net("192.168.1.0/24")) + size(&net("172.16.0.0/12"));
        assert_eq!(got.iter().map(size).sum::<u64>() + union, 1 << 32);
        for (i, a) in got.iter().enumerate() {
            assert!(got[i + 1..].iter().all(|b| !a.overlaps(b)), "{a}");
            assert!(minus.iter().all(|m| !a.overlaps(&net(m))), "{a}");
        }
    }

    // Случаи `TestValidateClientAllowedIPs`. Мутации: хост без префикса принят; биты узла
    // остаются; мусор проходит строкой: красный.
    #[test]
    fn presets_b42_own_list() {
        let list = |l: &[&str]| allowed(&l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()).ok();
        assert_eq!(list(&[" 10.0.0.5/24 ", "fd00::1/64", "", "10.0.0.0/8"]), Some(vec!["10.0.0.0/24".into(), "fd00::/64".into(), "10.0.0.0/8".into()]));
        for bad in ["10.0.0.1", "host", "10.0.0.0/33", "PostUp = rm -rf /"] {
            assert_eq!(list(&["10.0.0.0/24", bad]), None, "{bad}");
        }
    }
}
