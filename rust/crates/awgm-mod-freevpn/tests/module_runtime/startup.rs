//! Обвязка модуля: старт, отказы, манифест.

use super::*;

// Каркас подключён: старт, отказы, остановка и коды выхода.
#[tokio::test]
async fn freevpn_is_wired() {
    wired(async || H::new("fv-wired").await.rig, run, "/api/m/freevpn/state").await;
}

// Мутация: `api::router` без `routes::same_version` → красный.
#[tokio::test]
async fn freevpn_refuses_a_foreign_core() {
    let writes = [
        ("account/register", ""),
        ("account/import", r#"{"raw":"x"}"#),
        ("account/license", r#"{"license":"x"}"#),
        ("account/address", r#"{"address":"172.16.0.9"}"#),
        ("account/delete", ""),
        ("apply", r#"{"action":"create","mode":"kernel","endpoint":"162.159.192.1:2408","protocol":"awg"}"#),
        ("export", "{}"),
        ("config", r#"{"excludeColos":["WAW"]}"#),
        ("autoswap", r#"{"tunnelId":"t-aaaaaa","enabled":false}"#),
        ("proton/connect", ""),
        ("proton/import", r#"{"confs":["x"]}"#),
        ("proton/refresh", ""),
        ("proton/delete", ""),
        ("scan/start", "{}"),
        ("scan/stop", ""),
        ("find-junk/start", "{}"),
        ("find-junk/stop", ""),
        ("find-junk/apply", "{}"),
        ("masking", "{}"),
        ("get-warp/start", "{}"),
        ("get-warp/stop", ""),
    ]
    .map(|(path, body)| (format!("/api/m/freevpn/{path}"), body));
    let writes: Vec<_> = writes.iter().map(|(path, body)| ("POST", &**path, *body)).chain([("GET", "/api/m/freevpn/card", "")]).collect();
    let h = H::new("fv-foreign").await;
    foreign_core(&h.rig, h.started().await, "/api/m/freevpn/state", &writes).await;
}

// Туннели читаются до `ready`. Мутация: `ready` до сведения → красный.
#[tokio::test]
async fn freevpn_b1_reads_tunnels_before_ready() {
    let h = H::new("fv-b1").await;
    let m = h.started().await;
    assert_eq!(h.requests()[..3], ["GET /events", "GET /tunnels", "POST /ready"]);
    assert_eq!(m.stop().await, exit::OK);
}

// Битый или более новый файл данных -> выход 78, файл не тронут, к ядру не подключается.
#[tokio::test]
async fn freevpn_b8_corrupt_or_newer_data_exits_78_untouched() {
    let cases = [(r#"{"schema":1,"owned":"#, "строка 1"), (r#"{"schema":2}"#, "schema 2")];
    refuses_bad_data(&H::new("fv-b8").await.rig, run, &cases).await;
}

// Сведение на старте: ядро не отдало туннели -> 75; данные не записались -> 78.
#[tokio::test]
async fn freevpn_b10_failed_converge_exit_codes() {
    let init = ModuleData {
        owned: vec!["t-gone22".into()],
        ..ModuleData::default()
    };
    for (name, status, mode, code) in [
        ("fv-b10c", 500, 0o700, exit::CORE_GONE),
        ("fv-b10d", 200, 0o500, exit::CONFIG),
    ] {
        let h = H::new(name).await;
        h.fake.rule("GET", "/tunnels", status, json!([]));
        h.seed(&init);
        let dir = h.d.join("data");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        let got = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.spawn().task).await;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(got.expect("таймаут выхода на сведении").unwrap(), code, "{name}");
    }
}

// Манифест валиден и совпадает с кодом, пункт меню ведёт на страницу модуля.
#[test]
fn freevpn_manifest_matches_code() {
    let raw = include_bytes!("../../manifest.json");
    let m = Manifest::parse(&stamp(raw, VERSION).unwrap()).unwrap();
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert_eq!(
        m.executors,
        [Executor {
            name: "warpscout".into(),
            path: "bin/awgm-warpscout".into(),
        }]
    );
    assert_eq!(m.resources, [RESOURCE_STATE, "freevpn.card"]);
    assert_eq!(m.streams, [STREAM_SCAN, STREAM_FIND_JUNK, STREAM_GET_WARP]);
    assert_eq!(
        m.menu,
        [MenuItem {
            section: Section::Shell(ShellSection::Internet),
            id: "freevpn".into(),
            href: "/free-vpn".into(),
            label: L10n {
                ru: "Бесплатные VPN".into(),
                en: "Free VPN".into(),
            },
            order: 300,
        }]
    );
    assert_eq!(m.title, m.menu[0].label, "модуль и страница зовутся одинаково");
    assert!([&m.description.ru, &m.description.en].iter().all(|d| d.contains("WARP") && d.contains("ProtonVPN")));
    assert_eq!(m.ui.routes, ["/free-vpn"]);
    assert_eq!(
        m.capabilities,
        [
            Capability::TunnelsRead,
            Capability::TunnelsWrite,
            Capability::NdmsRead,
        ]
    );
    assert_eq!(m.schema, DATA_SCHEMA_VERSION);
}
