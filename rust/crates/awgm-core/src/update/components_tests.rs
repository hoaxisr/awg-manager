//! Список компонентов: что принято, что оставлено прежним и когда это повод установщику.

use std::sync::Mutex;

use awgm_devkit::fetch::FakeReply;
use serde_json::{Value, json};

use super::*;
use crate::update::rig::{NOW, index_of, rig_with};

/// Список с одним компонентом `aa` версии `v` по ссылке `url`.
pub(crate) fn listed(v: &str, url: &str) -> Value {
    let text = json!({"ru": "А", "en": "A"});
    json!({"modules": [{
        "name": "aa", "version": v, "contract": awgm_proto::CONTRACT, "routes": [], "title": text, "description": text, "group": "system", "requires": [],
        "archives": {"mipsel": {"url": url, "size": 1, "unpackedSize": 1, "sha256": "0".repeat(64)}}
    }]})
}

fn refusal(v: &Value) -> String {
    let e = parse(v.to_string().as_bytes()).unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["code"], "bad_catalog");
    e.message
}

// B18: новый список — повод, прежний — нет, пока не появился путь загрузок; отказ списка не стирает, и причина у
// него. Мутации: отказ кладёт пустой список; прежняя причина не снята; повод на каждый ответ; повода нет на новый;
// подъём WAN — не повод; на одну причину две строки; каталог спрошен не рядом с индексом → красный.
#[tokio::test]
async fn b18_last_received_list_stays() {
    let good = |v: &str| FakeReply::ok(200, listed(v, "https://h/a?key=SECRET").to_string());
    let down = || FakeReply::refused(10, "h: таймаут");
    let say = Arc::new(Mutex::new((down(), down())));
    let (list, index) = (say.clone(), say.clone());
    let mut r = rig_with(Some("http://h/x"), move || list.lock().unwrap().0.clone(), move |_| index.lock().unwrap().1.clone()).await;
    let (listing, reasons) = (r.updates.listing(), r.updates.listed());
    crate::log::take_lines();
    let mut before = 0;
    let gone = |code: &str, why: &str| Some(json!({"code": code, "message": why}));
    for (i, (reply, version, error, go)) in [
        (down(), None, gone("download_failed", "h: таймаут"), 1),
        (good("1.5"), Some("1.5"), None, 1),
        (good("1.5"), Some("1.5"), None, 0),
        (down(), Some("1.5"), gone("download_failed", "h: таймаут"), 0),
        (FakeReply::ok(404, ""), Some("1.5"), gone("bad_catalog", "вместо списка компонентов сервер ответил кодом 404"), 0),
        (FakeReply::ok(200, r#"{"modules": []}"#), Some("1.5"), gone("bad_catalog", "каталог: список компонентов пуст"), 0),
        (good("1.6"), Some("1.6"), None, 1),
    ].into_iter().enumerate() {
        say.lock().unwrap().0 = reply;
        if i > 0 {
            r.updates.check();
        }
        r.told("checked").await;
        let l = listing.borrow().clone();
        assert_eq!(l.catalog.get("aa").map(|e| e.version.as_str()), version, "{i}");
        assert_eq!((l.at, l.error.map(|e| serde_json::to_value(e).unwrap())), (version.map(|_| NOW), error), "{i}");
        let now = *reasons.borrow();
        assert_eq!(now - before, go, "{i}");
        before = now;
    }
    let lines = crate::log::take_lines();
    let of = |what: &str| lines.iter().filter(|l| l.starts_with(&format!("W {what} на своём адресе: "))).count();
    assert_eq!((of("проверка обновления"), of("список компонентов")), (7, 2), "{lines:#?}");
    assert!(!lines.iter().any(|l| l.contains("SECRET")), "{lines:#?}");

    say.lock().unwrap().1 = index_of("1.0");
    r.wan.send_modify(|n| *n += 1);
    r.told("checked").await;
    assert_eq!(*reasons.borrow() - before, 1);
    assert!(r.server.calls().iter().any(|c| c["url"] == "https://h/x/components-1.json"));
    r.updates.shutdown().await;
}

// Негодный адрес в `awgm.conf` — причина и у списка. Мутация: причина только у версии → красный.
#[tokio::test]
async fn b18_unusable_conf_is_the_reason() {
    let mut r = rig_with(Some("ftp://h/x"), || unreachable!(), |_| unreachable!()).await;
    r.told("checked").await;
    let l = r.updates.listing().borrow().clone();
    assert_eq!((serde_json::to_value(l.error).unwrap()["code"].clone(), l.at), (json!("bad_index"), None));
    r.updates.shutdown().await;
}

// П3: выпускное ядро отвергает список с `file:///` целиком, и ссылки в причине нет. Мутации: проверка снята; `light`
// или `external` не смотреть → красный.
#[cfg(not(feature = "dev"))]
#[test]
fn file_url_refused_in_release() {
    let own = refusal(&listed("1.5", "file:///opt/secret/a.tar.zst"));
    assert_eq!(own, "каталог: aa: ссылка file:/// только в dev-сборке");

    let (mut c, h) = (listed("1.5", "https://h/a"), "0".repeat(64));
    let a = &mut c["modules"][0]["archives"]["mipsel"];
    a["unpackedSize"] = 2.into();
    a["light"] = json!({"url": "file:///opt/l", "size": 1, "unpackedSize": 1, "sha256": h, "reuse": {"bin/e": h}});
    assert_eq!(refusal(&c), own);

    let mut c = listed("1.5", "https://h/a");
    c["external"] = json!([{"name": "x-bb", "title": {"ru": "т", "en": "t"}, "description": {"ru": "", "en": ""},
        "group": "system", "author": "a", "archives": {"mipsel": "file:///opt/secret/b.tar.zst"}}]);
    assert_eq!(refusal(&c), "каталог: x-bb: ссылка file:/// только в dev-сборке");
}

// Dev-сборка берёт список из файла под корнем и без сети; файла нет — спрашивает сервер. Мутации: файл не смотреть;
// `file:///` отвергнут → красный.
#[cfg(feature = "dev")]
#[tokio::test]
async fn dev_list_comes_from_a_file() {
    let mut r = rig_with(None, || FakeReply::ok(200, listed("1.5", "https://h/a").to_string()), |_| FakeReply::refused(10, "h: таймаут")).await;
    r.told("checked").await;
    let version = |r: &crate::update::rig::Rig| r.updates.listing().borrow().catalog.get("aa").map(|e| e.version.clone());
    assert_eq!(version(&r).as_deref(), Some("1.5"));
    r.d.file("root/components-1.json", listed("1.7", "file:///opt/a.tar.zst").to_string());
    r.updates.check();
    r.told("checked").await;
    assert_eq!(version(&r).as_deref(), Some("1.7"));
    r.d.file("root/components-1.json", "{");
    r.updates.check();
    r.told("checked").await;
    assert_eq!((version(&r).as_deref(), refusal(&json!([])).is_empty()), (Some("1.7"), false));
    assert!(r.updates.listing().borrow().error.is_some());
    r.updates.shutdown().await;
}
