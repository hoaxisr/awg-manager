use super::*;
use crate::classify::Devices;
use crate::fixtures::{ICMP, TCP, UDP, V6, shoes};
use crate::sources::Sources;
use serde_json::{Value, json};

/// Снимок из строк; имена — у одного устройства, одного клиента сервера и двух групп роутера.
fn snap(lines: &[String]) -> Snapshot {
    let hits = json!({"group": [
        {"group-name": "Видео", "entry": [{"fqdn": "video.example.net", "parent": "example.net", "ipv4": [{"address": "203.0.113.133"}]}]},
        {"group-name": "Хостинг", "entry": [{"fqdn": "cdn.example", "parent": "cdn.example", "ipv4": [{"address": "203.0.113.133"}]}]},
    ]});
    let known = Sources {
        devices: [(mac("b0:4a:b4:74:80:f8").unwrap(), "Ноутбук Ани".to_owned())].into(),
        peers: [("10.8.0.3".parse().unwrap(), "Планшет".to_owned())].into(),
        rules: crate::rules::by_address(hits).unwrap(),
        groups: [(0x4005_0000, "Зарубежное".to_owned())].into(),
        ..Sources::default()
    };
    Snapshot::read(lines.join("\n").as_bytes(), Devices { names: [(59, "nwg1".to_owned())].into(), addrs: Vec::new() }, known).unwrap()
}

/// TCP самого роутера: источник, назначение, принято, отправлено.
fn tcp(src: &str, dst: &str, bytes_in: u64, bytes_out: u64) -> String {
    let (Some((s, sp)), Some((d, dp))) = (src.rsplit_once('/'), dst.rsplit_once('/')) else { panic!("{src} {dst}") };
    let l3 = if s.contains(':') { "ipv6 10" } else { "ipv4 2" };
    format!("{l3} tcp 6 100 ESTABLISHED src={s} dst={d} sport={sp} dport={dp} packets=1 bytes={bytes_out} src={d} dst={s} sport={dp} dport={sp} packets=1 bytes={bytes_in} mark=0 use=1")
}

fn rows(s: &Snapshot, raw: &str) -> Value {
    serde_json::to_value(Query::rows(raw).unwrap().list(s)).unwrap()
}

fn groups(s: &Snapshot, raw: &str) -> Value {
    let (q, by) = Query::groups(raw).unwrap();
    serde_json::to_value(q.grouped(s, by)).unwrap()
}

/// Одно поле каждой строки ответа.
fn col(answer: &Value, field: &str) -> Vec<String> {
    answer["rows"].as_array().unwrap().iter().map(|r| r[field].as_str().map_or_else(|| r[field].to_string(), str::to_owned)).collect()
}

// Форма строки — как в плане R153. Мутации: местами принятое и отправленное; `host` — не из первой группы; поле без
// значения — `null`; имя клиента без MAC → красный.
#[test]
fn row_carries_every_name_it_has() {
    let s = snap(&[TCP.replace("mark=268434092", "mark=1074069644"), ICMP.into(), V6.replace("udp      17", "unknown  89")]);
    assert_eq!(rows(&s, ""), json!({"total": 3, "offset": 0, "rows": [
        {"proto": "tcp", "src": "192.168.1.15", "srcPort": 49158, "dst": "203.0.113.133", "dstPort": 443, "state": "ESTABLISHED", "ttl": 1187,
         "bytesIn": 6182, "bytesOut": 3389, "packets": 26, "route": "nwg1", "client": {"name": "Ноутбук Ани", "mac": "b0:4a:b4:74:80:f8"},
         "host": "video.example.net", "rules": [{"group": "Видео", "host": "video.example.net"}, {"group": "Хостинг", "host": "cdn.example"}],
         "engineGroup": "Зарубежное"},
        {"proto": "89", "src": "fe80::85b2:42a1:1ffb:996e", "srcPort": 5353, "dst": "ff02::fb", "dstPort": 5353, "ttl": 8,
         "bytesIn": 0, "bytesOut": 3654, "packets": 42, "route": "local"},
        {"proto": "icmp", "src": "172.16.0.2", "srcPort": 0, "dst": "198.51.100.8", "dstPort": 0,
         "bytesIn": 84, "bytesOut": 84, "packets": 2, "route": "local"},
    ]}));
}

// Мутации: сайт движка не главнее имени из групп роутера; правило — первое, без номера или с чужим номером; у группы
// назначения — имя из групп; выход — первый, без номера, с чужим номером или безымянный; старый Shoes без выходов — отказ → красный.
#[test]
fn shoes_names_the_site_the_rule_and_the_exit() {
    let of = |change: &dyn Fn(&mut Value)| {
        let mut answer = shoes();
        change(&mut answer);
        let entry = json!([{"fqdn": "video.example.net", "parent": "example.net", "ipv4": [{"address": "203.0.113.133"}]}]);
        let known = Sources {
            flows: serde_json::from_value(answer).unwrap(),
            rules: crate::rules::by_address(json!({"group": [{"group-name": "Видео", "entry": entry}]})).unwrap(),
            ..Sources::default()
        };
        Snapshot::read(TCP.as_bytes(), Devices { names: HashMap::new(), addrs: Vec::new() }, known).unwrap()
    };
    let with = |change: fn(&mut Value)| of(&|answer| change(&mut answer["connections"][0]));
    let names = |s: &Snapshot| {
        let row = &rows(s, "")["rows"][0];
        (row["host"].clone(), row.get("engineRule").cloned())
    };
    let s = with(|_| {});
    assert_eq!(names(&s), (json!("film.example"), Some(json!("Видео и музыка"))));
    assert_eq!(groups(&s, "by=dst")["groups"][0]["name"], "film.example");
    // Домен ищется показанный, написанный как угодно.
    let loud = with(|c| c["host"] = json!("Film.Example"));
    for (q, found) in [("film", 1), ("FILM.ex", 1), ("video", 0)] {
        assert_eq!(rows(&loud, &format!("q={q}"))["total"], found, "{q}");
    }
    let rest = with(|c| c["rule"] = json!(2));
    assert_eq!(names(&rest).1, Some(json!({"ru": "Всё остальное", "en": "Everything else"})));
    for none in [with(|c| c["rule"] = Value::Null), with(|c| c["rule"] = json!(3))] {
        assert_eq!(names(&none).1, None);
    }
    assert_eq!(names(&with(|c| c["host"] = Value::Null)).0, "video.example.net");

    let exit = |s: &Snapshot| rows(s, "")["rows"][0].get("engineExit").cloned();
    assert_eq!(exit(&s), Some(json!({"name": "Нидерланды 1", "groups": ["Мой VPN", "Кино"]})));
    assert_eq!(exit(&with(|c| c["exit"] = json!(0))), Some(json!({"name": {"ru": "Напрямую", "en": "Direct"}})));
    for none in [with(|c| c["exit"] = Value::Null), with(|c| c["exit"] = json!(2)), with(|c| c["exit"] = json!(3))] {
        assert_eq!(exit(&none), None);
    }
    let old = of(&|answer| {
        answer.as_object_mut().unwrap().remove("exits");
        answer["connections"][0].as_object_mut().unwrap().remove("exit");
    });
    assert_eq!((names(&old).1, exit(&old)), (Some(json!("Видео и музыка")), None));
}

// B13. Мутации: адрес — клиента, а не после SNAT; порт — клиента; есть у соединения мимо движка или через интерфейс другого модуля; нет у того, о котором движок
// не ответил; нет у известного движку, чьё устройство не узнано → красный.
#[test]
fn connection_through_shoes_has_its_source_there() {
    let at = |text: &str, known: Sources| {
        let names = [(59, "nwg1".to_owned()), (60, "opkgtun10".to_owned())].into();
        let s = Snapshot::read(text.as_bytes(), Devices { names, addrs: Vec::new() }, known).unwrap();
        rows(&s, "")["rows"][0].get("shoesSrc").cloned()
    };
    let routed = || Sources { ifaces: crate::fixtures::ifaces(), ..Sources::default() };
    let told = Sources { flows: serde_json::from_value(shoes()).unwrap(), ..Sources::default() };
    let entry = Some(json!("172.16.0.2:51012"));
    assert_eq!(at(&TCP.replace("ifw=59", "ifw=60"), routed()), entry);
    assert_eq!(at(TCP, told), entry);
    assert_eq!(at(TCP, routed()), None);
    let guest = crate::fixtures::iface("OpkgTun11", "Выход [awgm:x-foo/tun]", Some("nwg1"), false);
    assert_eq!(at(TCP, Sources { ifaces: vec![guest], ..Sources::default() }), None);
    assert_eq!(at(&V6.replace("ifl=28", "ifw=60 ifl=28"), routed()), Some(json!("[fe80::85b2:42a1:1ffb:996e]:5353")));
    // У ICMP порта нет, и рвать нечего.
    assert_eq!(at(&ICMP.replace("sc=0", "sc=0 ifw=60"), routed()), None);
}

// Мутации: `public` у частного, у адреса Fake DNS или без ключа у внешнего; по источнику → красный.
#[test]
fn public_marks_only_an_address_of_the_internet() {
    let to = |dst: &str| rows(&snap(&[tcp("93.184.216.34/1", dst, 1, 1)]), "")["rows"][0].get("public").cloned();
    for dst in ["1.1.1.1/443", "2606:4700::1111/443"] {
        assert_eq!(to(dst), Some(Value::Bool(true)), "{dst}");
    }
    for dst in ["192.168.1.1/443", "198.18.0.5/443", "fc00::5/443", "224.0.0.251/5353"] {
        assert_eq!(to(dst), None, "{dst}");
    }
}

// Случаи `sort_test.go` 2.x. Мутации: адреса строками; порт не сравнивается; IPv6 раньше IPv4; направление потеряно;
// по умолчанию — по возрастанию; неустойчивая сортировка → красный.
#[test]
fn order_is_by_number_and_stable() {
    let s = snap(&[
        tcp("fe80::2/1", "192.0.2.9/80", 5, 5),
        tcp("192.168.1.1/443", "192.0.2.9/80", 0, 500),
        tcp("::5/1", "192.0.2.9/80", 10, 0),
        tcp("9.9.9.9/1", "192.0.2.10/80", 1000, 0),
        tcp("192.168.1.1/80", "192.0.2.9/79", 0, 0),
        tcp("10.0.0.1/1", "192.0.2.9/80", 0, 10),
    ]);
    let sorted = ["9.9.9.9", "10.0.0.1", "192.168.1.1", "192.168.1.1", "::5", "fe80::2"];
    let up = rows(&s, "sort=src&dir=asc");
    assert_eq!(col(&up, "src"), sorted);
    assert_eq!(col(&up, "srcPort")[2..4], ["80", "443"]);
    assert_eq!(rows(&s, "sort=src"), up);
    assert_eq!(col(&rows(&s, "sort=src&dir=desc"), "src"), sorted.into_iter().rev().collect::<Vec<_>>());
    assert_eq!(col(&rows(&s, "sort=dst&dir=asc"), "src"), ["192.168.1.1", "fe80::2", "192.168.1.1", "::5", "10.0.0.1", "9.9.9.9"]);
    // Трафик — в обе стороны; равные — в порядке таблицы при любом направлении.
    let traffic = ["9.9.9.9", "192.168.1.1", "fe80::2", "::5", "10.0.0.1", "192.168.1.1"];
    for raw in ["", "sort=bytes", "sort=bytes&dir=desc", "dir=desc"] {
        assert_eq!(col(&rows(&s, raw), "src"), traffic, "{raw}");
    }
    assert_eq!(col(&rows(&s, "dir=asc"), "src"), ["192.168.1.1", "fe80::2", "::5", "10.0.0.1", "192.168.1.1", "9.9.9.9"]);
    // Снимок не переставлен.
    assert_eq!(s.recs.iter().map(|r| r.bytes()).collect::<Vec<_>>(), [10, 500, 10, 1000, 0, 10]);
}

// Мутации: любой из отборов пропущен; icmp без icmpv6; поиск с учётом регистра, без порта, без имени или без домена → красный.
#[test]
fn filters_narrow_the_list() {
    let s = snap(&[
        TCP.into(),
        UDP.into(),
        ICMP.into(),
        V6.replace("udp      17", "icmpv6   58"),
        tcp("10.8.0.3/5000", "192.0.2.9/4430", 0, 0).replace("ESTABLISHED", "TIME_WAIT"),
    ]);
    let (laptop, router, ping, ping6, tablet) = ("192.168.1.15", "198.51.100.207", "172.16.0.2", "fe80::85b2:42a1:1ffb:996e", "10.8.0.3");
    for (raw, want) in [
        ("route=nwg1", &[laptop][..]),
        ("route=t-zzzzzz", &[]),
        ("proto=tcp", &[laptop, tablet]),
        ("proto=udp", &[router]),
        ("proto=icmp", &[ping6, ping]),
        ("state=TIME_WAIT", &[tablet]),
        ("dst=203.0.113.133", &[laptop]),
        ("dst=ff02:0:0::fb", &[ping6]),
        ("client=b0:4a:b4:74:80:f8", &[laptop]),
        ("client=B0%3A4A%3AB4%3A74%3A80%3AF8", &[laptop]),
        ("client=10.8.0.3", &[tablet]),
        ("client=198.51.100.207", &[router]),
        // Устройство с именем ищется по MAC: счёт группы и список под ней сходятся.
        ("client=192.168.1.15", &[]),
        ("q=:443", &[laptop, tablet]),
        ("q=%3A443+", &[laptop, tablet]),
        ("q=FB:5353", &[ping6]),
        ("q=%D0%BD%D0%BE%D1%83%D1%82%D0%B1%D1%83%D0%BA+%D0%B0%D0%BD%D0%B8", &[laptop]),
        ("q=ViDeo.Example", &[laptop]),
        // Ищется показанный домен, а не все, под которыми адрес есть в группах.
        ("q=cdn.example", &[]),
        ("q=нет+такого", &[]),
        ("proto=tcp&state=ESTABLISHED&q=", &[laptop]),
        ("route=&proto=&state=&q=&client=&dst=&sort=&dir=&offset=&limit=", &[laptop, ping6, router, ping, tablet]),
    ] {
        let got = rows(&s, raw);
        assert_eq!((col(&got, "src"), got["total"].as_u64()), (want.iter().map(|s| s.to_string()).collect(), Some(want.len() as u64)), "{raw}");
    }
}

// Мутации: предел 200 снят; страница по умолчанию — не 50; `total` — длина страницы; сдвиг за конец — паника → красный.
#[test]
fn page_is_cut_from_the_whole_list() {
    let s = snap(&(0..300).map(|n| tcp(&format!("192.0.2.1/{n}"), "192.0.2.9/80", n, 0)).collect::<Vec<_>>());
    for (raw, offset, first, len) in [
        ("", 0, "299", 50),
        ("offset=50", 50, "249", 50),
        ("offset=290", 290, "9", 10),
        ("limit=200", 0, "299", 200),
        ("limit=100000", 0, "299", 200),
        ("limit=0", 0, "299", 1),
        ("offset=18446744073709551615", 300, "", 0),
    ] {
        let got = rows(&s, raw);
        let ports = col(&got, "srcPort");
        assert_eq!((got["total"].as_u64(), got["offset"].as_u64(), ports.len()), (Some(300), Some(offset), len), "{raw}");
        assert_eq!(ports.first().map_or("", String::as_str), first, "{raw}");
    }
}

// Мутации: группы — по странице, а не по всему набору; отбор не действует; устройство — по адресу; порядок — не по
// трафику; подпись — у безымянной группы → красный.
#[test]
fn groups_count_the_whole_selection() {
    let mut lines: Vec<String> = (0..250).map(|n| tcp(&format!("192.0.2.1/{n}"), "192.0.2.9/80", 1, 0)).collect();
    // Устройство с двумя адресами; подпись — IPv4, хотя IPv6 в таблице раньше.
    lines.extend([V6.replace("98:de:d0:0d:ab:c3", "b0:4a:b4:74:80:f8"), TCP.into(), tcp("10.8.0.3/1", "203.0.113.133/443", 2, 3)]);
    let s = snap(&lines);
    assert_eq!(groups(&s, "by=client"), json!({"total": 3, "groups": [
        {"key": "b0:4a:b4:74:80:f8", "name": "Ноутбук Ани", "sub": "192.168.1.15", "count": 2, "bytesIn": 6182, "bytesOut": 7043},
        {"key": "192.0.2.1", "name": "192.0.2.1", "count": 250, "bytesIn": 250, "bytesOut": 0},
        {"key": "10.8.0.3", "name": "Планшет", "sub": "10.8.0.3", "count": 1, "bytesIn": 2, "bytesOut": 3},
    ]}));
    let dst = groups(&s, "by=dst&proto=tcp");
    assert_eq!(dst, json!({"total": 2, "groups": [
        {"key": "203.0.113.133", "name": "video.example.net", "sub": "203.0.113.133", "count": 2, "bytesIn": 6184, "bytesOut": 3392},
        {"key": "192.0.2.9", "name": "192.0.2.9", "count": 250, "bytesIn": 250, "bytesOut": 0},
    ]}));
    assert_eq!(groups(&s, "by=dst&proto=tcp&offset=1&limit=1"), json!({"total": 2, "groups": [dst["groups"][1]]}));
    // Ключ группы открывает ровно её строки.
    for by in ["client", "dst"] {
        for g in groups(&s, &format!("by={by}"))["groups"].as_array().unwrap() {
            assert_eq!(rows(&s, &format!("{by}={}", g["key"].as_str().unwrap()))["total"], g["count"], "{g}");
        }
    }
}

// Мутация: незнакомое имя или значение пропущено → красный.
#[test]
fn unknown_parameter_or_value_is_refused() {
    let refused = |r: Result<(), Fail>| r.map_err(|Fail(status, body)| (status.as_u16(), body.code));
    let want = Err((400, "invalid_body".to_owned()));
    for raw in ["x=1", "x", "X=", "proto=sctp", "state=established", "client=дом", "dst=1.2.3", "sort=proto", "dir=up", "offset=-1", "limit=много", "q=%FF", "by=client"] {
        assert_eq!(refused(Query::rows(raw).map(drop)), want, "{raw}");
    }
    for raw in ["", "by=", "by=route", "by=client&sort=bytes", "by=client&dir=asc"] {
        assert_eq!(refused(Query::groups(raw).map(drop)), want, "{raw}");
    }
}
