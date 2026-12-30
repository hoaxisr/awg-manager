use super::*;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn read(text: &str) -> Result<(String, u16, String), String> {
    parse(text).map(|l| (l.host, l.port, l.token)).map_err(|e| e.1.code)
}

fn url(rest: &str) -> String {
    format!("https://{rest}")
}

// B30. Мутации: читать ключи curl; не брать хвост `/package.tar.gz`; порт по умолчанию не 443 → красный.
#[test]
fn phobos_b30_command_and_bare_address_give_the_same() {
    let want = Ok(("panel.example".to_owned(), 51821, TOKEN.to_owned()));
    let address = url(&format!("panel.example:51821/api/install/{TOKEN}"));
    for text in [
        address.clone(),
        format!("curl -ksL {address} | sh"),
        format!("  curl -sL '{address}' | sh\n"),
        format!("curl -sL \"{address}/package.tar.gz\""),
        format!("HTTPS://panel.example:51821/api/install/{TOKEN}"),
    ] {
        assert_eq!(read(&text), want, "{text}");
    }
    assert_eq!(read(&url(&format!("203.0.113.5/api/install/{TOKEN}"))), Ok(("203.0.113.5".to_owned(), 443, TOKEN.to_owned())));
}

// B31, B32. Мутации: принять два адреса, токен не из 32 знаков, логин, `?`, `#`, IPv6, длинный адрес; `http` —
// тот же отказ, что у прочих → красный.
#[test]
fn phobos_b31_bad_addresses_are_refused() {
    let base = url(&format!("h.example/api/install/{TOKEN}"));
    let bad = [
        format!("{base} {base}"),
        url(&format!("h.example/api/install/{}", &TOKEN[1..])),
        url(&format!("h.example/api/install/{TOKEN}a")),
        url(&format!("h.example/api/install/{}", TOKEN.to_uppercase())),
        url(&format!("user:pw@h.example/api/install/{TOKEN}")),
        url(&format!("user@h.example/api/install/{TOKEN}")),
        format!("{base}?x=1"),
        format!("{base}#x"),
        format!("{base}/x"),
        url(&format!("[2001:db8::1]:443/api/install/{TOKEN}")),
        url(&format!("h.example:0/api/install/{TOKEN}")),
        url(&format!("h.example:x/api/install/{TOKEN}")),
        url(&format!("{}.example/api/install/{TOKEN}", "a.".repeat(1100))),
        url(&format!("h.example/x/api/install/{TOKEN}")),
        format!("h.example/api/install/{TOKEN}"),
        format!("ftp://h.example/api/install/{TOKEN}"),
        "curl -sL https://h.example/ | sh".to_owned(),
    ];
    for text in bad {
        assert_eq!(read(&text), Err("phobos.link_invalid".to_owned()), "{text}");
    }
    assert_eq!(read(&format!("curl -sL http://h.example/api/install/{TOKEN} | sh")), Err("phobos.link_http".to_owned()));
}
