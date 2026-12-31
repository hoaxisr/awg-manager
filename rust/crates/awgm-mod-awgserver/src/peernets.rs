//! Сети за клиентом (B38): разбор списка, канонический вид, пересечения.

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::net::Net;

use crate::subnet::cidr;

/// Пустые элементы пропускаются. На элемент: форма → пересечение внутри списка. Занята ли сеть — `occupied.rs`.
pub fn parse(list: &[String]) -> Result<Vec<Net>, Fail> {
    let bad = |message: String| Fail::common(Code::InvalidBody, message).at_field("remoteSubnets");
    let mut out: Vec<Net> = Vec::new();
    for text in list.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        let net = cidr(text)
            .filter(|n| n.address.is_ipv4() && n.prefix > 0)
            .ok_or_else(|| bad(format!("сеть за клиентом — IPv4 вида 192.168.5.0/24, не весь диапазон: {text:?}")))?;
        if let Some(other) = out.iter().find(|o| o.overlaps(&net)) {
            return Err(bad(format!("сети за клиентом {other} и {net} пересекаются")));
        }
        out.push(net);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(list: &[&str]) -> Result<Vec<String>, String> {
        let list: Vec<String> = list.iter().map(|s| (*s).to_owned()).collect();
        parse(&list).map(|v| v.iter().map(Net::to_string).collect()).map_err(|e| format!("{} {}", e.1.code, e.1.message))
    }

    // Случаи `TestValidateRemoteSubnets`. Мутации: пустые не пропускаются; хост без префикса, `/0`
    // или IPv6 приняты; биты узла остаются: красный.
    #[test]
    fn peernets_b38_list() {
        assert_eq!(parsed(&["192.168.77.5/24", "", " \t", " 172.16.0.0/12 "]), Ok(vec!["192.168.77.0/24".into(), "172.16.0.0/12".into()]));
        assert_eq!(parsed(&["10.0.0.0/24", ""]), Ok(vec!["10.0.0.0/24".into()]));
        for bad in ["192.168.77.0", "fd00::/64", "0.0.0.0/0", "host/24", "10.0.0.0/33"] {
            assert!(parsed(&[bad]).unwrap_err().starts_with("invalid_body"), "{bad}");
        }
    }

    // Мутация: пересечение внутри списка не проверяется или названа одна сеть → красный.
    #[test]
    fn peernets_b38_overlap_inside_the_list_names_both() {
        let e = parsed(&["10.20.0.0/16", "10.20.5.0/24"]).unwrap_err();
        assert!(e.contains("10.20.0.0/16 и 10.20.5.0/24"), "{e}");
    }
}
