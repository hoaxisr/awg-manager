use super::*;
use crate::api::{self, tests::sample_account, tests::test_state};
use crate::data::ModuleData;
use awgm_proto::testkit::{FakeCore, ask, assert_card};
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

// Мутации: не публиковать `freevpn.card` с состоянием или на событии своего туннеля → красный.
#[tokio::test]
async fn card_invalidated_on_change() {
    let (_dir, fake, st) = test_state("fv-card-events").await;
    own(&st, &["t-aaaaaa"]).await;
    st.auto().own.insert("t-aaaaaa".into(), "162.159.192.1:2408".into());
    let body = r#"{"tunnelId":"t-aaaaaa","enabled":false}"#;
    let (s, v) = ask(api::router(st.clone()), "POST", "/api/m/freevpn/autoswap", body).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(publications(&fake), ["autoswap_switched"]);

    let event = |id: &str| CoreEvent::TunnelChanged { id: id.parse().unwrap() };
    on_event(&st, &event("t-ffffff")).await;
    on_event(&st, &event("t-aaaaaa")).await;
    assert_eq!(publications(&fake), ["autoswap_switched", "tunnel"]);
}
