use super::*;
use serde_json::json;

fn second(second: u32, mbps: f64) -> Option<Line> {
    Some(Line::Second { second, mbps })
}

fn total(receiver: bool, mbps: f64) -> Option<Line> {
    Some(Line::Total { receiver, mbps })
}

// Мутации: множитель любой из единиц; `receiver` и `sender` наоборот; длина промежутка не проверена.
#[test]
fn lines_of_iperf3() {
    for (line, want) in [
        ("[  5]   0.00-1.00   sec   256 KBytes  2.10 Mbits/sec    0    107 KBytes       ", second(1, 2.1)),
        ("[  5]   1.00-2.00   sec  62.5 KBytes   512 Kbits/sec                  ", second(2, 0.512)),
        ("[  5]   9.00-10.01  sec   298 MBytes  2.50 Gbits/sec    0   3.05 MBytes", second(10, 2500.0)),
        ("[  5]   2.00-3.00   sec  0.00 Bytes  0.00 bits/sec    1   1.39 KBytes", second(3, 0.0)),
        ("[  5]   0.00-10.00  sec  2.50 MBytes  2.10 Mbits/sec    0             sender", total(false, 2.1)),
        ("[  5]   0.00-10.04  sec  2.38 MBytes  1.99 Mbits/sec                  receiver", total(true, 1.99)),
        // Огрызок десятой секунды.
        ("[  5]  10.00-10.04  sec  0.00 Bytes  0.00 bits/sec", None),
        // Вывод обрезан.
        ("[  5]   0.00-10.00  sec  2.50 MBytes  2.10 Mbits/sec    0             send", None),
        ("[  5]   0.00-1.00   sec   256 KBytes  2.10 Mbi", None),
        ("[  5]   0.00-1.00   sec   256 KBytes", None),
        ("[  5]   0.00-1.0", None),
        ("[  5", None),
        ("", None),
        ("[  5]   0.00-1.00   sec   256 KBytes  nan Mbits/sec", None),
        ("[ ID] Interval           Transfer     Bitrate         Retr  Cwnd", None),
        ("[  5] local 10.8.0.2 port 40000 connected to 192.0.2.1 port 5201", None),
        ("Connecting to host 192.0.2.1, port 5201", None),
        ("iperf Done.", None),
    ] {
        assert_eq!(parse(line), want, "{line:?}");
    }
}

// Мутации: приставка не снята; знакомая причина — как есть; длинная не обрезана.
#[test]
fn errors_are_short_words() {
    let say = |text: &str| error(text).map(words);
    let busy = "Connecting to host x\niperf3: error - the server is busy running a test. try again later\n";
    assert_eq!(say(busy).unwrap(), "Сервер занят другим замером. Попробуйте позже или выберите другой сервер");
    let refused = "iperf3: error - unable to connect to server - server may have stopped running or use a different port, firewall issue, etc.: Connection refused";
    assert_eq!(say(refused).unwrap(), "Не удалось подключиться к серверу");
    for lost in [
        "unable to receive control message - port may not be available: Connection reset by peer",
        "control socket has closed unexpectedly",
        "the server has terminated",
    ] {
        assert_eq!(say(&format!("iperf3: error - {lost}")).unwrap(), "Соединение с сервером потеряно во время замера", "{lost}");
    }
    assert_eq!(say("iperf3: error - unable to create a new stream").unwrap(), "unable to create a new stream");
    assert_eq!(say(&format!("iperf3: error - {}", "ы".repeat(500))).unwrap(), "ы".repeat(200));
    assert_eq!(say("iperf3: unrecognized option '--bind-dev'"), None);
}

fn goal(host: &str, port: u32, direction: &str) -> Result<Goal, serde_json::Error> {
    serde_json::from_value(json!({ "host": host, "port": port, "direction": direction }))
}

// Мутации: любой аргумент; `-R` у отдачи.
#[test]
fn args_verbatim() {
    let args = |d: &str| goal("ping.online.net", 5200, d).unwrap().args("nwg2").join(" ");
    assert_eq!(args("upload"), "-c ping.online.net -p 5200 -t 10 --forceflush --bind-dev nwg2");
    assert_eq!(args("download"), "-c ping.online.net -p 5200 -t 10 --forceflush --bind-dev nwg2 -R");
}

// Мутации: имя не проверено; IPv6 не принят; порт 0 принят.
#[test]
fn host_and_port_are_checked() {
    for host in ["ping.online.net", "my_host.example.com", "192.0.2.1", "2001:db8::1"] {
        assert!(goal(host, 1, "upload").is_ok(), "{host}");
    }
    let long = "a.".repeat(200) + "a";
    for host in ["", "-s", "--logfile", "a b", "a;reboot", "$(id)", "a/b", "a\n", "[::1]", "host:5201", &long] {
        let e = goal(host, 1, "upload").unwrap_err();
        assert!(e.to_string().starts_with("host: "), "{host:?}: {e}");
    }
    for (port, direction) in [(0, "upload"), (65536, "upload"), (1, "both")] {
        assert!(goal("a", port, direction).is_err(), "{port} {direction}");
    }
}
