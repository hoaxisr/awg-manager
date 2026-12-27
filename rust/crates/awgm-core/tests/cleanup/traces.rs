use super::*;

// Следы модуля, файлов которого нет: интерфейс, отказанный прежним запуском, файл хука и
// право снимаются, снимается и туннель, записи которого нет; чужое цело. Мутации: без `unmark_all` →
// Wireguard9 остался; не искать туннели без записи → остался Wireguard7; право только у модулей на диске →
// осталось — красный.
#[tokio::test]
async fn cleanup_clears_traces_without_module() {
    let x = Cx::new("orphan").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    x.core_json(json!({"schema": 1, "exclusive": {"dns": "gone"}}));
    x.traces("aa", "Wireguard9");
    x.f.set_iface("Wireguard7", json!({"description": "[awgm:t-abcdef]"}));
    x.f.set_iface("Wireguard8", json!({"description": "дом"}));
    x.f.rule(r#""Wireguard9":{"no":true}"#, Reply::Status("занят"));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.mods().exists(), x.rights()), (Some(0), false, Value::Null), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E интерфейсы модулей не сняты: ") && l.contains("Wireguard9: ")), "{log}");
    assert_eq!((x.removals("Wireguard7"), x.removals("Wireguard8")), (1, 0), "{log}");

    x.f.clear_rules();
    x.f.clear();
    let file = write(x.t.join("root/opt/etc/ndm/netfilter.d/50-awgm-gone-x.sh"), "x");
    let (code, log) = x.cleanup().await;
    assert_eq!((code, file.exists()), (Some(0), false), "{log}");
    let writes: Vec<Value> = x.posts().into_iter().filter(|p| p.get("show").is_none() && !is_save(p)).collect();
    assert_eq!(writes, [json!({"interface": {"Wireguard9": {"no": true}}})], "{log}");
}

// Порты: по метке, с заявкой и без; правило человека, список и привязка целы, ни одной команды с `index`.
// Отказ NDMS — в журнале, остальное снято. Мутации: `unmark_all` порты не снимает; только по заявкам; снос
// списка; отказ не в журнале → красный.
#[tokio::test]
async fn cleanup_closes_ports_by_label() {
    let x = Cx::new("ports").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    x.core_json(json!({"schema": 1, "ports": {"tcp/2053": {"module": "aa", "on": ["PPPoE0"]}}}));
    let mut ssh = port_line("USER", "x", 22);
    ssh["description"] = "ssh".into();
    let bound = ("PPPoE0".to_owned(), "USER".to_owned());
    x.f.acl(|l, b| {
        *l = vec![ssh.clone(), port_line("USER", "aa", 2053), port_line("USER", "gone", 2054), port_line("OLD", "gone", 2055)];
        b.push(bound.clone());
    });
    x.f.rule("\"destination-port\":\"2054\"", Reply::Status("занят"));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.f.acl(|l, _| l.clone())), (Some(0), vec![ssh.clone(), port_line("USER", "gone", 2054)]), "{log}");
    assert!(log.lines().any(|l| l.starts_with("E порты модулей не закрыты: ") && l.contains("port-tcp-2054") && l.contains("занят")), "{log}");
    assert_eq!(serde_json::from_str::<Value>(&x.text("data/core.json")).unwrap().get("ports"), None, "{log}");
    x.f.clear_rules();
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.f.acl(|l, b| (l.clone(), b.clone()))), (Some(0), (vec![ssh], vec![bound])), "{log}");
    assert!(x.posts().iter().all(|p| !p.to_string().contains("index")), "{:?}", x.posts());
}

// Публикации: снимаются записи из `owned`, и без заявки тоже; чужая цела, даже с назначением на порт входа.
// Мутации: `unmark_all` публикаций не снимает; снимать все записи с нашим портом → красный.
#[tokio::test]
async fn cleanup_removes_owned_records_only() {
    let x = Cx::new("pubs").await;
    x.put("aa", awgm_proto::VERSION, NONE, |_| {});
    let route = json!([{"pathPrefix": "/", "target": {"port": 8080}}]);
    x.core_json(json!({"schema": 1, "publications": {"owned": ["cloud", "old"], "claims": {"cloud": {"aa": route}}}}));
    let ours = json!({"upstream": {"proto": "http", "upstream": "127.0.0.1", "port": "9009"}});
    x.f.proxies(|p| p.extend(["cloud", "old", "nas"].map(|n| (n.to_owned(), ours.clone()))));
    let (code, log) = x.cleanup().await;
    assert_eq!((code, x.f.proxies(|p| Value::Object(p.clone()))), (Some(0), json!({"nas": ours})), "{log}");
    assert_eq!(serde_json::from_str::<Value>(&x.text("data/core.json")).unwrap().get("publications"), None, "{log}");
}
