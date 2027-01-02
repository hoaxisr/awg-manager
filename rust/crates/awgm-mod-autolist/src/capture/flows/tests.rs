use super::super::fixtures::{answer, hello, tcp, udp};
use super::*;

const PHONE: &str = "192.168.1.15";
const SITE: &str = "198.20.0.24";
const MAC: Mac = [2, 0, 0, 0, 0, 1];

/// Одно соединение телефона с сайтом, время — в миллисекундах от начала.
struct T {
    table: Table,
    start: Instant,
    port: u16,
}

impl T {
    fn new() -> T {
        T { table: Table::default(), start: Instant::now(), port: 51000 }
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    fn packet(&mut self, ms: u64, to_device: bool, raw: &[u8]) -> Option<Cause> {
        let head = Head { to_device, from: if to_device { [9; 6] } else { MAC } };
        let now = self.at(ms);
        self.table.packet(&"Bridge0".into(), head, raw, now).map(|s| s.cause)
    }

    fn client(&mut self, ms: u64, flags: u8, nums: [u32; 2], data: &[u8]) -> Option<Cause> {
        self.packet(ms, false, &tcp([PHONE, SITE], [self.port, 443], flags, nums, data))
    }

    fn server(&mut self, ms: u64, flags: u8, seq: u32, data: &[u8]) -> Option<Cause> {
        self.packet(ms, true, &tcp([SITE, PHONE], [443, self.port], flags, [seq, 0], data))
    }

    fn dns(&mut self, ms: u64, from: &str, domain: &str) {
        self.packet(ms, true, &udp([from, PHONE], [53, 40000], &answer(domain, &[SITE])));
    }

    fn overdue(&mut self, ms: u64) -> Vec<Suspect> {
        let now = self.at(ms);
        self.table.overdue(now)
    }

    /// Соединение открыто, приветствие отправлено: данные клиента — со 100, сервера — с 501.
    fn greeted(&mut self) {
        self.client(0, SYN, [99, 0], b"");
        self.server(10, SYN | ACK, 500, b"");
        assert_eq!(self.client(20, ACK, [100, 501], &hello("forum.example.com")), None);
    }

    /// Сервер ответил на приветствие; возвращает номер следующего байта клиента.
    fn served(&mut self) -> u32 {
        self.greeted();
        assert_eq!(self.server(30, ACK, 501, &[0x16, 3, 3, 0, 122]), None);
        100 + hello("forum.example.com").len() as u32
    }
}

fn causes(all: &[Suspect]) -> Vec<Cause> {
    all.iter().map(|s| s.cause).collect()
}

// B6 (`TestTCPTriggerBoundaries`, «TLS timeout»). Мутации: срок не 2 с; ответ сервера не снимает ожидания; сдвиг
// подтверждения клиента не снимает; повод дважды → красный.
#[test]
fn flow_b6_silence_after_the_greeting() {
    let mut t = T::new();
    t.greeted();
    assert_eq!(t.table.next(), Some(t.at(2000)));
    assert_eq!(t.overdue(2019), []);
    let want = Suspect {
        domain: Domain::parse("forum.example.com").unwrap(),
        cause: Cause::Silent,
        address: SITE.parse().unwrap(),
        device: MAC,
        bridge: "Bridge0".into(),
        by_router: false,
    };
    assert_eq!(t.overdue(2020), [want]);
    // Повторы приветствия и сброс того же соединения второго повода не дают.
    assert_eq!((t.client(2500, ACK, [100, 501], &hello("forum.example.com")), t.server(2600, RST, 501, b"")), (None, None));
    assert_eq!(t.overdue(9000), []);

    let mut t = T::new();
    t.served();
    assert_eq!(t.overdue(9000), []);
    // Ответ прошёл мимо модуля (ускорение), виден только клиент.
    let mut t = T::new();
    t.greeted();
    t.client(200, ACK, [900, 4000], &[0x14; 80]);
    assert_eq!(t.overdue(9000), []);
}

// B6 («SYN timeout», `TestLocalRouterDNSProvidesNameHint`, `TestLateDNSAnswerNamesFlowBeforeEmit`). Мутации: повтор
// SYN сдвигает срок или даёт второй повод; ответ на SYN не снимает ожидания; DNS роутера не отличён → красный.
#[test]
fn flow_b6_no_answer_to_the_connection() {
    let mut t = T::new();
    for ms in [0, 1000] {
        t.client(ms, SYN, [99, 0], b"");
    }
    // Ответ DNS замечен позже первого пакета.
    t.dns(1500, "192.168.1.1", "photos.example.net");
    let got = t.overdue(2000);
    assert_eq!((causes(&got), got[0].domain.as_str(), got[0].by_router), (vec![Cause::None], "photos.example.net", true));
    t.client(3000, SYN, [99, 0], b"");
    assert_eq!(t.overdue(9000), []);
    // С того же порта — другое соединение.
    t.client(10_000, SYN, [7000, 0], b"");
    assert_eq!(causes(&t.overdue(12_000)), [Cause::None]);

    let mut t = T::new();
    t.dns(0, "192.168.1.1", "photos.example.net");
    t.client(0, SYN, [99, 0], b"");
    t.server(10, SYN | ACK, 500, b"");
    assert_eq!(t.overdue(9000), []);
}

// B6 («server RST»). Мутации: сброс после ответа — повод; сброс до приветствия — нет; сброс клиента — повод → красный.
#[test]
fn flow_b6_reset_before_the_answer() {
    let mut t = T::new();
    t.greeted();
    assert_eq!(t.server(40, RST | ACK, 501, b""), Some(Cause::Reset));
    assert_eq!(t.server(41, RST | ACK, 501, b""), None);

    let mut t = T::new();
    t.dns(0, "192.168.1.1", "photos.example.net");
    t.client(0, SYN, [99, 0], b"");
    assert_eq!(t.server(40, RST | ACK, 0, b""), Some(Cause::Reset));

    let mut t = T::new();
    t.served();
    assert_eq!(t.server(40, RST, 900, b""), None);
    let mut t = T::new();
    t.greeted();
    assert_eq!((t.client(40, RST, [300, 501], b""), t.overdue(9000)), (None, vec![]));
}

// B6, B7 (`TestFlowQueuesStallOnceAndIgnoresRetransmission`, «complete short FIN response», «over body limit»).
// Мутации: один повтор — повод; новые данные — повтор; подтверждение не сверено; предел 30 КиБ снят; проверка «жив ли
// собеседник» — повтор; тишина без повтора — повод → красный.
#[test]
fn flow_b7_freeze_needs_a_repeat_the_server_never_confirms() {
    let request = [0x17; 300];
    let mut t = T::new();
    let next = t.served();
    // Всё тихо: соединение может просто ждать.
    assert_eq!(t.client(100, ACK, [next, 9000], &request), None);
    assert_eq!(t.overdue(60_000), []);
    for (ms, want) in [(400, None), (1000, None), (2399, None), (2400, Some(Cause::Freeze)), (5000, None)] {
        assert_eq!(t.client(ms, ACK, [next, 9000], &request), want, "{ms}");
    }

    // Подтверждение сдвинулось: сервер жив.
    let mut t = T::new();
    let next = t.served();
    t.client(100, ACK, [next, 9000], &request);
    for (ms, ack) in [(400, 9000), (3000, 10_000), (6000, 11_000)] {
        assert_eq!(t.client(ms, ACK, [next, ack], &request), None, "{ms}");
    }
    // Новые запросы — не повторы.
    for n in 1..5 {
        assert_eq!(t.client(6000 + u64::from(n) * 3000, ACK, [next + 300 * n, 11_000], &request), None);
    }

    // Проверка «жив ли собеседник» — байт с прошлым номером, раз за разом.
    let mut t = T::new();
    let next = t.served();
    t.client(100, ACK, [next, 9000], &request);
    for ms in [45_000, 90_000, 135_000] {
        assert_eq!(t.client(ms, ACK, [next + 299, 9000], &[0]), None, "{ms}");
    }

    for (ack, want) in [(501 + 30 * 1024, Some(Cause::Freeze)), (502 + 30 * 1024, None)] {
        let mut t = T::new();
        let next = t.served();
        t.client(100, ACK, [next, ack], &request);
        t.client(400, ACK, [next, ack], &request);
        assert_eq!(t.client(5000, ACK, [next, ack], &request), want);
    }

    // Страница замерла, её закрыли, а ответа нет и на это. Сервер ответил — обычный конец.
    for (answered, want) in [(false, Some(Cause::Freeze)), (true, None)] {
        let mut t = T::new();
        let next = t.served();
        for ms in [5000, 5200] {
            assert_eq!(t.client(ms, FIN | ACK, [next, 9000], b""), None);
        }
        if answered {
            t.server(5300, FIN | ACK, 9000, b"");
        }
        assert_eq!(t.client(7200, FIN | ACK, [next, 9000], b""), want);
    }
    let mut t = T::new();
    t.greeted();
    assert_eq!((t.client(1000, FIN | ACK, [300, 501], b""), t.overdue(9000)), (None, vec![]));

    let mut t = T::new();
    let next = t.served();
    t.server(50, FIN | ACK, 900, b"");
    for ms in [100, 400, 5000] {
        assert_eq!(t.client(ms, ACK, [next, 9000], &request), None);
    }
}

// B5. Мутации: второй кусок не склеен; домен из DNS главнее приветствия; прикрытие ECH — сайт → красный.
#[test]
fn flow_b5_domain_from_the_greeting_in_two_pieces() {
    let whole = hello("forum.example.com");
    let (first, second) = whole.split_at(whole.len() - 9);
    let mut t = T::new();
    t.dns(0, "192.168.1.1", "photos.example.net");
    t.client(0, SYN, [99, 0], b"");
    t.client(20, ACK, [100, 501], first);
    t.client(20, ACK, [100 + first.len() as u32, 501], second);
    let got = t.overdue(3000);
    assert_eq!((got[0].domain.as_str(), got[0].by_router), ("forum.example.com", true));

    let mut t = T::new();
    t.dns(0, "192.168.1.1", "photos.example.net");
    t.client(0, SYN, [99, 0], b"");
    t.client(20, ACK, [100, 501], &hello(HIDDEN));
    assert_eq!(t.overdue(3000)[0].domain.as_str(), "photos.example.net");

    // Домена нет нигде: повода нет, но он посчитан.
    let mut t = T::new();
    t.client(0, SYN, [99, 0], b"");
    assert_eq!((t.overdue(3000), t.table.nameless), (vec![], 1));
}

// B4. Мутация: домашний адрес или подменный — сайт → красный.
#[test]
fn flow_b4_only_sites_of_the_internet() {
    for server in ["192.168.1.1", "198.18.0.7", "10.0.0.1", "100.64.0.1"] {
        let mut t = T::new();
        t.packet(0, false, &tcp([PHONE, server], [51000, 443], SYN, [1, 0], b""));
        assert_eq!(t.table.sizes().0, 0, "{server}");
    }
    let mut t = T::new();
    t.packet(0, false, &tcp([PHONE, SITE], [51000, 80], SYN, [1, 0], b""));
    t.packet(0, false, &udp(["192.168.1.1", PHONE], [53, 40000], &answer("a.example.com", &[SITE])));
    assert_eq!(t.table.sizes(), (0, 0), "другой порт; ответ DNS не к устройству");
}

// B3. Мутации: предела нет; старые записи не уступают места; приветствий из кусков без предела → красный.
#[test]
fn flow_b3_table_is_bounded() {
    let mut t = T::new();
    for n in 0..=MAX as u32 {
        t.port = 1000 + n as u16;
        t.client(0, SYN, [99, 0], b"");
    }
    assert_eq!((t.table.sizes().0, t.table.missed), (MAX, 1));
    t.client(119_999, SYN, [5, 0], b"");
    assert_eq!(t.table.missed, 2);
    t.client(120_000, SYN, [5, 0], b"");
    assert_eq!((t.table.sizes().0, t.table.missed), (1, 2));

    let mut t = T::new();
    let whole = hello("forum.example.com");
    for n in 0..100 {
        t.port = 1000 + n;
        t.client(0, SYN, [99, 0], b"");
        t.client(1, ACK, [100, 501], &whole[..60]);
    }
    assert_eq!(t.table.flows.values().filter(|f| !f.hello.is_empty()).count(), PARTIAL);
    t.port = 1000;
    t.client(1, SYN, [7, 0], b"");
    // Запись TLS, которой нет конца.
    t.client(1, ACK, [8, 501], &[&[0x16, 3, 1, 0xff, 0xff][..], &[1; 55]].concat());
    for n in 0..9 {
        t.client(1, ACK, [68 + 900 * n, 501], &[0xff; 900]);
    }
    assert!(t.table.flows.values().all(|f| f.hello.len() <= HELLO_MAX));

    // Соединения открывают и бросают: очередь сроков не растёт без конца.
    let mut t = T::new();
    for n in 0..5 * MAX as u32 {
        t.client(0, SYN, [n, 0], b"");
        t.client(0, RST, [n, 0], b"");
    }
    assert_eq!((t.table.due.len(), t.table.missed), (4 * MAX, MAX as u64));
}
