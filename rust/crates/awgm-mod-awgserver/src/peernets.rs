//! Сети за клиентом (B38): разбор списка, канонический вид, пересечения.
#![cfg_attr(not(test), expect(dead_code, reason = "потребитель — М9б"))]

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::net::Net;

use crate::subnet::{Occupied, cidr, free_of};

/// Пустые элементы пропускаются. На элемент: форма → пересечение внутри списка → занятые.
pub fn parse(list: &[String], occupied: &[Occupied]) -> Result<Vec<Net>, Fail> {
    let bad = |message: String| Fail::common(Code::InvalidBody, message);
    let mut out: Vec<Net> = Vec::new();
    for text in list.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        let net = cidr(text)
            .filter(|n| n.address.is_ipv4() && n.prefix > 0)
            .ok_or_else(|| bad(format!("сеть за клиентом — IPv4 вида 192.168.5.0/24, не весь диапазон: {text:?}")))?;
        if let Some(other) = out.iter().find(|o| o.overlaps(&net)) {
            return Err(bad(format!("сети за клиентом {other} и {net} пересекаются")));
        }
        free_of(net, occupied)?;
        out.push(net);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(list: &[&str]) -> Result<Vec<String>, String> {
        let list: Vec<String> = list.iter().map(|s| (*s).to_owned()).collect();
        let occupied = [Occupied { router: true, net: Net::parse("192.168.1.0/24").expect("сеть"), label: "домашняя сеть Home".into() }];
        parse(&list, &occupied).map(|v| v.iter().map(Net::to_string).collect()).map_err(|e| format!("{} {}", e.1.code, e.1.message))
    }

    // Случаи `TestValidateRemoteSubnets`. Мутации: пустые не пропускаются; хост без префикса, `/0`
    // или IPv6 приняты; биты узла остаются; занятые не проверяются: красный.
    #[test]
    fn peernets_b38_list() {
        assert_eq!(taken(&["192.168.77.5/24", "", " \t", " 172.16.0.0/12 "]), Ok(vec!["192.168.77.0/24".into(), "172.16.0.0/12".into()]));
        assert_eq!(taken(&["10.0.0.0/24", ""]), Ok(vec!["10.0.0.0/24".into()]));
        for bad in ["192.168.77.0", "fd00::/64", "0.0.0.0/0", "host/24", "10.0.0.0/33"] {
            assert!(taken(&[bad]).unwrap_err().starts_with("invalid_body"), "{bad}");
        }
        let e = taken(&["192.168.1.128/25"]).unwrap_err();
        assert!(e.starts_with("awgserver.subnet_occupied") && e.contains("домашняя сеть Home"), "{e}");
        assert!(taken(&["192.168.0.0/16"]).unwrap_err().contains("домашняя сеть Home"));
    }

    // Мутация: пересечение внутри списка не проверяется или названа одна сеть → красный.
    #[test]
    fn peernets_b38_overlap_inside_the_list_names_both() {
        let e = taken(&["10.20.0.0/16", "10.20.5.0/24"]).unwrap_err();
        assert!(e.contains("10.20.0.0/16 и 10.20.5.0/24"), "{e}");
    }
}
