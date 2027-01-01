//! Автозамена: новый ключ туннелю, чей прежний Cloudflare не принимает (B68).

use super::*;

/// Регистрации туннеля: прежняя и новая.
pub(super) const OLD_KEY: &str = "tun-old";
pub(super) const NEW: &str = "new-1";

pub(super) fn old_account() -> WarpAccount {
    sample_acct(OLD_KEY, "tok-tun-old", [83u8; 32])
}

/// Туннель со своей регистрацией, которую Cloudflare больше не принимает; поиск идёт ключом основного слота.
pub(super) async fn deaf_module(name: &str) -> H {
    let h = auto_module(name, |_| true).await;
    let old = old_account();
    *h.dead_key.lock().unwrap() = old.public_key.clone();
    core_set(&h, SWAP_ID, |t| t["publicKey"] = json!(old.public_key));
    edit_disk(&h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["tunnelAccounts"] = json!([{"tunnelMode": "kernel", "tunnelId": SWAP_ID, "account": old}]);
    });
    h
}

/// Cloudflare: регистрации — `new-1`, `new-2`, …; снятие не удаётся, поэтому в `pendingRetire` видно, что
/// модуль снимает.
pub(super) fn registrar(h: &mut H) -> FetchServer {
    let n = AtomicUsize::new(0);
    FetchServer::install(h, move |req| match req["method"].as_str() {
        Some("POST") => {
            let n = n.fetch_add(1, Ordering::SeqCst) + 1;
            (200, reg_ok_json(&format!("new-{n}"), &format!("tok-new-{n}")))
        }
        _ => (500, String::new()),
    })
}

/// Cloudflare, принимающий и перенос лицензии WARP+.
pub(super) fn license_registrar(h: &mut H) -> FetchServer {
    FetchServer::install(h, |req| match req["method"].as_str() {
        Some("POST") => (200, reg_ok_json(NEW, "tok-new")),
        Some("GET") => (200, json!({"account_type": "limited", "warp_plus": true}).to_string()),
        Some("PUT") => (200, "{}".to_owned()),
        _ => (500, String::new()),
    })
}

/// Сколько раз модуль просил регистрацию.
pub(super) fn reg_calls(fetch: &FetchServer) -> usize {
    fetch.calls().iter().filter(|c| c["method"] == "POST").count()
}

/// Номера записей туннеля, с которыми ушёл новый ключ.
pub(super) fn key_puts(h: &H) -> Vec<usize> {
    let puts = put_bodies(h);
    (0..puts.len()).filter(|n| puts[*n]["interface"]["privateKey"].is_string()).collect()
}

/// Чьи регистрации где лежат: у туннеля, ждёт слова ядра, черновик, на снятие.
pub(super) type Fates = [Vec<String>; 4];

pub(super) fn fates(h: &H) -> Fates {
    let d: ModuleData = h.disk();
    let id = |a: &WarpAccount| a.id.clone();
    [
        d.tunnel_accounts.iter().map(|ta| id(&ta.account)).collect(),
        d.pending_rekeys.values().map(id).collect(),
        d.pending_create.iter().map(|p| id(&p.account)).collect(),
        d.pending_retire.iter().map(id).collect(),
    ]
}

pub(super) fn ids(own: &[&str], rekey: &[&str], draft: &[&str], retire: &[&str]) -> Fates {
    [own, rekey, draft, retire].map(|s| s.iter().map(|s| (*s).to_owned()).collect())
}

/// Туннель меняется, и модуль сверяет его, пока не станет `done`; срок — один на всё.
pub(super) async fn nudged(
    h: &H,
    events: &mut mpsc::UnboundedReceiver<Recorded>,
    what: &str,
    done: impl Fn() -> bool,
) {
    within(what, async {
        while !done() {
            changed(h, SWAP_ID);
            recv_timeout(events, what).await;
        }
    })
    .await;
}

// B68, B69: три сервера ответили поиску, а туннелю — ни один: одна регистрация, новый ключ — той же операцией
// на уже найденных серверах, без второго поиска; чужие поля прежние, прежняя запись — на снятие, а в журнале
// одна строка. Ключей и токенов нет ни в `/state`, ни в журнале. Мутация: искать заново / снять прежнюю до
// ответа ядра / не слать адрес сервера / без признака в истории → красный.
#[tokio::test]
async fn three_deaf_servers_bring_a_new_key() {
    let mut h = deaf_module("fv-rekey").await;
    core_set(&h, SWAP_ID, |t| t["interface"]["addresses"] = json!(["172.16.0.2/32", "fd00::2/128"]));
    let before = h.tunnels.lock().unwrap()[0].clone();
    let fetch = registrar(&mut h);
    let log = install_scout_lines(&h, &three_hits());
    logged("");
    let (m, mut events) = started_down(&h).await;
    let row = auto_end(&h, &mut events).await;
    assert_swapped(&row);
    let lines = awgm_proto::log::take_lines();
    assert_eq!(lines.iter().filter(|l| l.contains("получил новый ключ")).count(), 1, "{lines:?}");

    assert_eq!((scout_runs(&log).len(), reg_calls(&fetch)), (1, 1));
    assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], THREE[1], THREE[2], THREE[0]]));
    assert_eq!(key_puts(&h), [3]);
    assert_eq!(fates(&h), ids(&[NEW], &[], &[], &[OLD_KEY]));
    let account = h.disk::<ModuleData>().tunnel_accounts[0].account.clone();
    let now = h.tunnels.lock().unwrap()[0].clone();
    assert_eq!((&now["publicKey"], &now["state"]), (&json!(account.public_key), &json!("running")));
    let mut sent = put_bodies(&h)[3]["interface"].clone();
    assert_eq!(sent["privateKey"], account.private_key.as_str());
    sent.as_object_mut().unwrap().remove("privateKey");
    for (field, value) in sent.as_object().unwrap() {
        assert_eq!(*value, before["interface"][field], "{field}");
    }

    let items = swap_items(&h);
    assert_eq!((items.len(), &items[0]["newKey"], &items[0]["oldEndpoint"]), (1, &json!(true), &json!(OLD)));
    assert_eq!(row["swaps"][0]["newKey"], true);
    let state = h.get("/api/m/freevpn/state").await.1.to_string();
    let old = old_account();
    for secret in [&account.private_key, &account.token, &old.private_key, &old.token] {
        assert!(!state.contains(secret.as_str()), "секрет в /state");
        assert!(!lines.iter().any(|l| l.contains(secret.as_str())), "секрет в журнале");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B68: считаются разные серверы за весь обрыв, в том числе из разных операций: двух мало, а повтор — не третий.
// Третий замолчал — новый ключ идёт на следующую находку той же операции. Мутация: порог 2 /
// считать повторы / считать операцию отдельно → красный.
#[tokio::test]
async fn distinct_servers_are_counted_over_the_outage() {
    let mut h = deaf_module("fv-rekey-two").await;
    let fetch = registrar(&mut h);
    let two = three_hits()[..2].to_vec();
    let third = vec![three_hits()[2].clone(), two[0].clone()];
    install_scout_runs(&h, &[two.clone(), two, third]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    for _ in 0..2 {
        goes_down(&h, SWAP_ID);
        let row = auto_end(&h, &mut events).await;
        assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.not_connected", "{row}");
        assert_eq!(reg_calls(&fetch), 0);
    }
    search_after_sparse(&h, &mut events).await;
    assert_eq!(written_endpoints(&h)[4..], pairs("PUT", &[THREE[0], THREE[2], THREE[0]]));
    assert_eq!((reg_calls(&fetch), key_puts(&h)), (1, vec![6]));
    assert_eq!(m.stop().await, exit::OK);
}

/// Серии провалов до следующего редкого поиска и сам поиск.
pub(super) async fn search_after_sparse(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>) -> Value {
    core_set(h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    // Итог последней смены ставит первая серия, и срок до поиска окончателен только с неё.
    loop {
        let left = auto_row(h, SWAP_ID).await["nextIn"].as_u64().expect("поиск будет");
        if left <= 1 {
            break;
        }
        let mut reads = h.hits("GET", "/tunnels");
        check_event(h, SWAP_ID, CheckEvent::Failed);
        settled(h, &mut reads, 1).await;
    }
    while events.try_recv().is_ok() {}
    check_event(h, SWAP_ID, CheckEvent::Failed);
    auto_end(h, events).await
}

/// Три операции подряд: сервер ставится, туннель с ним соединяется, а потом ложится — `fall` говорит как.
/// Отвечает, с новым ли ключом ушёл сервер четвёртой.
async fn falls_three_times(name: &str, own_key: bool, fall: impl Fn(&mut Value)) -> bool {
    let mut h = deaf_module(name).await;
    h.dead_key.lock().unwrap().clear();
    if own_key {
        // Свободных ключей нет: поиск идёт ключом самого туннеля.
        edit_disk(&h, |d| {
            for slot in ["account", "scanAccount"] {
                d.as_object_mut().unwrap().remove(slot);
            }
        });
    }
    let fetch = registrar(&mut h);
    let runs: Vec<_> = (1..5).map(|n| vec![scout_hit(&format!("162.159.193.{n}:2408"), 20, "FRA", "DE")]).collect();
    install_scout_runs(&h, &runs);
    let (m, mut events) = started_down(&h).await;
    assert_swapped(&auto_end(&h, &mut events).await);
    for _ in 1..3 {
        core_set(&h, SWAP_ID, &fall);
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        assert_swapped(&auto_end(&h, &mut events).await);
    }
    core_set(&h, SWAP_ID, &fall);
    let mut reads = h.hits("GET", "/tunnels");
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    settled(&h, &mut reads, 1).await;
    core_set(&h, SWAP_ID, |t| (t["state"], t["stale"]) = (json!("starting"), json!(false)));
    search_after_sparse(&h, &mut events).await;
    assert_eq!(put_bodies(&h).len(), 4, "{name}");
    let renewed = key_puts(&h) == [3];
    assert_eq!(reg_calls(&fetch), usize::from(renewed), "{name}");
    assert_eq!(m.stop().await, exit::OK);
    renewed
}

// B68: сервер поставлен, а потом проверка снова провалена — он тоже в счёт. Не в счёт: связь есть (переехал,
// без WARP), правку ядро не применило, а поиск шёл ключом самого туннеля — тогда ключ годен. Мутация: считать
// любой провал / не смотреть, чьим ключом искали → красный.
#[tokio::test]
async fn only_servers_without_link_are_counted() {
    let down = |cause: &'static str| move |t: &mut Value| set_check(t, "down", Some(cause));
    assert!(falls_three_times("fv-rekey-fall", false, down("no_link")).await);
    assert!(!falls_three_times("fv-rekey-own", true, down("no_link")).await, "ключ туннеля");
    for cause in ["skipped_place", "not_warp"] {
        assert!(!falls_three_times(&format!("fv-rekey-{cause}"), false, down(cause)).await, "{cause}");
    }
    let refused = |field: &'static str, value: Value| {
        move |t: &mut Value| {
            set_check(t, "down", Some("no_link"));
            t[field] = value.clone();
        }
    };
    assert!(!falls_three_times("fv-rekey-error", false, refused("state", json!("error"))).await, "state");
    assert!(!falls_three_times("fv-rekey-stale", false, refused("stale", json!(true))).await, "stale");
}

// B68: новый ключ не помог — второго за этот обрыв нет, сколько бы серверов ни молчало; туннель ожил и лёг
// снова — это другой обрыв. Мутация: не помнить полученный / помнить и после обрыва → красный.
#[tokio::test]
async fn one_new_key_per_outage() {
    let mut h = auto_module("fv-rekey-once", |_| false).await;
    let fetch = registrar(&mut h);
    let more: Vec<_> = (1..4).map(|n| scout_hit(&format!("162.159.193.{n}:2408"), 20, "FRA", "DE")).collect();
    install_scout_runs(&h, &[three_hits(), more]);
    let (m, mut events) = started_down(&h).await;
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.not_connected", "{row}");
    assert_eq!(key_puts(&h), [3]);
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!((put_bodies(&h).len(), reg_calls(&fetch)), (9, 1));

    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    verdict_is(&h, &mut events, "not_working").await;
    while auto_row(&h, SWAP_ID).await.get("nextIn").is_some() {
        recv_timeout(&mut events, "обрыв кончился").await;
    }
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(reg_calls(&fetch), 2);
    assert_eq!(fates(&h)[0], ["new-2"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: у туннеля с новым ключом адрес прежний, а занят он другим туннелем — свободный; лицензия WARP+
// переносится, как при создании. Мутация: адрес всегда прежний / донор — всегда основной слот → красный.
#[tokio::test]
async fn new_key_keeps_license_and_frees_the_address() {
    let mut h = deaf_module("fv-rekey-addr").await;
    let mut other = own_warp_tunnel("162.159.192.7:2408");
    other["id"] = json!("t-samadr");
    other["publicKey"] = json!("другой ключ");
    h.tunnels.lock().unwrap().as_array_mut().unwrap().push(other);
    core_set(&h, SWAP_ID, |t| t["interface"]["addresses"] = json!(["172.16.0.2/32", "fd00::2/128"]));
    edit_disk(&h, |d| {
        let old = &mut d["tunnelAccounts"][0]["account"];
        (old["license"], old["warpPlus"]) = (json!("LIC-TUN"), json!(true));
    });
    let fetch = license_registrar(&mut h);
    install_scout_lines(&h, &three_hits());
    let (m, mut events) = started_down(&h).await;
    assert_swapped(&auto_end(&h, &mut events).await);
    let [n] = key_puts(&h)[..] else { panic!("новый ключ — не одной записью") };
    assert_eq!(put_bodies(&h)[n]["interface"]["addresses"], json!(["172.16.0.3/32", "fd00::2/128"]));
    let put = fetch.calls().into_iter().find(|c| c["method"] == "PUT").expect("перенос лицензии");
    assert!(put["body"].as_str().unwrap().contains("LIC-TUN"));
    let account = h.disk::<ModuleData>().tunnel_accounts[0].account.clone();
    assert_eq!((account.license.as_str(), account.warp_plus, account.address_v4.as_str()), ("LIC-TUN", true, "172.16.0.3"));
    assert_eq!(m.stop().await, exit::OK);
}
