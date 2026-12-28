//! Псевдонимы: что скрыто, что осталось и что связи видны.

use super::*;

fn text(s: &str) -> String {
    Aliases::default().text(s)
}

// Мутации: одинаковым значениям — разные псевдонимы; адрес IPv6 по написанию, а не по значению; ключ без `=`.
#[test]
fn one_value_one_alias() {
    let mut a = Aliases::default();
    a.server("203.0.113.7");
    a.server("[2001:db8::1]");
    let key = "aB3+/67890123456789012345678901234567890123=";
    let s = format!("ep 203.0.113.7:51820, via 198.51.100.1; [2001:DB8:0::1]:443 peer={key} {key}");
    assert_eq!(a.text(&s), "ep SERVER-1:51820, via IP-1; [SERVER-2]:443 peer=KEY-1 KEY-1");
    assert_eq!(a.text("198.51.100.1 AA:BB:cc:00:11:22 aa:bb:CC:00:11:22 198.51.100.2"), "IP-1 MAC-1 MAC-1 IP-2");
}

// Мутации: длина ключа не сверена; граница слова не проверена.
#[test]
fn keys_only_of_their_shape() {
    let key = format!("{}+/{}=", "a".repeat(20), "B".repeat(21));
    assert_eq!(text(&format!("PublicKey = {key}\n(peer {key})")), "PublicKey = KEY-1\n(peer KEY-1)");
    for same in [format!("a{key}"), key.trim_end_matches('=').to_owned(), format!("{key}x"), "<b 0x0011223344556677889900aabbccddeeff00112233>".to_owned()] {
        assert_eq!(text(&same), same);
    }
}

// Мутации: `public` всегда истина; без масок; без 100.64/10; буквы сразу после адреса.
#[test]
fn private_and_special_stay() {
    for s in [
        "192.168.1.1/24 dev br0 10.0.0.2 172.16.5.4 127.0.0.1:79 169.254.1.1 100.64.0.5 224.0.0.1 0.0.0.0/0 255.255.255.255",
        "255.255.255.0 255.240.0.0",
        "::1 fe80::1%br0 fd00::5/64 ff02::1 ::/0",
        "3.0.0~beta1 5.2.0.1rc2 5.02.C.2 1.0.20250905 12:30:45 awgm::diag::alias nwg0: mtu 1420",
    ] {
        assert_eq!(text(s), s);
    }
}

// Диапазон, конец предложения, путь, IPv4 в IPv6. Мутации: `-` или `:` перед адресом скрывает его; точка в конце.
#[test]
fn addresses_in_free_text() {
    assert_eq!(text("198.51.100.1-198.51.100.9 нет ответа от 198.51.100.1."), "IP-1-IP-2 нет ответа от IP-1.");
    assert_eq!(text("http://198.51.100.1/x 2001:db8::5: timeout ::ffff:198.51.100.1"), "http://IP-1/x IP-2: timeout IP-3");
    assert_eq!(text("mac:AA:BB:cc:00:11:22 src:2001:db8::9"), "mac:MAC-1 src:IP-1");
}

// Мутации: имя ищется без учёта границ; поддомен не узнан; регистр различается.
#[test]
fn hosts_known_to_the_core() {
    let mut a = Aliases::default();
    a.server("vpn.example.com");
    a.host("my.keenetic.pro");
    a.server("192.168.1.9");
    assert_eq!(
        a.text("VPN.example.com:51820, vpn.example.com. panel.my.keenetic.pro myvpn.example.com other.org awg-manager.service"),
        "HOST-1:51820, HOST-1. HOST-2 myvpn.example.com other.org awg-manager.service"
    );
}

// Мутация: вложенное не обходится.
#[test]
fn applies_to_every_string() {
    let mut v = serde_json::json!({ "a": [{ "b": "198.51.100.1" }, 5, null], "c": "198.51.100.1" });
    Aliases::default().apply(&mut v);
    assert_eq!(v, serde_json::json!({ "a": [{ "b": "IP-1" }, 5, null], "c": "IP-1" }));
}
