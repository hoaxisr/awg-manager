use std::os::fd::AsFd;
use std::os::unix::net::UnixDatagram;

use super::super::fixtures::{answer, hello, tcp, udp};
use super::super::packet::{ACK, FIN, RST, SYN};
use super::super::socket::attach;
use super::*;

/// Фильтр в ядре этой машины: датаграмма — пакет от заголовка IP, как у сокета моста.
struct Kernel(UnixDatagram, UnixDatagram);

impl Kernel {
    fn new() -> Kernel {
        let (tx, rx) = UnixDatagram::pair().unwrap();
        attach(rx.as_fd()).unwrap();
        rx.set_nonblocking(true).unwrap();
        Kernel(tx, rx)
    }

    /// Сколько байт пакета дошло; 0 — отброшен.
    fn takes(&self, raw: &[u8]) -> usize {
        // Отброшенному отправитель unix-сокета видит отказ.
        let _ = self.0.send(raw);
        self.1.recv(&mut [0; 9000]).unwrap_or(0)
    }
}

const V4: [&str; 2] = ["192.168.1.15", "198.20.0.24"];
const V6: [&str; 2] = ["2001:470::15", "2606:4700::24"];

// B2. Мутации: снято любое из условий «взять»; перепутаны порты; длина данных без заголовков; семейство забыто → красный.
#[test]
fn filter_b2_takes_the_start_of_a_connection() {
    let k = Kernel::new();
    for ends in [V4, V6] {
        let back = [ends[1], ends[0]];
        for flags in [SYN, FIN | ACK, RST, RST | ACK] {
            for (ends, ports) in [(ends, [51000, 443]), (back, [443, 51000])] {
                let raw = tcp(ends, ports, flags, [1, 1], b"");
                assert_eq!(k.takes(&raw), raw.len(), "{ends:?} {flags}");
            }
        }
        let site = hello("forum.example.com");
        let mut long = site.clone();
        long.resize(1400, 0);
        for (ends, ports, data, what) in [
            (ends, [51000, 443], &site[..], "приветствие"),
            (ends, [51000, 443], &long[..], "первый кусок длинного приветствия"),
            (ends, [51000, 443], &[0xaa; 1000][..], "второй кусок или мелкий запрос"),
            (back, [443, 51000], &[0x16, 3, 3, 0, 122][..], "ответ TLS"),
            (back, [443, 51000], &[0x15, 3, 3, 0, 2, 2, 40][..], "отказ TLS"),
        ] {
            let raw = tcp(ends, ports, ACK, [1, 1], data);
            assert_eq!(k.takes(&raw), raw.len(), "{what}");
        }
        let raw = udp(back, [53, 40000], &answer("a.example.com", &["198.20.0.24"]));
        assert_eq!(k.takes(&raw), raw.len());
    }
    let huge = tcp(V4, [51000, 443], SYN, [1, 1], &[0; 8000]);
    assert_eq!(k.takes(&huge), SNAP);
}

// B2: полная загрузка и отдача, чужие порты и протоколы модуль не будят. Мутации: пустые подтверждения, данные
// сервера, полные пакеты клиента, фрагменты или другой порт проходят → красный.
#[test]
fn filter_b2_leaves_the_load_to_the_router() {
    let k = Kernel::new();
    for ends in [V4, V6] {
        let back = [ends[1], ends[0]];
        for (ends, ports, data, what) in [
            (ends, [51000, 443], &b""[..], "подтверждение"),
            (ends, [51000, 443], &[0x17; 1001][..], "отдача файла"),
            (back, [443, 51000], &[0x17; 1400][..], "загрузка"),
            (back, [443, 51000], &[0x16, 0][..], "данные, похожие на приветствие"),
            (ends, [51000, 80], &b"GET /"[..], "другой порт"),
            (ends, [443, 51000], &[0x17; 9][..], "443 у устройства"),
        ] {
            let mut raw = tcp(ends, ports, ACK, [1, 1], data);
            assert_eq!(k.takes(&raw), 0, "{what}");
            // Добивка короткого кадра — не данные.
            raw.extend([0x16, 3, 3, 0, 0, 0]);
            assert_eq!(k.takes(&raw), 0, "{what}, добивка");
        }
        assert_eq!(k.takes(&tcp(ends, [51000, 444], SYN, [1, 1], b"")), 0);
        assert_eq!(k.takes(&udp(ends, [40000, 53], b"question")), 0);
        assert_eq!(k.takes(&udp(ends, [443, 443], b"quic")), 0);
    }
    for at in [6, 7] {
        let mut part = tcp(V4, [51000, 443], SYN, [1, 1], b"");
        part[at] = 0x20;
        assert_eq!(k.takes(&part), 0, "фрагмент");
    }
    let mut other = tcp(V4, [51000, 443], SYN, [1, 1], b"");
    other[9] = 47;
    assert_eq!((k.takes(&other), k.takes(&[0x20; 60]), k.takes(&[])), (0, 0, 0));
}
