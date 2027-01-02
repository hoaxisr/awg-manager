use super::*;

// B1. Мутации: пустой список по умолчанию; писать значение по умолчанию → красный.
#[test]
fn listen_default_bridge0_loopback_2222() {
    let d = CoreData::default();
    assert_eq!((d.listen.port.get(), &d.listen.interfaces[..]), (2222, &["Bridge0".to_owned()][..]));
    assert_eq!(serde_json::to_value(&d).unwrap().get("listen"), None);
    // Список роутера как есть.
    let map: Map = Arc::new(crate::ndms::ifaces::map_from_fixture(KN1810));
    let (want, shut) = resolve(&d.listen, &map);
    assert_eq!(want, ["127.0.0.1:2222", "192.168.0.1:2222"].map(|a| a.parse().unwrap()).into());
    assert!(shut.is_empty());
}

// B2. Мутации: `0.0.0.0` запасным адресом; брать адрес интерфейса как есть → красный.
#[tokio::test(start_paused = true)]
async fn listen_never_wildcard() {
    for address in ["", "0.0.0.0", "127.0.0.1", "fe80::1", "нет интерфейса"] {
        let p = unattached(address, None, free_port()).await;
        if address == "нет интерфейса" {
            p.f.drop_iface("Bridge0");
        }
        let map = p.ifaces.snapshot(Duration::ZERO).await.unwrap();
        let (want, shut) = resolve(&p.store.get().listen, &map);
        assert_eq!((want, shut), ([p.at(1)].into(), [("Bridge0".to_owned(), Shut::NoAddress)].into()), "{address}");
        p.listen.attach(p.ifaces.clone()).await;
        assert_eq!(p.addresses().await, [p.at(1)]);
        refuses(p.at(2));
        serves(p.at(1)).await;
        let w = warns();
        assert!(matches!(&w[..], [w] if w.contains("Bridge0")), "{address}: {w:?}");
    }
}

// B4. Мутация: отказ проглочен → красный.
#[tokio::test]
async fn listen_loopback_busy_fails_start() {
    let (d, port) = (TmpDir::new("listen-busy"), free_port());
    let store = stored(&d, json!({"port": port}));
    let _busy = TcpListener::bind(lo(1, port)).unwrap();
    let e = first(None, &store).err().expect("порт занят");
    assert!(e.starts_with(&format!("listen 127.0.0.1:{port}: ")), "{e}");
}

// B4. Мутации: повтор по таймеру; не сводить по событию → красный.
#[tokio::test(start_paused = true)]
async fn listen_interface_busy_core_works_retry_on_event() {
    let port = free_port();
    let busy = TcpListener::bind(lo(2, port)).unwrap();
    let p = panel_on("127.0.0.2", port).await;
    assert_eq!(p.addresses().await, [p.at(1)]);
    serves(p.at(1)).await;
    let e = lines("E ");
    assert!(matches!(&e[..], [e] if e.contains(&p.at(2).to_string())), "{e:?}");
    drop(busy);
    for _ in 0..12 {
        advance(Duration::from_secs(10)).await;
        settle().await;
    }
    refuses(p.at(2));
    p.address("Bridge0", "127.0.0.2");
    p.listens(&[p.at(1), p.at(2)]).await;
    serves(p.at(2)).await;
    assert_eq!(lines("I "), [format!("I HTTP: {}, {}", p.at(1), p.at(2))]);
}

// B5. Мутации: добавлять loopback; читать выбор → красный.
#[tokio::test(start_paused = true)]
async fn listen_fixed_serves_exactly_it() {
    let port = free_port();
    let p = unattached("127.0.0.3", Some(lo(2, port)), port).await;
    assert_eq!(lines("I "), [format!("I HTTP: {}", p.at(2))]);
    p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    p.listen.attach(p.ifaces.clone()).await;
    for _ in 0..2 {
        assert_eq!(p.addresses().await, [p.at(2)]);
        serves(p.at(2)).await;
        refuses(p.at(1));
        refuses(p.at(3));
        p.address("Bridge0", "127.0.0.3");
        settle().await;
    }
}

// Обратная сторона `publication_target`: порт панели — действующий и ждущий подтверждения — модулю не отдаётся ни
// публикацией, ни портом на WAN. Таблицы — настоящего `/proc`: свой сокет ядро сокетом модуля не считает.
// Мутации: сокеты процесса ядра — как модуля; новый порт на время ожидания не открыт → красный.
#[tokio::test]
async fn listen_panel_port_is_foreign_to_modules() {
    let p = panel("127.0.0.2").await;
    let d = TmpDir::new("listen-modules");
    let (mut w, ..) = crate::tunnel::world::test_world(&p.f, &d).await;
    w.proc = "/proc".into();
    let name: ModuleName = "hello".parse().unwrap();
    let mut manifest = crate::grant::manifest(&["ports", "publications"]);
    manifest.name = name.clone();
    let installed = Installed { manifest: Arc::new(manifest), dir: Default::default(), source: Source::Disk, bare: false, shell_pages: false };
    // Группа модуля — не группа ядра.
    let modules = Modules::fixed(vec![(installed, Some(i32::MAX))]);
    let (ports, publications) = (crate::testutil::ports_over(&w, modules.clone()), crate::testutil::publications_over(&w, modules));
    let claim = async |port: u16| {
        let port = port.try_into().unwrap();
        let open = ports.claim(&granted(), &name, PortKey { proto: Proto::Tcp, port }).await;
        let route = Route { path_prefix: "/".parse().unwrap(), target: Target::Port(port), long_uploads: false };
        let publish = publications.claim(&granted(), &name, "cloud".parse().unwrap(), vec![route]).await;
        (open.map(drop), publish.map(drop))
    };
    let new = free_port();
    let got = p.listen.change(data::Listen { port: new.try_into().unwrap(), interfaces: vec!["Bridge0".into()] }, p.at(1).into()).await;
    assert!(got.is_ok(), "{got:?}");
    for port in [p.port, new] {
        assert_eq!(claim(port).await, (Err(ports::Refusal::Listening), Err(publications::Refusal::Listening)), "{port}");
    }
    // Свободный порт берётся обоими: отказ выше — из-за слушателя.
    assert_eq!(claim(free_port()).await, (Ok(()), Ok(())));
}
