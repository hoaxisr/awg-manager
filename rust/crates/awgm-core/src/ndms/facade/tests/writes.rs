//! Тесты записи: сохранение, отказы, отмена.

use super::*;

#[tokio::test]
async fn rci_b2_write_success_requests_save_map_kept() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    // Карта чистая и свежая: без записи snapshot списка не спрашивает.
    within(r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
    assert_eq!(f.gets(), 1);
    assert_eq!(*r.ndms.saver().status().borrow(), SaveStatus::Idle);
    r.ndms.write(&json!({"interface":{"OpkgTun14":{}}}), tolerate_none).await.unwrap();
    pending(&r.ndms).await;
    map_kept(&r.ndms, &f).await;
}

// Мутация: заказ только на Ok → Pending не наступает, красный.
#[tokio::test]
async fn rci_b2_write_status_error_requests_save_map_kept() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    f.set(Mode::StatusError);
    match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
        Err(WriteError::Status { failures, .. }) => assert_eq!(failures, vec!["boom"]),
        other => panic!("{other:?}"),
    }
    pending(&r.ndms).await;
    map_kept(&r.ndms, &f).await;
}

// Мутация: заказ только при ответе (`?` до заказа) → красный.
#[tokio::test]
async fn rci_b2_write_transport_timeout_requests_save_map_kept() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    f.set(Mode::Silent);
    match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
        Err(WriteError::Transport(RciError::Timeout { .. })) => {}
        other => panic!("{other:?}"),
    }
    pending(&r.ndms).await;
    f.set(Mode::Ok);
    map_kept(&r.ndms, &f).await;
}

#[tokio::test]
async fn rci_b2_write_lost_requests_save_map_kept() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    f.set(Mode::HangUp);
    match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
        Err(WriteError::Transport(RciError::Lost { .. })) => {}
        other => panic!("{other:?}"),
    }
    pending(&r.ndms).await;
    map_kept(&r.ndms, &f).await;
}

#[tokio::test]
async fn rci_b2_write_batch_partial_failure_requests_save() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    f.set(Mode::BatchPartial);
    match r.ndms.write_batch(&[json!({"a":{}}), json!({"b":{}})], tolerate_none).await {
        Err(WriteError::Batch { failures, .. }) => assert_eq!(failures, vec![(1, "boom".to_owned())]),
        other => panic!("{other:?}"),
    }
    pending(&r.ndms).await;
    map_kept(&r.ndms, &f).await;
}

// Решение владельца 20.12: отказ NDMS на записи — одна W-строка фасада с текстом NDMS;
// терпимый отказ и сбой транспорта (не отказ NDMS) — без W.
// Мутация: без журнала в write (или в write_batch) → красный.
#[tokio::test]
async fn rci_b1_rejection_logged_once_as_warn() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    let warns = || crate::log::take_lines().into_iter().filter(|l| l.contains("boom")).collect::<Vec<_>>();
    warns();
    f.set(Mode::StatusError);
    r.ndms.write(&json!({"interface":{}}), tolerate_none).await.unwrap_err();
    let w = warns();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].starts_with("W "), "{w:?}");
    pub(super) fn boom(m: &str) -> bool {
        m == "boom"
    }
    r.ndms.write(&json!({"interface":{}}), boom).await.unwrap();
    assert_eq!(warns(), Vec::<String>::new(), "терпимый отказ в W");
    f.set(Mode::BatchPartial);
    r.ndms.write_batch(&[json!({"a":{}}), json!({"b":{}})], tolerate_none).await.unwrap_err();
    assert_eq!(warns().len(), 1);
    f.set(Mode::HangUp);
    r.ndms.write(&json!({"interface":{}}), tolerate_none).await.unwrap_err();
    assert!(!crate::log::take_lines().iter().any(|l| l.starts_with("W ")), "сбой транспорта в W");
}

// Батч с несколькими отказами — одна W-строка со всеми отказами (`[i] msg; [j] msg`).
#[tokio::test]
async fn rci_b1_batch_rejections_one_warn_line() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    crate::log::take_lines();
    f.set(Mode::BatchTwoRejected);
    r.ndms.write_batch(&[json!({"a":{}}), json!({"b":{}}), json!({"c":{}})], tolerate_none).await.unwrap_err();
    let w: Vec<_> = crate::log::take_lines().into_iter().filter(|l| l.contains("отклонена")).collect();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("[0] boom; [2] bang"), "{w:?}");
}

// Отменённая запись могла уйти в NDMS: заказ — и на отмене.
#[tokio::test]
async fn rci_b2_cancelled_write_requests_save_map_kept() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    f.set(Mode::Silent);
    let body = json!({"interface":{}});
    let w = r.ndms.write(&body, tolerate_none);
    assert!(tokio::time::timeout(Duration::from_millis(50), w).await.is_err());
    pending(&r.ndms).await;
    f.set(Mode::Ok);
    map_kept(&r.ndms, &f).await;
}

/// Журнал ядра — только через `log` (уровень в начале строки, P4 подменит приёмник в одном
/// месте); печать в stderr — в самом `log.rs` и один раз в `main.rs`, итог выхода.
// Мутация: `eprintln!` вместо `log::warn` в любом прод-файле → красный.
#[test]
fn log_eprintln_only_in_log_and_main_exit() {
    let mut found = Vec::new();
    for (rel, code) in prod_sources() {
        let n = code.matches("eprintln!").count() + code.matches("io::stderr()").count();
        let allowed = match rel.as_str() {
            "log.rs" | "main.rs" => 1,
            _ => 0,
        };
        if n != allowed {
            found.push((rel, n));
        }
    }
    assert!(found.is_empty(), "печать мимо log: {found:?}");
}

#[test]
fn rci_post_checked_called_only_from_facade_and_cli() {
    let mut found = Vec::new();
    let mut saw_facade = false;
    for (rel, code) in prod_sources() {
        for needle in ["post_checked(", "post_batch_checked("] {
            if !code.contains(needle) {
                continue;
            }
            match rel.as_str() {
                "ndms/write.rs" | "ndms/save.rs" | "cli.rs" => {}
                f if f == "ndms/facade.rs" || f.starts_with("ndms/facade/") => saw_facade = true,
                _ => found.push((rel.clone(), needle)),
            }
        }
    }
    assert!(saw_facade, "сканер не видит фасад");
    assert!(found.is_empty(), "запись мимо фасада: {found:?}");
}

// Мутация: значения всех листьев в строке → ключ в журнале, красный.
#[tokio::test]
async fn rci_write_logs_paths_bools_no_secrets() {
    let c = chan().await;
    crate::log::take_lines();
    let n = &c.r.ndms;
    // Тела — формы tunnel/own/forms.rs (private_key, up, default_route, no_ip_global).
    n.write(&json!({"interface":{"Wireguard2":{"wireguard":{"private-key":"SECRETKEY="}}}}), tolerate_none).await.unwrap();
    n.write(&json!({"interface":{"Wireguard2":{"up":true}}}), tolerate_none).await.unwrap();
    n.write(&json!({"ip":{"route":{"default":true,"interface":"GigabitEthernet0/Vlan2"}}}), tolerate_none).await.unwrap();
    n.write_batch(&[json!({"interface":{"Wireguard2":{"up":false}}}), json!({"parse":"interface Wireguard2 no ip global"})], tolerate_none)
        .await
        .unwrap();
    n.write(&json!({"parse":"interface Wireguard2 wireguard peer AAA= preshared-key SECRETPSK"}), tolerate_none).await.unwrap();
    c.f.rule("import", Reply::Raw(r#"{"interface":{"wireguard":{"import":{"created":""}}}}"#));
    let conf = b"[Interface]\nPrivateKey = SECRETCONF\n";
    n.import_wireguard(conf, "s.conf", wg, &n.creation_flight().await).await.unwrap_err();
    let all = crate::log::take_lines();
    let posts: Vec<&str> = all.iter().map(String::as_str).filter(|l| l.starts_with("I ndms: POST ")).collect();
    assert_eq!(
        posts,
        vec![
            "I ndms: POST interface.Wireguard2.wireguard.private-key",
            "I ndms: POST interface.Wireguard2.up=true",
            "I ndms: POST ip.route.default=true,ip.route.interface=GigabitEthernet0/Vlan2",
            "I ndms: POST interface.Wireguard2.up=false,parse=interface Wireguard2 no ip global",
            "I ndms: POST parse",
            "I ndms: POST interface.wireguard.import",
        ]
    );
    let b64 = awgm_proto::keys::base64(conf);
    for l in &all {
        assert!(!l.contains("SECRET") && !l.contains(&b64) && !l.contains("s.conf"), "{l}");
    }
}

// R092: пиры записи — из настроек роутера. Незнакомая форма или нет самой записи — ошибка, а не «пиров нет»:
// лишний пир остался бы навсегда. Мутации: незнакомое — пустой список; отказ у самой записи не смотрят → красный.
#[tokio::test]
async fn peer_keys_refuse_unknown_form() {
    for (rc, want) in [
        (r#"{"Wireguard2":{"wireguard":{"peer":[{"key":"A"},{"key":"B"}]}}}"#, Some(vec!["A", "B"])),
        (r#"{"Wireguard2":{}}"#, Some(vec![])),
        (r#"{"Wireguard2":{"wireguard":{"peer":{"A":{}}}}}"#, None),
        (r#"{"Wireguard2":{"wireguard":{"peer":[{"public-key":"A"}]}}}"#, None),
        (r#"{"Wireguard3":{}}"#, None),
        (r#"{"Wireguard2":{"status":[{"status":"error","message":"no"}]}}"#, None),
    ] {
        let c = chan_wg2().await;
        c.f.get_rule("/rci/show/rc/interface/", Reply::Raw(rc));
        let got = c.r.ndms.peer_keys("Wireguard2").await.ok();
        assert_eq!(got, want.map(|k| k.into_iter().map(str::to_owned).collect::<Vec<_>>()), "{rc}");
    }
}

fn deny_body() -> Value {
    json!({"ip":{"policy":{"Policy0":{"permit":{"global":true,"interface":"OpkgTun10","no":true}}}}})
}

// Мутация: `write_unsaved` заказывает сохранение → красный.
#[tokio::test]
async fn write_unsaved_requests_no_save() {
    let c = chan().await;
    c.r.ndms.write_unsaved(&deny_body(), tolerate_none).await.unwrap();
    // Остановка сохраняет всё заказанное: POST сохранения виден, если заказ был.
    within(c.r.shutdown()).await.unwrap();
    assert_eq!(c.f.posts(), [deny_body()]);
}

// Мутация: `write_unsaved` мимо учёта `inflight` → остановка не ждёт записи, красный.
#[tokio::test]
async fn write_unsaved_holds_shutdown() {
    let c = chan().await;
    c.f.rule("permit", Reply::Delay(Duration::from_millis(300), Box::new(Reply::Ok)));
    let n = c.r.ndms.clone();
    let write = tokio::spawn(async move { n.write_unsaved(&deny_body(), tolerate_none).await.map(drop) });
    within(c.f.wait_post(&deny_body())).await;
    within(c.r.ndms.close()).await.unwrap();
    assert!(write.is_finished(), "остановка не дождалась записи");
    within(write).await.unwrap().unwrap();
}

// Сквозной: команда снятия → фейк → чтение. Мутация: другой путь GET → красный.
#[tokio::test]
async fn policies_read_follows_writes() {
    let c = chan().await;
    assert_eq!(c.r.ndms.policies().await.unwrap(), []);
    c.f.set_iface("OpkgTun10", json!({"global": true}));
    let allow = json!({"ip":{"policy":{"Policy0":{"permit":{"global":true,"interface":"OpkgTun10","order":0}}}}});
    c.r.ndms.write_unsaved(&allow, tolerate_none).await.unwrap();
    assert_eq!(c.r.ndms.policies().await.unwrap()[0].permits, ["OpkgTun10"]);
    c.r.ndms.write_unsaved(&deny_body(), tolerate_none).await.unwrap();
    assert!(c.r.ndms.policies().await.unwrap()[0].permits.is_empty());
}
