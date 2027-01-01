//! Разбор `.conf` WireGuard/AmneziaWG (panel В2) — порт Go `config.Parse`. Чистая функция; в
//! тексте отказа — только имя поля: ни ключи, ни прочие значения из файла туда не попадают.

use std::net::{IpAddr, Ipv6Addr};

use super::record::{self, AwgInterface, AwgParams, AwgPeer};

const DEFAULT_MTU: u16 = 1280;
const DEFAULT_KEEPALIVE: &str = "25";

#[derive(Clone, Copy)]
enum Section {
    None,
    Interface,
    Peer,
}

/// Строки без `=`, незнакомые ключи и нечисла в числовых полях пропускаются, как в Go; значение,
/// которого поле записи не выражает, — отказ. Значения полей, которые проверки записи повторяют в
/// тексте отказа (ключи, адреса, endpoint), проверены здесь.
pub fn conf(text: &str) -> Result<(AwgInterface, AwgPeer), String> {
    let mut i = AwgInterface { private_key: String::new(), addresses: Vec::new(), mtu: 0, dns: Vec::new(), awg: AwgParams::default() };
    let mut p = AwgPeer {
        public_key: String::new(),
        preshared_key: None,
        endpoint: String::new(),
        allowed_ips: Vec::new(),
        persistent_keepalive: Some(DEFAULT_KEEPALIVE.to_owned()),
    };
    let (mut section, mut peers) = (Section::None, 0);
    // `#` — комментарий до конца строки, как у `awg setconf`; в значениях (и в тегах I1–I5) его нет.
    for line in text.trim_start_matches('\u{feff}').lines().map(|l| l.split('#').next().unwrap_or_default().trim()) {
        if line.eq_ignore_ascii_case("[interface]") {
            section = Section::Interface;
            continue;
        }
        if line.eq_ignore_ascii_case("[peer]") {
            peers += 1;
            if peers > 1 {
                return Err("несколько секций [Peer]: поддерживается один сервер (секция [Peer])".to_owned());
            }
            section = Section::Peer;
            continue;
        }
        // Чужая секция (`[instance]` у wg-obfuscator) закрывает прежнюю.
        if line.starts_with('[') {
            section = Section::None;
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        match section {
            Section::Interface => interface_field(&mut i, &k, v)?,
            Section::Peer => peer_field(&mut p, &k, v)?,
            Section::None => {}
        }
    }
    if i.private_key.is_empty() {
        return Err("нет PrivateKey в [Interface]".to_owned());
    }
    if i.addresses.is_empty() {
        return Err("нет Address в [Interface]".to_owned());
    }
    if p.public_key.is_empty() {
        return Err("нет PublicKey в [Peer]".to_owned());
    }
    if p.endpoint.is_empty() {
        return Err("нет Endpoint в [Peer]".to_owned());
    }
    // Небракетированный IPv6 с портом (выгрузки некоторых провайдеров).
    if let Some((h, port)) = p.endpoint.rsplit_once(':')
        && h.parse::<Ipv6Addr>().is_ok()
    {
        p.endpoint = format!("[{h}]:{port}");
    }
    if !record::is_endpoint(&p.endpoint) {
        return Err("Endpoint: нужен host:port".to_owned());
    }
    if i.mtu == 0 {
        i.mtu = DEFAULT_MTU;
    }
    if p.allowed_ips.is_empty() {
        p.allowed_ips = vec!["0.0.0.0/0".to_owned(), "::/0".to_owned()];
    }
    Ok((i, p))
}

fn interface_field(i: &mut AwgInterface, k: &str, v: &str) -> Result<(), String> {
    let a = &mut i.awg;
    // `awg showconf` печатает «0» у незаданного параметра 3.0.
    let range = || if v == "0" { String::new() } else { v.to_owned() };
    // «off» и «0» — не задано (его `showconf` печатает всегда).
    let flag = || ["on", "true", "yes"].iter().any(|y| v.eq_ignore_ascii_case(y)) || v.parse::<u32>().is_ok_and(|n| n != 0);
    match k {
        "privatekey" => i.private_key = key("PrivateKey", v)?,
        "address" => i.addresses.extend(prefixes("Address", v)?),
        // Не-IP — поисковый домен wg-quick: записи его хранить негде.
        "dns" => i.dns.extend(list(v).filter_map(|s| s.parse::<IpAddr>().ok())),
        "mtu" => number("MTU", v, &mut i.mtu)?,
        "jc" => number("Jc", v, &mut a.jc)?,
        "jmin" => number("Jmin", v, &mut a.jmin)?,
        "jmax" => number("Jmax", v, &mut a.jmax)?,
        "s1" => number("S1", v, &mut a.s1)?,
        "s2" => number("S2", v, &mut a.s2)?,
        "s3" => number("S3", v, &mut a.s3)?,
        "s4" => number("S4", v, &mut a.s4)?,
        "h1" => a.h1 = v.to_owned(),
        "h2" => a.h2 = v.to_owned(),
        "h3" => a.h3 = v.to_owned(),
        "h4" => a.h4 = v.to_owned(),
        "i1" => a.i1 = v.to_owned(),
        "i2" => a.i2 = v.to_owned(),
        "i3" => a.i3 = v.to_owned(),
        "i4" => a.i4 = v.to_owned(),
        "i5" => a.i5 = v.to_owned(),
        "headerprotectionkey" => a.header_protection_key = v.to_owned(),
        "contentpaddingaddition" => a.content_padding_addition = range(),
        "rekeyaftertime" => a.rekey_after_time = range(),
        "rekeytimeout" => a.rekey_timeout = range(),
        "rejectaftertime" => a.reject_after_time = range(),
        "keepalivetimeout" => a.keepalive_timeout = range(),
        "maxhandshakeattempts" => a.max_handshake_attempts = range(),
        "randomtrailers" => a.random_trailers = flag(),
        "disablecookies" => a.disable_cookies = flag(),
        _ => {}
    }
    Ok(())
}

fn peer_field(p: &mut AwgPeer, k: &str, v: &str) -> Result<(), String> {
    match k {
        "publickey" => p.public_key = key("PublicKey", v)?,
        // Пустая строка — ключа нет.
        "presharedkey" if v.is_empty() => p.preshared_key = None,
        "presharedkey" => p.preshared_key = Some(key("PresharedKey", v)?),
        "endpoint" => p.endpoint = v.to_owned(),
        "allowedips" => p.allowed_ips.extend(prefixes("AllowedIPs", v)?),
        // Негодное значение пропускается — остаётся прежнее, как в Go.
        "persistentkeepalive" => {
            let secs = |s: &str| s.trim().parse::<u16>().ok();
            match v.split_once('-') {
                None => {
                    if let Some(n) = secs(v) {
                        // Ноль — 25, как в 2.x: за NAT туннель без keepalive замолкает.
                        p.persistent_keepalive = Some(if n == 0 { DEFAULT_KEEPALIVE.to_owned() } else { n.to_string() });
                    }
                }
                Some((a, b)) => {
                    if let (Some(a), Some(b)) = (secs(a), secs(b))
                        && 0 < a
                        && a <= b
                    {
                        p.persistent_keepalive = Some(format!("{a}-{b}"));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Пустая строка остаётся пустой — потом это «нет поля».
fn key(name: &str, v: &str) -> Result<String, String> {
    if v.is_empty() || awgm_proto::keys::is_key(v) {
        Ok(v.to_owned())
    } else {
        Err(format!("{name}: не ключ WireGuard (base64 от 32 байт)"))
    }
}

fn list(v: &str) -> impl Iterator<Item = &str> {
    v.split(',').map(str::trim).filter(|s| !s.is_empty())
}

/// Адрес без длины префикса — один узел, как у wg-quick.
fn prefixes(name: &str, v: &str) -> Result<Vec<String>, String> {
    list(v)
        .map(|s| {
            let s = match s.parse::<IpAddr>() {
                Ok(IpAddr::V4(_)) => format!("{s}/32"),
                Ok(IpAddr::V6(_)) => format!("{s}/128"),
                Err(_) => s.to_owned(),
            };
            record::is_prefix(&s).then_some(s).ok_or_else(|| format!("{name}: нужен адрес или сеть адрес/префикс"))
        })
        .collect()
}

fn number<T: TryFrom<i64>>(name: &str, v: &str, to: &mut T) -> Result<(), String> {
    if let Ok(n) = v.parse::<i64>() {
        *to = n.try_into().map_err(|_| format!("{name}: число вне допустимых значений"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CoreData;
    use crate::tunnel::record::{self, AwgParams, Tunnel, TunnelCreate, TunnelId};

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const PSK: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";
    const HPK: &str = "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=";

    /// Наименьший годный файл; `i` и `p` — добавки к секциям.
    fn file(i: &str, p: &str) -> String {
        format!(
            "[Interface]\nPrivateKey = {PRIV}\nAddress = 10.0.0.2/32\n{i}\n[Peer]\nPublicKey = {KEY}\nEndpoint = vpn.example.com:51820\n{p}\n"
        )
    }

    fn ok(text: &str) -> (AwgInterface, AwgPeer) {
        conf(text).unwrap()
    }

    fn awg(lines: &str) -> AwgParams {
        ok(&file(lines, "")).0.awg
    }

    /// Разобранное — запись, какой её создаст ядро.
    fn record_of(text: &str) -> Tunnel {
        let (interface, peer) = ok(text);
        let c = TunnelCreate { interface, peer, ..record::sample("t") };
        let id: TunnelId = "t-aaaaaa".parse().unwrap();
        let mut d = CoreData::default();
        record::create(&mut d, id.clone(), c, None, 1).unwrap();
        d.tunnels.get(&id).unwrap().clone()
    }

    #[test]
    fn parse_basic_and_defaults() {
        let (i, p) = ok(&file("MTU = 1400\nDNS = 1.1.1.1, 1.0.0.1", &format!("AllowedIPs = 10.0.0.0/24, 192.168.1.0/24\nPersistentKeepalive = 30\nPresharedKey = {PSK}")));
        assert_eq!((i.private_key.as_str(), i.addresses.as_slice(), i.mtu), (PRIV, &["10.0.0.2/32".to_owned()][..], 1400));
        assert_eq!(i.dns, ["1.1.1.1".parse::<std::net::IpAddr>().unwrap(), "1.0.0.1".parse().unwrap()]);
        assert_eq!((p.public_key.as_str(), p.preshared_key.as_deref(), p.endpoint.as_str()), (KEY, Some(PSK), "vpn.example.com:51820"));
        assert_eq!(p.allowed_ips, ["10.0.0.0/24", "192.168.1.0/24"]);
        assert_eq!(p.persistent_keepalive.as_deref(), Some("30"));
        let (i, p) = ok(&file("", ""));
        assert_eq!((i.mtu, i.dns.len(), i.awg, p.preshared_key), (1280, 0, AwgParams::default(), None));
        assert_eq!(p.allowed_ips, ["0.0.0.0/0", "::/0"]);
        assert_eq!(p.persistent_keepalive.as_deref(), Some("25"));
    }

    // Комментарии, пустые строки, регистр секций и ключей, строки до секций, CRLF, значения с `=`.
    #[test]
    fn parse_syntax_leniency() {
        let text = format!(
            "# c\nSomeKey = 1\n[INTERFACE]\n# c\nPRIVATEKEY = {PRIV}\nADDRESS = 10.0.0.1/24, fd00::2\nmtu = abc\n\n[PEER]\nPUBLICKEY = {KEY}\nENDPOINT = server:51820\nallowedips = 10.0.0.1\n"
        )
        .replace('\n', "\r\n");
        let (i, p) = ok(&text);
        assert_eq!(i.addresses, ["10.0.0.1/24", "fd00::2/128"]);
        assert_eq!((i.mtu, i.private_key.as_str()), (1280, PRIV));
        assert_eq!(p.allowed_ips, ["10.0.0.1/32"]);
    }

    #[test]
    fn parse_awg_versions() {
        let a = awg("Jc = 4\nJmin = 50\nJmax = 1000\nS1 = 56\nS2 = 78\nS3 = 47\nS4 = 19\nH1 = 100-200\nH2 = 789012\nH3 = 345678\nH4 = 901234\nI1 = <b 0x0844>\nI2 =\nI3 = <r 4>\nI4 = <t>\nI5 = <c>");
        assert_eq!((a.jc, a.jmin, a.jmax, a.s1, a.s2, a.s3, a.s4), (4, 50, 1000, 56, 78, 47, 19));
        assert_eq!([&a.h1, &a.h2, &a.h3, &a.h4], ["100-200", "789012", "345678", "901234"]);
        assert_eq!([&a.i1, &a.i2, &a.i3, &a.i4, &a.i5], ["<b 0x0844>", "", "<r 4>", "<t>", "<c>"]);
        let a = awg(&format!("HeaderProtectionKey = {HPK}\nContentPaddingAddition = 16\nRekeyAfterTime = 120-150\nRekeyTimeout = 5\nRejectAfterTime = 180\nKeepaliveTimeout = 25\nMaxHandshakeAttempts = 7"));
        assert_eq!(a.header_protection_key, HPK);
        assert_eq!(
            [&a.content_padding_addition, &a.rekey_after_time, &a.rekey_timeout, &a.reject_after_time, &a.keepalive_timeout, &a.max_handshake_attempts],
            ["16", "120-150", "5", "180", "25", "7"]
        );
    }

    // `awg showconf` печатает «0» и «off» у незаданного.
    #[test]
    fn parse_ignores_zero_awg3_ranges() {
        let zero = "ContentPaddingAddition = 0\nRekeyAfterTime = 0\nRekeyTimeout = 0\nRejectAfterTime = 0\nKeepaliveTimeout = 0\nMaxHandshakeAttempts = 0";
        assert_eq!(awg(zero), AwgParams::default());
        assert_eq!(awg("ContentPaddingAddition = 0-80").content_padding_addition, "0-80");
    }

    #[test]
    fn parse_awg31_flags() {
        for v in ["on", "On", "1", "true", "TRUE", "yes"] {
            let a = awg(&format!("RandomTrailers = {v}"));
            assert!(a.random_trailers && !a.disable_cookies, "{v}");
        }
        for v in ["off", "false", "no", "0", "maybe", ""] {
            assert!(!awg(&format!("RandomTrailers = {v}")).random_trailers, "{v}");
        }
        assert!(awg("DisableCookies = on").disable_cookies);
    }

    // Комментарий в конце строки отрезается, как у `awg setconf` и wg-quick.
    #[test]
    fn parse_trailing_comments() {
        let text = format!(
            "[Interface] # c\nPrivateKey = {PRIV} # мой\nAddress = 10.0.0.2/32 # дом\nMTU = 1420 # x\nI1 = <b 0x01> # c\n[Peer] # c\nPublicKey = {KEY}\nEndpoint = host:51820 # NL\n"
        );
        let (i, p) = ok(&text);
        assert_eq!((i.addresses.as_slice(), i.mtu, i.awg.i1.as_str()), (&["10.0.0.2/32".to_owned()][..], 1420, "<b 0x01>"));
        assert_eq!(p.endpoint, "host:51820");
    }

    #[test]
    fn parse_address_and_dns_lines_add_up() {
        let (i, _) = ok(&file("Address = fd00::2\nDNS = 1.1.1.1\nDNS = 1.0.0.1", ""));
        assert_eq!(i.addresses, ["10.0.0.2/32", "fd00::2/128"]);
        assert_eq!(i.dns.len(), 2);
    }

    // Не-IP в `DNS` у wg-quick — поисковый домен: записи его хранить негде.
    #[test]
    fn parse_skips_search_domains_in_dns() {
        let (i, _) = ok(&file("DNS = 1.1.1.1, home.lan", ""));
        assert_eq!(i.dns, ["1.1.1.1".parse::<std::net::IpAddr>().unwrap()]);
    }

    #[test]
    fn parse_skips_bom() {
        ok(&format!("\u{feff}{}", file("", "")));
    }

    // Секция `[instance]` (wg-obfuscator) — не поля пира.
    #[test]
    fn parse_foreign_section_closes_peer() {
        let (_, p) = ok(&file("", "[instance]\nEndpoint = 192.0.2.99:1"));
        assert_eq!(p.endpoint, "vpn.example.com:51820");
    }

    #[test]
    fn parse_keepalive_forms() {
        let ka = |v: &str| ok(&file("", &format!("PersistentKeepalive = {v}"))).1.persistent_keepalive;
        assert_eq!(ka("22-30").as_deref(), Some("22-30"));
        assert_eq!(ka("22 - 30").as_deref(), Some("22-30"));
        assert_eq!(ka("015").as_deref(), Some("15"));
        // Выключенного keepalive из `.conf` нет (как в 2.x): «0» — 25, и после прежней строки.
        assert_eq!(ka("0").as_deref(), Some("25"));
        assert_eq!(ka("30\nPersistentKeepalive = 0").as_deref(), Some("25"));
        for bad in ["off", "30-20", "70000", "0-80"] {
            assert_eq!(ka(bad).as_deref(), Some("25"), "{bad}");
        }
    }

    // Небракетированный IPv6 с портом — как в выгрузках некоторых провайдеров.
    #[test]
    fn parse_endpoint_forms() {
        let e = |v: &str| conf(&file("", "").replace("vpn.example.com:51820", v)).map(|(_, p)| p.endpoint);
        assert_eq!(e("fd00::1:51820").unwrap(), "[fd00::1]:51820");
        assert_eq!(e("[fd00::1]:51820").unwrap(), "[fd00::1]:51820");
        assert_eq!(e("192.0.2.1:1").unwrap(), "192.0.2.1:1");
        assert_eq!(e("my_host.example.com:51820").unwrap(), "my_host.example.com:51820");
        for bad in ["host", "host:0", "host:abc", "fd00::1"] {
            assert!(e(bad).unwrap_err().starts_with("Endpoint"), "{bad}");
        }
    }

    #[test]
    fn parse_refuses_missing_and_second_peer() {
        for field in ["PrivateKey", "Address", "PublicKey", "Endpoint"] {
            let text: String = file("", "").lines().filter(|l| !l.starts_with(field)).map(|l| format!("{l}\n")).collect();
            let e = conf(&text).unwrap_err();
            assert!(e.contains(field) && e.contains("нет"), "{field}: {e}");
        }
        assert!(conf("").unwrap_err().contains("PrivateKey"));
        let two = file("", &format!("[Peer]\nPublicKey = {KEY}\nEndpoint = b:1"));
        assert!(conf(&two).unwrap_err().contains("[Peer]"));
    }

    // Значения, которых поля записи не выражают.
    #[test]
    fn parse_refuses_by_field_name() {
        for (line, field) in [
            ("Jc = -1", "Jc"),
            ("Jmin = 5000000000", "Jmin"),
            ("MTU = 70000", "MTU"),
            ("Address = 10.0.0.2/40", "Address"),
        ] {
            let e = conf(&file(line, "")).unwrap_err();
            assert!(e.starts_with(field), "{line}: {e}");
        }
        assert!(conf(&file("", "AllowedIPs = lan")).unwrap_err().starts_with("AllowedIPs"));
    }

    // Ключ не на своём месте или битый: ни одна строка ключа из входа в отказ не попадает.
    #[test]
    fn parse_error_carries_no_key() {
        let good = file("", &format!("PresharedKey = {PSK}"));
        let short = |k: &str| k[..40].to_owned();
        for (from, to, field) in [
            (PRIV, short(PRIV), "PrivateKey"),
            (KEY, short(KEY), "PublicKey"),
            (PSK, short(PSK), "PresharedKey"),
            ("10.0.0.2/32", PRIV.to_owned(), "Address"),
            ("vpn.example.com:51820", PSK.to_owned(), "Endpoint"),
            ("10.0.0.2/32", format!("10.0.0.2/32\nJc = -1\nI1 = {PRIV}"), "Jc"),
        ] {
            let e = conf(&good.replace(from, &to)).unwrap_err();
            assert!(e.starts_with(field), "{field}: {e}");
            for k in [PRIV, KEY, PSK] {
                assert!(!e.contains(&k[..20]), "{field}: {e}");
            }
        }
    }

    // Разобранное годится записи и доходит до `awg setconf` теми же значениями.
    #[test]
    fn roundtrip_parse_then_generate() {
        let t = record_of(&file(
            "Jc = 5\nJmin = 10\nJmax = 50\nS1 = 63\nS2 = 138\nS3 = 47\nS4 = 19\nH1 = 1635672874-1803270462\nH2 = 2068218376-2096535092\nH3 = 2136583098-2139864411\nH4 = 2145353296-2146095616\nI1 = <b 0x0844>\nI2 =",
            &format!("PresharedKey = {PSK}\nPersistentKeepalive = 25"),
        ));
        let out = crate::tunnel::conf::setconf(&t, Some("203.0.113.1:31582".parse().unwrap()));
        for line in [PRIV, KEY, PSK, "I1 = <b 0x0844>", "H1 = 1635672874-1803270462", "H4 = 2145353296-2146095616", "S3 = 47", "S4 = 19", "Jc = 5", "Jmax = 50", "AllowedIPs = 0.0.0.0/0, ::/0", "Endpoint = 203.0.113.1:31582", "PersistentKeepalive = 25"] {
            assert!(out.contains(line), "{line}: {out}");
        }
        for absent in ["I2 =", "Address", "MTU"] {
            assert!(!out.contains(absent), "{absent}: {out}");
        }
    }

    // .conf подписки Amnezia Premium: ключ подписки в заголовке — комментарий.
    #[test]
    fn parse_accepts_amnezia_premium_header() {
        ok(&format!("# Generated on: 2026-09-11\n# VPN Key: vpn://AAAA\n{}", file("", "")));
    }
}
