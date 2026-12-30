/// Go TestNoDirectRCICallers: запрос к :79 мимо транспорта ушёл бы без токена (W
/// «obsoleted unauthenticated» на 5.2), без SCGI-обхода 5.01.C.9 и мимо очереди.
/// SCGI-сокет — тот же RCI (обход 5.01.C.9): прямое подключение к нему тоже мимо очереди.
/// `UnixStream::connect` — ещё и у шины (свой сокет событий, не RCI); `TcpStream` и
/// клиент hyper — ещё и у `awgm-core api` (HTTP ядра) и у входа (`/auth` веб-сервера роутера); `UnixStream` и клиент hyper — у
/// прокси модулей (сокет модуля). `TcpStream` там — принятое соединение клиента: сам прокси по
/// TCP не подключается. `awgm_net` открывает TCP сам; он, клиент hyper и адреса `http://` — ещё у
/// проверки туннеля: её сокеты привязаны к его интерфейсу, а RCI — на loopback.
#[test]
fn rci_only_transport_connects_to_79() {
    let (mut found, mut saw_transport, mut saw_scgi) = (Vec::new(), false, false);
    for (rel, code) in crate::testutil::prod_sources() {
        for needle in ["TcpStream", "hyper::client", "LOCALHOST, 79)", "\"http://", "ndm.scgi.socket", "UnixStream::connect", "awgm_net::"] {
            // `wgnl` — netlink к ядру Linux, `accept` и `sockopt` — приём: TCP не открывают.
            if !code.replace("awgm_net::wgnl", "").replace("awgm_net::{accept, sockopt}", "").contains(needle) {
                continue;
            }
            match (rel.as_str(), needle) {
                ("ndms/transport.rs", _) => saw_transport = true,
                ("ndms/scgi.rs", "UnixStream::connect") => saw_scgi = true,
                ("ndms/bus.rs", "UnixStream::connect") => {}
                // `awgm-core api` — клиент HTTP API ядра (`--listen`, только loopback), не RCI.
                ("apiclient.rs", "TcpStream" | "hyper::client") => {}
                // Вход паролем роутера — его веб-сервер, `/auth`, не RCI.
                ("auth/router.rs", "TcpStream" | "hyper::client") => {}
                // Прокси `/api/m/*` — сокет модуля, не RCI.
                ("module/proxy.rs", "UnixStream::connect" | "hyper::client") => {}
                // Принятые соединения панели и входа.
                ("module/proxy.rs" | "conn.rs", "TcpStream") if !code.contains("TcpStream::connect") => {}
                // Вход — цели модулей: сокет или порт из их заявок, не RCI.
                ("ingress.rs", "UnixStream::connect" | "hyper::client" | "TcpStream") => {}
                // Проба туннеля — всегда из его интерфейса: до RCI на loopback ей не дойти.
                ("tunnel/probe.rs", "hyper::client" | "awgm_net::" | "\"http://") => {}
                // Ссылки для браузера на новый адрес панели: сами не подключаемся.
                ("http/listen.rs", "\"http://") => {}
                _ => found.push((rel.clone(), needle)),
            }
        }
    }
    assert!(saw_transport && saw_scgi, "сканер не видит транспорт или SCGI");
    assert!(found.is_empty(), "соединение с RCI мимо транспорта: {found:?}");
}
