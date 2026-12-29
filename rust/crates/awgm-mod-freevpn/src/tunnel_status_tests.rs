use std::collections::BTreeSet;

use crate::api::{self, tests::test_state};
use crate::card::tests::{CARD, own, search, tunnel};
use awgm_devkit::rig::ask;
use serde_json::{Value, json};

// B43, B80. Во всех состояниях карточка и страница называют туннель одинаково — на обоих языках и одним
// цветом. Мутации: другая ветка `of`; поиск забыт в карточке или в `/targets`; свои слова или цвет у
// одного из них; новый код без строки здесь → красный.
#[tokio::test]
async fn card_and_page_name_every_status_alike() {
    let (_dir, fake, st) = test_state("fv-status").await;
    let fail = |cause: &str| json!({"at": 1, "ok": false, "cause": cause});
    let ok = json!({"at": 1, "ok": true});
    let cases = [
        ("off", "running", "ok", Value::Null, "Выключен"),
        ("error", "error", "ok", Value::Null, "Ошибка"),
        ("working", "running", "ok", Value::Null, "Работает"),
        ("working", "running", "failing", fail("no_link"), "Работает"),
        ("working", "running", "paused", Value::Null, "Работает"),
        ("working", "running", "paused", ok.clone(), "Работает"),
        ("connecting", "starting", "off", Value::Null, "Подключается"),
        ("connecting", "starting", "paused", Value::Null, "Подключается"),
        ("checking", "running", "waiting", Value::Null, "Проверяем"),
        ("checking", "running", "down", ok, "Проверяем"),
        ("no_link", "running", "down", fail("no_link"), "Нет связи"),
        ("moved", "running", "down", fail("skipped_place"), "Сервер переехал"),
        ("not_warp", "running", "down", fail("not_warp"), "WARP не работает"),
        ("paused", "running", "paused", fail("no_link"), "Ждёт интернета"),
        ("error", "error", "paused", fail("no_link"), "Ошибка"),
        ("swapping", "running", "down", fail("not_warp"), "Меняем сервер"),
    ];
    let ids: Vec<String> = ('a'..).take(cases.len()).map(|c| format!("t-aaaaa{c}")).collect();
    let list: Vec<Value> = cases
        .iter()
        .zip(&ids)
        .map(|((code, state, check, last, _), id)| {
            let mut t = tunnel(id, id, check);
            t["enabled"] = json!(*code != "off");
            t["state"] = json!(state);
            t["check"]["last"] = last.clone();
            t
        })
        .collect();
    fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    search(&st, &ids[cases.len() - 1]);
    let app = api::router(st.clone());
    let mut seen = BTreeSet::new();
    // По одному: в карточку помещается восемь строк.
    for (((code, .., ru), id), t) in cases.iter().zip(&ids).zip(&list) {
        fake.rule("GET", "/tunnels", 200, json!([t]));
        own(&st, &[id.as_str()]).await;
        let (_, card) = ask(app.clone(), "GET", CARD, "").await;
        let (s, page) = ask(app.clone(), "GET", "/api/m/freevpn/targets", "").await;
        assert_eq!(s, 200, "{page}");
        let (row, status) = (&card["rows"][0], &page["targets"][0]["status"]);
        assert_eq!((&status["code"], &status["text"]["ru"]), (&json!(code), &json!(ru)), "{t}");
        assert_eq!((&row["value"], &row["tone"]), (&status["text"], &status["tone"]), "{t}");
        seen.insert(*code);
    }
    let known = include_str!("tunnel_status.rs").matches(", Tone::").count();
    assert_eq!(seen.len(), known, "не все состояния: {seen:?}");
}
