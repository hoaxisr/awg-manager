//! Страж внутренних адресов: адрес, который ввёл человек, не должен вести в домашнюю сеть и на сам роутер.

use std::ffi::CStr;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use awgm_proto::net::{is_public, unwrap_v4};

/// Адрес из интернета и не свой. `own` — [`own_addrs`]: внешний адрес роутера тоже ведёт на него.
pub fn is_outside(ip: IpAddr, own: &[IpAddr]) -> bool {
    is_public(ip) && !own.iter().any(|o| unwrap_v4(*o) == unwrap_v4(ip))
}

/// Адреса всех интерфейсов роутера, и опущенных тоже: адрес у них остаётся.
pub fn own_addrs() -> io::Result<Vec<IpAddr>> {
    Ok(device_addrs()?.into_iter().map(|(_, ip)| ip).collect())
}

/// [`own_addrs`] с именем устройства, на котором стоит адрес.
pub fn device_addrs() -> io::Result<Vec<(String, IpAddr)>> {
    let mut list = std::ptr::null_mut();
    // SAFETY: `list` — место под указатель; при успехе там список, который ниже освобождается.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out = Vec::new();
    let mut cur = list;
    while !cur.is_null() {
        // SAFETY: `cur` — элемент ещё не освобождённого списка.
        let ifa = unsafe { &*cur };
        if !ifa.ifa_addr.is_null() {
            // SAFETY: непустой `ifa_addr` — sockaddr своего семейства, `ifa_name` — строка с нулём в конце.
            if let (Some(ip), label) = unsafe { (ip_of(ifa.ifa_addr), CStr::from_ptr(ifa.ifa_name)) } {
                // У добавочного IPv4-адреса здесь метка `br0:1`: в имени устройства двоеточия не бывает.
                out.push((label.to_string_lossy().split(':').next().unwrap_or_default().to_owned(), ip));
            }
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: список получен от `getifaddrs`, ссылок на него больше нет.
    unsafe { libc::freeifaddrs(list) };
    Ok(out)
}

/// Адрес из sockaddr; у прочих семейств его нет.
///
/// # Safety
/// `sa` указывает на sockaddr того семейства, что в нём названо, целиком.
unsafe fn ip_of(sa: *const libc::sockaddr) -> Option<IpAddr> {
    // SAFETY: обещано вызвавшим: у AF_INET это sockaddr_in, у AF_INET6 — sockaddr_in6.
    unsafe {
        match i32::from((*sa).sa_family) {
            libc::AF_INET => Some(Ipv4Addr::from(u32::from_be(sa.cast::<libc::sockaddr_in>().read_unaligned().sin_addr.s_addr)).into()),
            libc::AF_INET6 => Some(Ipv6Addr::from(sa.cast::<libc::sockaddr_in6>().read_unaligned().sin6_addr.s6_addr).into()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().expect(s)
    }

    // fetch.md B29. Диапазоны — из описания, края каждого. Мутации: не разворачивать NAT64 и 6to4 в
    // `unwrap_v4`; снять проверку своих адресов; сравнивать их без `unwrap_v4` → красный.
    #[test]
    fn guard_b29_refuses_internal_and_own() {
        for no in [
            "0.0.0.0", "0.255.255.255", "10.0.0.0", "10.255.255.255", "100.64.0.0", "100.127.255.255", "127.0.0.1", "127.255.255.255",
            "169.254.0.0", "169.254.255.255", "172.16.0.0", "172.31.255.255", "192.168.0.0", "192.168.255.255", "224.0.0.0",
            "239.255.255.255", "255.255.255.255", "::", "::1", "fc00::", "fdff:ffff::1", "fe80::", "febf::1", "ff00::", "ff02::1",
            "::ffff:127.0.0.1", "::ffff:192.168.1.1", "64:ff9b::10.0.0.1", "64:ff9b::7f00:1", "2002:c0a8:101::1", "2002:7f00:1::",
        ] {
            assert!(!is_outside(ip(no), &[]), "{no}");
        }
        for yes in [
            "1.0.0.0", "9.255.255.255", "11.0.0.0", "100.63.255.255", "100.128.0.0", "126.0.0.1", "128.0.0.1", "169.253.0.1", "169.255.0.1",
            "172.15.255.255", "172.32.0.0", "192.167.0.1", "192.169.0.1", "223.255.255.255", "2606:4700::1111", "fbff::1",
            "::ffff:1.1.1.1", "64:ff9b::1.1.1.1", "2002:101:101::1",
        ] {
            assert!(is_outside(ip(yes), &[]), "{yes}");
        }
        let own = [ip("93.184.216.34"), ip("2606:4700::1111")];
        for no in ["93.184.216.34", "::ffff:93.184.216.34", "64:ff9b::93.184.216.34", "2002:5db8:d822::1", "2606:4700::1111"] {
            assert!(!is_outside(ip(no), &own), "{no}");
        }
        assert!(is_outside(ip("93.184.216.35"), &own));
    }

    // Мутации: пропустить AF_INET; пропустить AF_INET6 → красный. IPv6 на машине теста может быть выключен,
    // поэтому его разбор — на готовом sockaddr.
    #[test]
    fn own_addrs_reads_this_machine() {
        assert!(device_addrs().unwrap().contains(&("lo".to_owned(), ip("127.0.0.1"))));
        let own = own_addrs().unwrap();
        assert!(own.contains(&ip("127.0.0.1")), "{own:?}");
        // SAFETY: нули — годное значение sockaddr_in6.
        let mut sin: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
        sin.sin6_family = libc::AF_INET6 as libc::sa_family_t;
        sin.sin6_addr.s6_addr = Ipv6Addr::LOCALHOST.octets();
        // SAFETY: семейство названо верно, `sin` жив до конца вызова.
        assert_eq!(unsafe { ip_of((&raw const sin).cast()) }, Some(ip("::1")));
    }
}
