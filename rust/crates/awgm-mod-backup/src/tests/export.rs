//! Создание копии.

use awgm_devkit::rig::raw;

use super::*;

const EXPORT: &str = "/api/m/backup/export";

// Мутации: своя версия вместо версии ядра; пропущенный без причины; `no-store` снят; порядок частей не из слота; слот отдан после `finished` → красный.
#[tokio::test]
async fn export_is_a_download_and_lists_skipped() {
    let mut h = able("export").await;
    h.env.insert(CORE_VERSION, "3.1.0".into());
    let why = json!({"code": "lock_busy", "message": "занят"});
    let part = json!({"title": {"ru": "М", "en": "M"}, "data": {"ключ": MARK}});
    h.fake.rule("POST", "/backup/slot", 200, json!({"modules": ["shoes", "firc", "x-foo"]}));
    h.fake.rule("GET", "/backup/modules/shoes", 200, json!({"part": part, "bytes": 7}));
    h.fake.rule("GET", "/backup/modules/x-foo", 200, json!({"skipped": why}));
    let m = h.started(run).await;
    log::take_lines();
    let (status, headers, file) = raw(h.sock(), "POST", EXPORT, &[], "").await.unwrap();
    let head = |n: &str| headers[n].to_str().unwrap();
    assert_eq!((status, head("content-type"), head("cache-control")), (200, "application/json", "no-store"));
    let v: Value = serde_json::from_slice(&file).unwrap();
    assert_eq!(head("content-disposition"), format!("attachment; filename=\"awgm-backup-{}.json\"", v["exportedAt"]));
    assert!(v["exportedAt"].as_u64().unwrap() > 1798723800);
    let want = json!({
        "type": "awgm-backup", "version": 1, "exportedAt": v["exportedAt"], "coreVersion": "3.1.0", "core": {"schema": 1},
        "modules": {"firc": {"title": {"ru": "М", "en": "M"}}, "shoes": part}, "skipped": [{"module": "x-foo", "reason": why}],
    });
    assert_eq!(v, want);
    assert_eq!(asked(&h, 0), ["POST slot", "GET core", "GET modules/shoes", "GET modules/firc", "GET modules/x-foo", "DELETE slot"]);
    assert_eq!(told(&h), ["started", "finished"]);
    let all = h.requests();
    assert_eq!(all[all.len() - 2..], ["DELETE /backup/slot", "POST /events"]);
    assert_eq!(state(&h).await, json!({"operation": null, "last": null}));
    assert_eq!(logged(), Vec::<String>::new());
    m.stop().await;
}

// Названа самая большая часть, хотя предел пройден до неё. Мутации: последняя или первая вместо большой; остановиться на
// первой лишней; предел не проверяется → красный.
#[tokio::test]
async fn export_over_limit_names_largest() {
    let h = able("large").await;
    let m = h.started(run).await;
    // `bytes` — длина части, как у ядра: строка с кавычками.
    let part = |bytes: usize| json!({"part": "a".repeat(bytes - 2), "bytes": bytes});
    h.fake.rule("POST", "/backup/slot", 200, json!({"modules": ["aa", "bb", "cc", "dd"]}));
    for (name, size) in [("aa", 5 << 19), ("bb", 2 << 20), ("cc", 7 << 19), ("dd", 1 << 20)] {
        h.fake.rule("GET", &format!("/backup/modules/{name}"), 200, part(size));
    }
    let want = json!({
        "code": "conflict", "message": "копия больше 4 МиБ: больше всего занимают настройки компонента cc, 3,5 МиБ",
        "details": {"module": "cc", "bytes": 7 << 19},
    });
    assert_eq!(h.call("POST", EXPORT, "").await, (409, want));

    // Части влезают, файл с ними — нет.
    h.fake.rule("POST", "/backup/slot", 200, json!({"modules": []}));
    h.fake.rule("GET", "/backup/core", 200, json!("a".repeat((4 << 20) - 3)));
    assert_eq!(h.call("POST", EXPORT, "").await, (409, json!({"code": "conflict", "message": "копия больше 4 МиБ"})));
    m.stop().await;
}

// Ключ — в ответе ядра не по форме. Мутация: текст разборщика в отказе → красный.
#[tokio::test]
async fn export_refusal_hides_values() {
    let h = able("hides").await;
    let m = h.started(run).await;
    for odd in [json!(MARK), json!({"part": {}, "bytes": MARK})] {
        h.fake.rule("GET", "/backup/modules/firc", 200, odd);
        assert_eq!(h.call("POST", EXPORT, "").await, (500, json!({"code": "internal", "message": "ответ ядра не читается"})));
    }
    m.stop().await;
}

// Мутация: `export` без `whole` → слот не отдан, красный.
#[tokio::test]
async fn abandoned_export_frees_the_slot() {
    let h = able("gone").await;
    let (mut held, mut freed) = (h.hits("POST", "/backup/slot"), h.hits("DELETE", "/backup/slot"));
    tokio::select! {
        biased;
        _ = held.recv() => {}
        _ = crate::export::export(keeper(&h)) => panic!("кончилось раньше обрыва"),
    }
    within("слот отдан", freed.recv()).await.unwrap();
    assert_eq!(asked(&h, 0), ["POST slot", "GET core", "GET modules/firc", "GET modules/shoes", "DELETE slot"]);
}
