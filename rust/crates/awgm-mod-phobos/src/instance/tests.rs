use serde_json::{Value, json};

use super::*;

/// Пример описания формата ссылок автора, §2.2.2.
pub(crate) const AUTHOR: &str = "[Interface]
PrivateKey = MBrnZoTdyT/LR4XpB7tElSxyVTQdXFw0tvVJOMSL/GI=
Address = 10.8.0.4/32, fdcc:ad94:bacf:61a4::cafe:4/128
MTU = 1420
DNS = 8.8.8.8, 2001:4860:4860::8888

[Peer]
PublicKey = g/G4y2XkTY5mPLMYYXXCarvyxUSHUzM1vpIYRHwwFT4=
PresharedKey = l5TFWM3tIR0Dk87uPEnVkqql4LmkcPoeWmOKZKfyefY=
AllowedIPs = 0.0.0.0/0, ::/0
PersistentKeepalive = 0
Endpoint = 127.0.0.1:13255

[instance]
source-if = 127.0.0.1
source-lport = 13255
target = 130.49.185.136:51824
key = XR0NEf8MhGAGcCpc
masking = STUN
verbose = INFO
idle-timeout = 300
max-dummy = 45
";

/// Текст с одной заменённой или добавленной строкой `[instance]`.
fn with(key: &str, value: &str) -> String {
    let kept: Vec<&str> = AUTHOR.lines().filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key)).collect();
    format!("{}\n{key} = {value}\n", kept.join("\n"))
}

fn params(text: &str) -> Value {
    serde_json::to_value(parse(text).ok().unwrap().params).unwrap()
}

/// `details.field` отказа и его код; `None` — текст принят.
fn refused(text: &str) -> Option<(String, String)> {
    let e = parse(text).err()?;
    let field = e.1.details.as_ref().map_or(String::new(), |d| d["field"].as_str().unwrap().to_owned());
    Some((e.1.code.clone(), field))
}

fn config(field: &str) -> Option<(String, String)> {
    Some(("phobos.config_invalid".into(), field.into()))
}

// B12. Мутации: поле не читается или читается чужим ключом; `source-lport` не берётся → красный.
#[test]
fn phobos_b12_author_example_gives_the_same_fields() {
    let p = parse(AUTHOR).ok().unwrap();
    assert_eq!(p.relay_port, Some(13255));
    assert_eq!(p.ignored, Vec::<String>::new());
    assert_eq!(serde_json::to_value(&p.params).unwrap(), json!({"key": "XR0NEf8MhGAGcCpc", "masking": "STUN", "idleTimeout": 300, "maxDummy": 45}));
}

// B13. Мутации: не проверять размер; пропускать управляющие; отвергать CRLF или табуляцию → красный.
#[test]
fn phobos_b13_size_and_control_characters() {
    let long = format!("{AUTHOR}# {}\n", "x".repeat(TEXT_MAX));
    assert_eq!(refused(&long), config("text"));
    let just = format!("{AUTHOR}# {}", "x".repeat(TEXT_MAX - AUTHOR.len() - 2));
    assert_eq!(just.len(), TEXT_MAX);
    assert_eq!(refused(&just), None);
    for bad in ['\0', '\u{1}', '\r', '\u{7f}', '\u{9b}'] {
        assert_eq!(refused(&format!("{AUTHOR}#a{bad}b\n")), config("text"), "{bad:?}");
    }
    assert_eq!(refused(&AUTHOR.replace('\n', "\r\n")), None);
    assert_eq!(refused(&AUTHOR.replace(" = ", "\t=\t")), None);
}

// B16. Мутации: не отвергать `[socks5]` или `mode = socks5`; `wg` — отказ → красный.
#[test]
fn phobos_b16_socks5_and_modes() {
    let socks = Some(("phobos.socks5_unsupported".into(), String::new()));
    assert_eq!(refused("[instance]\nmode = socks5\ntarget = h.example:1\nkey = k\n"), socks);
    assert_eq!(refused(&format!("{AUTHOR}[socks5]\nlogin = a\n")), socks);
    assert_eq!(refused(&with("mode", "SOCKS5")), socks);
    for good in ["wireguard", "WG", "Wireguard"] {
        assert_eq!(refused(&with("mode", good)), None, "{good}");
    }
    assert_eq!(refused(&with("mode", "udp")), config("mode"));
}

// B17. Мутации: не считать секции; считать `[socks5]` прочей → красный.
#[test]
fn phobos_b17_exactly_one_of_each_section() {
    for (name, header) in [("Interface", "[Interface]"), ("Peer", "[Peer]"), ("instance", "[instance]")] {
        assert_eq!(refused(&AUTHOR.replacen(header, "[x]", 1)), config(name), "без {header}");
        assert_eq!(refused(&format!("{AUTHOR}{header}\n")), config(name), "две {header}");
        assert_eq!(refused(&format!("{AUTHOR}{header} # второй раз\n")), config(name), "с комментарием {header}");
    }
    // Прочая секция пропускается вместе со своими строками.
    let other = format!("[Extra]\nkey = другой\n{AUTHOR}");
    assert_eq!(params(&other)["key"], "XR0NEf8MhGAGcCpc");
    assert!(!parse(&other).ok().unwrap().conf.contains("другой"));
}

// B18. Мутации: срезать `#` внутри значения; делить по последнему `=`; предел 256 → красный.
#[test]
fn phobos_b18_hash_and_equals_belong_to_the_key() {
    for key in ["#начало", "a#b", "a=b==", "a # b"] {
        assert_eq!(params(&with("key", key))["key"], key, "{key}");
    }
    assert_eq!(params(&with("key", &"k".repeat(255)))["key"].as_str().unwrap().len(), 255);
    assert_eq!(refused(&with("key", &"k".repeat(256))), config("key"));
    assert_eq!(refused(&with("key", "")), config("key"));
    assert_eq!(refused(&AUTHOR.replace("key = XR0NEf8MhGAGcCpc", "# key = x")), config("key"));
    // Значение с переводом строки и пробелами по краям отвергает и отдельная проверка (для правки, B55).
    assert_eq!(crate::params::key("a\nb"), None);
    assert_eq!(crate::params::key(" a"), None);
}

// B19. Мутации: пропускать loopback, IPv6, multicast или `localhost`; порт 0 → красный.
#[test]
fn phobos_b19_target_host_and_port() {
    for good in ["203.0.113.7:1", "vpn.example.com:65535", "10.0.0.2:51824", "my-host:80"] {
        assert_eq!(refused(&with("target", good)), None, "{good}");
        assert!(parse(&with("target", good)).ok().unwrap().conf.contains(&format!("Endpoint = {good}\n")));
    }
    for bad in [
        "203.0.113.7", "203.0.113.7:0", "203.0.113.7:65536", "203.0.113.7:+1", "[2001:db8::1]:51824", "2001:db8::1:51824",
        "localhost:1", "LocalHost:1", "0.0.0.0:1", "127.0.0.1:1", "169.254.1.1:1", "224.0.0.1:1", "239.1.1.1:1", "255.255.255.255:1",
        "host_x:1", "-a.example:1", "999.1.1.1:1", ":1", "a b:1",
    ] {
        assert_eq!(refused(&with("target", bad)), config("target"), "{bad}");
    }
    assert_eq!(refused(&AUTHOR.replace("target = 130.49.185.136:51824", "")), config("target"));
}

// B20. Мутации: регистр важен; принять `TLS`; без строки — `AUTO` вместо «не задано» → красный.
#[test]
fn phobos_b20_masking_values() {
    for (given, want) in [("stun", "STUN"), ("Media", "MEDIA"), ("AUTO", "AUTO"), ("none", "NONE")] {
        assert_eq!(params(&with("masking", given))["masking"], want);
    }
    for bad in ["TLS", "", "stun # x"] {
        assert_eq!(refused(&with("masking", bad)), config("masking"), "{bad:?}");
    }
    assert_eq!(params(&AUTHOR.replace("masking = STUN\n", "")).get("masking"), None);
}

// B21. Мутации: другой предел; вместо отказа — умолчание; hex у обычного поля → красный.
#[test]
fn phobos_b21_numbers_and_their_limits() {
    let table = [
        ("source-lport", 1024u32, 65535u32),
        ("idle-timeout", 1, 2147483),
        ("in-timeout", 0, 2147483),
        ("max-dummy", 0, 1024),
        ("media-pt", 0, 127),
        ("media-clock", 0, 1000),
        ("obfuscate-bytes", 0, 1500),
        ("media-ssrc", 0, u32::MAX),
    ];
    for (name, min, max) in table {
        for good in [min, max] {
            assert_eq!(refused(&with(name, &good.to_string())), None, "{name} {good}");
        }
        for bad in [min.checked_sub(1).map(|n| n.to_string()), max.checked_add(1).map(|n| n.to_string())].into_iter().flatten() {
            assert_eq!(refused(&with(name, &bad)), config(name), "{name} {bad}");
        }
        for bad in ["x", "-1", "+1", "", "1.5", "99999999999"] {
            assert_eq!(refused(&with(name, bad)), config(name), "{name} {bad:?}");
        }
    }
    // B21, `in-timeout`: 0 — выключено, иначе больше интервала повтора рукопожатия (5 с).
    // Мутации: принять 1…5; отвергнуть и 6; отвергнуть 0 → красный.
    for bad in ["1", "5"] {
        assert_eq!(refused(&with("in-timeout", bad)), config("in-timeout"), "{bad}");
    }
    assert_eq!(refused(&with("in-timeout", "6")), None);
    assert_eq!(params(&with("media-ssrc", "0x1A"))["mediaSsrc"], 26);
    assert_eq!(refused(&with("media-ssrc", "0x")), config("media-ssrc"));
    assert_eq!(refused(&with("max-dummy", "0x1")), config("max-dummy"));
    let all = [("in-timeout", "7"), ("obfuscate-bytes", "16"), ("media-pt", "96"), ("media-clock", "90")]
        .iter()
        .fold(AUTHOR.to_owned(), |t, (k, v)| format!("{t}{k} = {v}\n"));
    let p = params(&all);
    assert_eq!((p["inTimeout"].as_u64(), p["obfuscateBytes"].as_u64(), p["mediaPt"].as_u64(), p["mediaClock"].as_u64()), (Some(7), Some(16), Some(96), Some(90)));
}

// B22. Мутации: не убирать `none`; убирать и `masking`; обязательное `none` пропустить → красный.
#[test]
fn phobos_b22_none_means_unset_except_masking() {
    let padded = AUTHOR
        .replace("MTU = 1420", "MTU = none")
        .replace("DNS = 8.8.8.8, 2001:4860:4860::8888", "DNS = None")
        .replace("PresharedKey = l5TFWM3tIR0Dk87uPEnVkqql4LmkcPoeWmOKZKfyefY=", "PresharedKey = none")
        .replace("PersistentKeepalive = 0", "PersistentKeepalive = none")
        .replace("AllowedIPs = 0.0.0.0/0, ::/0", "AllowedIPs = none")
        .replace("source-lport = 13255", "source-lport = NONE")
        .replace("idle-timeout = 300", "idle-timeout = none")
        .replace("max-dummy = 45", "max-dummy = none")
        .replace("masking = STUN", "masking = none");
    let p = parse(&padded).ok().unwrap();
    assert!(!p.conf.to_ascii_lowercase().contains("none"), "{}", p.conf);
    assert_eq!(p.relay_port, None);
    assert_eq!(serde_json::to_value(&p.params).unwrap(), json!({"key": "XR0NEf8MhGAGcCpc", "masking": "NONE"}));
    for (name, field) in [("PrivateKey", "PrivateKey"), ("PublicKey", "PublicKey"), ("target", "target"), ("key", "key")] {
        let text: String = AUTHOR.lines().map(|l| if l.starts_with(&format!("{name} =")) { format!("{name} = none\n") } else { format!("{l}\n") }).collect();
        assert_eq!(refused(&text), config(field), "{name}");
    }
}

// B23. Мутации: значения в `ignored`; служебные ключи в нём; длинное имя; повтор имени → красный.
#[test]
fn phobos_b23_unknown_keys_are_named_without_values() {
    let long = "a".repeat(41);
    let edge = "b".repeat(40);
    let text = format!("{AUTHOR}role = client\nsecret-thing = hidden\nsecret-thing = again\n{long} = 1\n{edge} = 1\n");
    assert_eq!(parse(&text).ok().unwrap().ignored, ["secret-thing".to_owned(), edge]);
}

// B24. Мутации: пропустить один из ключей; искать их и в `[instance]` → красный.
#[test]
fn phobos_b24_amneziawg_keys_refused() {
    for name in ["Jc", "Jmin", "Jmax", "S1", "S2", "S3", "S4", "H1", "H2", "H3", "H4", "I1", "I2", "I3", "I4", "I5"] {
        let text = AUTHOR.replace("MTU = 1420", &format!("MTU = 1420\n{name} = 4"));
        assert_eq!(refused(&text), config("Interface"), "{name}");
    }
    assert_eq!(refused(&with("jc", "4")), None);
}

// R135. Мутации: предела нет; режется при MEDIA, AUTO, none или без маскировки; меньший или равный MTU
// меняется; граница не 1408; комментарий в строке прячет MTU → красный.
#[test]
fn phobos_r135_stun_caps_the_mtu_of_the_text() {
    let conf = |text: &str| {
        let p = parse(text).ok().unwrap();
        (p.lowered_mtu, p.conf)
    };
    let (lowered, capped) = conf(AUTHOR);
    assert_eq!(lowered, Some(1420));
    let media = conf(&AUTHOR.replace("masking = STUN", "masking = MEDIA"));
    assert_eq!(media.0, None);
    assert_eq!(capped, media.1.replace("MTU = 1420", "MTU = 1408"), "прочий текст не меняется");
    for other in ["masking = AUTO\n", "masking = none\n", ""] {
        let (lowered, conf) = conf(&AUTHOR.replace("masking = STUN\n", other));
        assert_eq!((lowered, conf.contains("MTU = 1420")), (None, true), "{other:?}");
    }
    for (line, want) in [("MTU = 1409", Some(1409)), ("mtu=1500 # c", Some(1500)), ("MTU = 1408", None), ("MTU = 1320", None), ("MTU = none", None)] {
        let (lowered, conf) = conf(&AUTHOR.replace("MTU = 1420", line));
        assert_eq!(lowered, want, "{line}");
        assert_eq!(conf.contains("MTU = 1408"), want.is_some() || line == "MTU = 1408", "{line}: {conf}");
    }
}
