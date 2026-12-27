use super::*;
use crate::api::{self, tests::sample_account, tests::test_state};
use crate::data::{HISTORY_MAX, HISTORY_SPARE, ModuleData, SwapLog};
use awgm_devkit::rig::ask;
use awgm_proto::testkit::{FakeCore, assert_card};
use serde_json::{Value, json};

const CARD: &str = "/api/m/freevpn/card";

fn tunnel(id: &str, name: &str, check: &str) -> Value {
    let mut t: Value =
        serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = json!(id);
    t["name"] = json!(name);
    t["check"]["state"] = json!(check);
    t
}

async fn own(st: &St, ids: &[&str]) {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    st.update(move |d| {
        for id in ids {
            d.mark_owned(id);
        }
        Ok(())
    })
    .await
    .unwrap();
}

fn publications(fake: &FakeCore) -> Vec<String> {
    fake.requests()
        .iter()
        .filter(|r| r.path == "/events" && r.body["resource"] == RESOURCE)
        .map(|r| r.body["reason"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn row(ru: &str, en: &str, value: (&str, &str), tone: &str) -> Value {
    json!({"label": {"ru": ru, "en": en}, "value": {"ru": value.0, "en": value.1}, "tone": tone})
}

fn named(name: &str, value: (&str, &str), tone: &str) -> Value {
    json!({"label": name, "value": {"ru": value.0, "en": value.1}, "tone": tone})
}

// Мутации: чужой туннель в строки; старую смену в счёт; другое слово состояния → красный.
#[tokio::test]
async fn card_shape() {
    let (_dir, fake, st) = test_state("fv-card").await;
    let app = api::router(st.clone());
    let (s, v) = ask(app.clone(), "GET", CARD, "").await;
    let none = row("Туннели", "Tunnels", ("Туннелей нет", "No tunnels"), "off");
    assert_eq!((s, v), (200, json!({"rows": [none]})));

    let mut off = tunnel("t-cccccc", "WARP AMS", "ok");
    off["enabled"] = json!(false);
    fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel("t-aaaaaa", "WARP HEL", "ok"),
            tunnel("t-bbbbbb", "WARP FRA", "down"),
            off,
            tunnel("t-ffffff", "Чужой", "ok"),
        ]),
    );
    own(&st, &["t-aaaaaa", "t-bbbbbb", "t-cccccc"]).await;
    let mut rows = vec![
        named("WARP HEL", ("Работает", "Working"), "ok"),
        named("WARP FRA", ("Сервер переехал", "Server moved"), "err"),
        named("WARP AMS", ("Выключен", "Off"), "off"),
    ];
    let (_, v) = ask(app.clone(), "GET", CARD, "").await;
    assert_eq!(v, json!({"rows": rows}), "без туннелей WARP замены нет");

    st.auto().own.insert("t-aaaaaa".into(), "162.159.192.1:2408".into());
    let now = u64::try_from(unix_now()).unwrap();
    st.update(move |d| {
        let swap = |at: u64| {
            json!({"at": at, "auto": true, "oldEndpoint": "a:1", "newEndpoint": "b:2"})
        };
        let log = json!({"total": 2, "items": [swap(now - 90_000), swap(now - 60)]});
        d.swaps.insert("t-aaaaaa".into(), serde_json::from_value(log).unwrap());
        Ok(())
    })
    .await
    .unwrap();
    let swap = |ru: &str, en: &str| {
        json!({"label": {"ru": "Замена сервера", "en": "Server change"}, "value": {"ru": ru, "en": en}})
    };
    rows.push(swap("Включена, замен за сутки: 1", "On, changes in 24 hours: 1"));
    let (_, v) = ask(app.clone(), "GET", CARD, "").await;
    assert_eq!(v, json!({"rows": rows}));

    st.update(|d| {
        d.autoswap_off.insert("t-aaaaaa".into());
        Ok(())
    })
    .await
    .unwrap();
    let (_, v) = ask(app, "GET", CARD, "").await;
    assert_eq!(v["rows"][3], swap("Выключена, замен за сутки: 1", "Off, changes in 24 hours: 1"));
}

// Мутация: другая ветка `status` → красный.
#[test]
fn card_status_words_of_the_page() {
    let with = |state: &str, check: &str, last: Value, searching: bool| {
        let mut t = tunnel("t-aaaaaa", "x", check);
        t["state"] = json!(state);
        t["check"]["last"] = last;
        status(&serde_json::from_value(t).unwrap(), searching).0
    };
    let fail = |cause: &str| json!({"at": 1, "ok": false, "cause": cause});
    let ok = json!({"at": 1, "ok": true});
    for (got, want) in [
        (with("error", "ok", Value::Null, false), "Ошибка"),
        (with("running", "failing", Value::Null, false), "Работает"),
        (with("running", "waiting", Value::Null, false), "Проверяем"),
        (with("running", "waiting", Value::Null, true), "Меняем сервер"),
        (with("running", "down", fail("no_link"), true), "Меняем сервер"),
        (with("running", "down", ok, false), "Проверяем"),
        (with("running", "down", fail("not_warp"), false), "WARP не работает"),
        (with("running", "down", fail("no_link"), false), "Нет связи"),
        (with("running", "paused", fail("no_link"), false), "Ждёт интернета"),
        (with("running", "paused", Value::Null, false), "Работает"),
        (with("starting", "off", Value::Null, false), "Подключается"),
    ] {
        assert_eq!(got, want);
    }
}

// Мутации: ключ, токен, лицензия или адрес в строке; убрать `fit` → красный.
#[tokio::test]
async fn card_carries_no_secrets() {
    let (_dir, fake, st) = test_state("fv-card-secrets").await;
    let ids: Vec<String> = (0..10).map(|n| format!("t-aaaaa{}", char::from(b'a' + n))).collect();
    let tunnels: Vec<Value> = ids.iter().map(|id| tunnel(id, "WARP", "ok")).collect();
    fake.rule("GET", "/tunnels", 200, json!(tunnels));
    let mut account = sample_account("acc-card");
    account.license = "lic-card-secret".into();
    let secrets = [account.token.clone(), account.private_key.clone(), account.license.clone()];
    own(&st, &ids.iter().map(String::as_str).collect::<Vec<_>>()).await;
    st.update(move |d: &mut ModuleData| {
        d.account = Some(account);
        Ok(())
    })
    .await
    .unwrap();
    st.auto().own.insert(ids[0].clone(), "162.159.192.1:2408".into());
    let (s, v) = ask(api::router(st), "GET", CARD, "").await;
    assert_eq!(s, 200, "{v}");
    let t = &tunnels[0];
    let shared = [&t["peer"]["publicKey"], &t["peer"]["endpoint"], &t["interface"]["addresses"][0]];
    let mut all: Vec<&str> = shared.iter().map(|s| s.as_str().unwrap()).collect();
    all.extend(secrets.iter().map(String::as_str));
    all.extend(["162.159.192.1", "172.16.0.2"]);
    assert_card(&v, &all);
    assert_eq!(v["rows"][6], json!({"label": {"ru": "Ещё", "en": "More"}, "value": "4"}));
    assert_eq!(v["rows"][7]["label"]["ru"], "Замена сервера");
}

fn swap_log(records: &[(u64, bool)]) -> SwapLog {
    let items: Vec<Value> = records
        .iter()
        .map(|(at, unsure)| {
            json!({"at": at, "auto": true, "oldEndpoint": "a:1", "newEndpoint": "b:2", "unsure": unsure})
        })
        .collect();
    serde_json::from_value(json!({"total": items.len(), "items": items})).unwrap()
}

/// Значение строки замены при такой истории единственного туннеля WARP.
async fn swap_row(records: Vec<(u64, bool)>) -> Value {
    let (_dir, fake, st) = test_state("fv-card-swaps").await;
    fake.rule("GET", "/tunnels", 200, json!([tunnel("t-aaaaaa", "WARP", "ok")]));
    own(&st, &["t-aaaaaa"]).await;
    st.auto().own.insert("t-aaaaaa".into(), "162.159.192.1:2408".into());
    st.update(move |d| {
        d.swaps.insert("t-aaaaaa".into(), swap_log(&records));
        Ok(())
    })
    .await
    .unwrap();
    let (_, v) = ask(api::router(st), "GET", CARD, "").await;
    v["rows"][1]["value"]["ru"].clone()
}

// B80. Мутации: считать `unsure`; не ставить `+` на полной истории; ставить его при старой записи в
// ней; считать «сутки» по отставшим часам → красный.
#[tokio::test]
async fn card_swaps_of_a_day() {
    let now = u64::try_from(unix_now()).unwrap();
    let young = |n: usize| vec![(now - 60, false); n];
    let full = HISTORY_MAX + HISTORY_SPARE;
    assert_eq!(swap_row(vec![(now - 60, false), (now - 30, true)]).await, "Включена, замен за сутки: 1");
    assert_eq!(swap_row(young(full - 1)).await, format!("Включена, замен за сутки: {}", full - 1));
    assert_eq!(swap_row(young(full)).await, format!("Включена, замен за сутки: {full}+"));
    let mut old = young(full);
    old[0].0 = now - 90_000;
    assert_eq!(swap_row(old).await, format!("Включена, замен за сутки: {}", full - 1));
    assert_eq!(swap_row(vec![(now + 3600, false)]).await, "Включена");
}

// B80. Мутация: брать `is_active` вместо `phase` → красный.
#[tokio::test]
async fn card_quiet_search_is_not_shown() {
    let (_dir, fake, st) = test_state("fv-card-quiet").await;
    fake.rule("GET", "/tunnels", 200, json!([tunnel("t-aaaaaa", "WARP", "waiting")]));
    own(&st, &["t-aaaaaa"]).await;
    let word = async || ask(api::router(st.clone()), "GET", CARD, "").await.1["rows"][0]["value"]["ru"].clone();
    {
        let book = &mut st.auto().book;
        book.failed("t-aaaaaa", "a:1");
        book.start_next();
        book.key_turn("t-aaaaaa", true, true);
    }
    assert_eq!(word().await, "Меняем сервер");
    // Второй раз за обрыв свободного ключа нет: поиск идёт молча.
    st.auto().book.key_turn("t-aaaaaa", true, true);
    assert_eq!(word().await, "Проверяем");
}

// B80. Мутация: отказ ядра отдавать пустой карточкой → красный.
#[tokio::test]
async fn card_without_tunnels_of_the_core_is_an_error() {
    let (_dir, fake, st) = test_state("fv-card-down").await;
    fake.rule("GET", "/tunnels", 500, json!({"code": "internal", "message": "нет"}));
    let (status, v) = ask(api::router(st), "GET", CARD, "").await;
    assert_eq!((status, &v["code"]), (503, &json!("unavailable")), "{v}");
}

// B80. Мутация: не укорачивать имя → красный.
#[tokio::test]
async fn card_cuts_a_long_name() {
    let (_dir, fake, st) = test_state("fv-card-long").await;
    fake.rule("GET", "/tunnels", 200, json!([tunnel("t-aaaaaa", &"я".repeat(256), "ok")]));
    own(&st, &["t-aaaaaa"]).await;
    let (_, v) = ask(api::router(st), "GET", CARD, "").await;
    assert_card(&v, &[]);
    assert_eq!(v["rows"][0]["label"], json!(format!("{}…", "я".repeat(127))));
    assert_eq!(v["rows"][0]["value"]["ru"], "Работает");
}

// B80. Мутации: карточка на любую причину; не публиковать её вовсе; публиковать на чужой туннель, на
// удаление или на сверку часов без перемен → счёт не тот.
#[tokio::test]
async fn card_invalidated_on_change() {
    let (_dir, fake, st) = test_state("fv-card-events").await;
    own(&st, &["t-aaaaaa"]).await;
    st.auto().own.insert("t-aaaaaa".into(), "162.159.192.1:2408".into());
    publish_state(&st, "ready").await;
    for reason in ["iface_changed", "scan_finished", "find_junk_stage", "account_license", "proton_clock_ok"] {
        publish_state(&st, reason).await;
    }
    assert_eq!(publications(&fake), ["ready"]);

    let body = r#"{"tunnelId":"t-aaaaaa","enabled":false}"#;
    let (s, v) = ask(api::router(st.clone()), "POST", "/api/m/freevpn/autoswap", body).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(publications(&fake), ["ready", "autoswap_switched"]);

    let id = |id: &str| id.parse().unwrap();
    on_event(&st, &CoreEvent::TunnelChanged { id: id("t-ffffff") }).await;
    on_event(&st, &CoreEvent::TunnelDeleted { id: id("t-aaaaaa") }).await;
    on_event(&st, &CoreEvent::ClockSet {}).await;
    on_event(&st, &CoreEvent::TunnelChanged { id: id("t-aaaaaa") }).await;
    assert_eq!(publications(&fake), ["ready", "autoswap_switched", "tunnel"]);
}
