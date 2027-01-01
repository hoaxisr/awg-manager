//! Проверка копии и восстановление из неё.

use std::collections::BTreeSet;

use super::*;

const CHECK: &str = "/api/m/backup/check";
const RESTORE: &str = "/api/m/backup/restore";

fn copy() -> Value {
    serde_json::from_str(COPY).unwrap()
}

fn plan() -> Value {
    json!({"tunnels": 3, "deletes": [{"id": "t-bbbbbb", "name": "б"}], "restarts": [{"id": "t-aaaaaa", "name": "а"}]})
}

/// Состояния частей.
fn states(last: &Value) -> Vec<(&str, &str, Option<&str>)> {
    let part = |p| (text(p, "id"), text(p, "state"), p["reason"]["code"].as_str());
    last["parts"].as_array().unwrap().iter().map(part).collect()
}

fn text<'a>(p: &'a Value, key: &str) -> &'a str {
    p[key].as_str().unwrap()
}

// Мутации: слот ради проверки; `title` не из части; причина потеряна → красный.
#[tokio::test]
async fn check_previews_and_holds_nothing() {
    let h = able("check").await;
    let m = h.started(run).await;
    let why = json!({"code": "not_installed", "message": "компонент не установлен"});
    h.fake.rule("POST", "/backup/core/check", 200, plan());
    h.fake.rule("POST", "/backup/modules/shoes/check", 200, json!({"state": "skipped", "reason": why}));
    let want = json!({
        "exportedAt": 1798723800, "coreVersion": "3.0.0~beta3",
        "tunnels": 3, "deletes": plan()["deletes"], "restarts": plan()["restarts"],
        "modules": [
            {"name": "firc", "title": {"ru": "Ф", "en": "F"}, "verdict": "restore"},
            {"name": "shoes", "title": {"ru": "М", "en": "M"}, "verdict": "skip", "reason": why},
        ],
    });
    assert_eq!(h.call("POST", CHECK, COPY).await, (200, want));
    assert_eq!(asked(&h, 0), ["POST core/check", "POST modules/firc/check", "POST modules/shoes/check"]);
    assert_eq!(told(&h), Vec::<String>::new());
    m.stop().await;
}

// Ядро смотрит версию своей части раньше, чем модуль — прочие поля. Мутация: строгий разбор раньше `core/check` → красный.
#[tokio::test]
async fn core_refuses_before_strict_parsing() {
    let h = able("order").await;
    let m = h.started(run).await;
    let newer = json!({"code": "invalid_body", "message": "копия из более новой версии AWG Manager"});
    h.fake.rule("POST", "/backup/core/check", 400, newer.clone());
    let mut v = copy();
    v["новое"] = json!(1);
    assert_eq!(h.call("POST", CHECK, &v.to_string()).await, (400, newer));
    m.stop().await;
}

// Мутация: место — внутри части → красный.
#[tokio::test]
async fn title_refusal_names_the_place_in_the_file() {
    let h = able("title").await;
    let m = h.started(run).await;
    let file = "{\"type\": \"awgm-backup\", \"version\": 1, \"exportedAt\": 1,\n\"coreVersion\": \"\", \"core\": {}, \"modules\":\n{\"firc\": {}}}";
    let want = json!({"code": "invalid_body", "message": "копия не читается: строка 3, столбец 11"});
    assert_eq!(h.call("POST", CHECK, file).await, (400, want));
    m.stop().await;
}

// Часть самого модуля в правленой копии: ядро отвечает 404. Мутация: 404 срывает проверку → красный.
#[tokio::test]
async fn own_part_in_an_edited_copy_is_skipped() {
    let h = able("own").await;
    let m = h.started(run).await;
    let absent = json!({"code": "not_found", "message": "компонента backup нет"});
    h.fake.rule("POST", "/backup/modules/backup/check", 404, absent.clone());
    let mut v = copy();
    v["modules"]["backup"] = v["modules"]["firc"].clone();
    let (status, v) = h.call("POST", CHECK, &v.to_string()).await;
    let verdicts: Vec<_> = v["modules"].as_array().unwrap().iter().map(|m| (text(m, "name"), text(m, "verdict"))).collect();
    assert_eq!((status, verdicts), (200, vec![("backup", "skip"), ("firc", "restore"), ("shoes", "restore")]));
    assert_eq!(v["modules"][0]["reason"], absent);
    m.stop().await;
}

// Мутации: слот раньше проверки частей; место в куске вместо места в файле → красный.
#[tokio::test]
async fn restore_checks_everything_before_slot() {
    let h = able("before").await;
    let m = h.started(run).await;
    let bad = refusal("invalid_body", json!({"at": {"line": 2, "column": 10}, "field": "bogusField"}));
    h.fake.rule("POST", "/backup/modules/shoes/check", 400, bad);
    let (status, v) = h.call("POST", RESTORE, COPY).await;
    assert_eq!((status, text(&v, "message")), (400, "копия не читается: строка 7, столбец 10, незнакомое поле «bogusField»"));
    assert_eq!(asked(&h, 0), ["POST core/check", "POST modules/firc/check", "POST modules/shoes/check"]);
    assert_eq!(state(&h).await, json!({"operation": null, "last": null}));
    m.stop().await;
}

// Мутация: список не сверяется → 202, красный.
#[tokio::test]
async fn deletes_changed_is_409() {
    let h = able("deletes").await;
    let m = h.started(run).await;
    h.fake.rule("POST", "/backup/core/check", 200, plan());
    for query in ["", "?deletes=", "?deletes=t-aaaaaa", "?deletes=t-aaaaaa,t-bbbbbb"] {
        let (status, v) = h.call("POST", &format!("{RESTORE}{query}"), COPY).await;
        assert_eq!((status, text(&v, "code"), &v["details"]), (409, "conflict", &json!({"deletes": plan()["deletes"]})), "{query}");
    }
    let (status, v) = h.call("POST", &format!("{RESTORE}?deletes=S3CRET"), COPY).await;
    assert_eq!((status, v), (400, json!({"code": "invalid_body", "message": "deletes: id туннелей через запятую"})));
    assert!(!asked(&h, 0).contains(&"POST slot".to_owned()));
    m.stop().await;
}

// Мутации: компоненты раньше ядра; `deletes` не переданы; часть не та; итог без `exportedAt` копии → красный.
#[tokio::test]
async fn restore_sends_core_first_then_parts() {
    let h = able("first").await;
    let m = h.started(run).await;
    h.fake.rule("POST", "/backup/core/check", 200, plan());
    let engine = json!({"code": "engine_not_enabled", "message": "право у другого"});
    h.fake.rule("PUT", "/backup/modules/shoes", 200, json!({"state": "restored", "reason": engine}));
    let last = restored(&h, "?deletes=t-bbbbbb").await;
    let work = ["POST slot", "PUT core?deletes=t-bbbbbb", "PUT modules/firc", "PUT modules/shoes", "DELETE slot"];
    assert_eq!(asked(&h, 0)[3..], work);
    for (path, want) in [("/backup/core", "/core"), ("/backup/modules/firc", "/modules/firc"), ("/backup/modules/shoes", "/modules/shoes")] {
        let sent = h.fake.requests().into_iter().find(|r| r.method == "PUT" && r.path == path).unwrap();
        assert_eq!(Some(&sent.body), copy().pointer(want));
    }
    let want = json!([
        {"id": "core", "state": "restored"},
        {"id": "firc", "title": {"ru": "Ф", "en": "F"}, "state": "restored"},
        {"id": "shoes", "title": {"ru": "М", "en": "M"}, "state": "restored", "reason": engine},
    ]);
    assert_eq!((&last["parts"], &last["exportedAt"]), (&want, &json!(1798723800)));
    assert!(last["finishedAt"].as_u64().unwrap() > 1798723800);
    assert_eq!(told(&h), ["started", "step", "step", "step", "step", "step", "step", "finished"]);
    // Создание копии итога не трогает. Мутация: `end` пишет итог всегда → красный.
    assert_eq!(h.call("POST", "/api/m/backup/export", "").await.0, 200);
    assert_eq!(state(&h).await["last"], last);
    m.stop().await;
}

// Мутации: продолжать без `core` или после обрыва; после отказа одного — не продолжать; остановка ядра или обрыв — отказ
// части; отказ без строки в журнале → красный.
#[tokio::test]
async fn failed_core_skips_parts() {
    let h = able("skips").await;
    let m = h.started(run).await;
    log::take_lines();
    let why = refusal("internal", Value::Null);
    let closed = refusal("unavailable", Value::Null);
    let failed = json!({"state": "failed", "reason": {"code": "stop_failed", "message": "x"}});
    let mut seen = Vec::new();
    let (ok, bad, skip) = ("restored", "failed", "skipped");
    let (tunnels, stopping, lost) = (Some("tunnels_failed"), Some("stopping"), Some("connection_lost"));
    let (api, torn) = ("ядро отказало: ", "обмен с ядром не удался: ");
    for (path, status, body, want, puts, said) in [
        ("/backup/core", 500, why.clone(), [(bad, tunnels), (skip, tunnels), (skip, tunnels)], 1, api),
        ("/backup/core", 503, closed.clone(), [(skip, stopping); 3], 1, api),
        ("/backup/core", 409, refusal("conflict", json!({"deletes": []})), [(bad, Some("deletes_changed")), (skip, tunnels), (skip, tunnels)], 1, api),
        ("/backup/core", 502, json!("не по контракту"), [("unknown", lost), (skip, lost), (skip, lost)], 1, torn),
        ("/backup/modules/firc", 404, refusal("not_found", Value::Null), [(ok, None), (skip, Some("not_found")), (ok, None)], 3, api),
        ("/backup/modules/firc", 503, closed, [(ok, None), (skip, stopping), (skip, stopping)], 2, api),
        ("/backup/modules/firc", 200, json!({"odd": 1}), [(ok, None), ("unknown", lost), (skip, lost)], 2, torn),
        ("/backup/modules/firc", 200, failed, [(ok, None), (bad, Some("stop_failed")), (ok, None)], 3, ""),
        ("/backup/modules/firc", 500, why, [(ok, None), (bad, Some("internal")), (ok, None)], 3, api),
    ] {
        answers(&h);
        h.fake.rule("PUT", path, status, body);
        let from = h.fake.requests().len();
        let last = restored(&h, "").await;
        let ids = ["core", "firc", "shoes"].into_iter().zip(want).map(|(id, (state, code))| (id, state, code));
        assert_eq!(states(&last), ids.collect::<Vec<_>>(), "{path} {status}");
        assert_eq!(asked(&h, from).iter().filter(|r| r.starts_with("PUT")).count(), puts, "{path} {status}");
        // Отказ, о котором ядро само сказать может и не успеть, — строкой с его словами.
        let lines = logged();
        let (id, errors) = (path.rsplit('/').next().unwrap(), &lines[1..lines.len() - 1]);
        let logs = errors.iter().map(|l| l.starts_with(&format!("E восстановление из копии: {id}: {said}"))).collect::<Vec<_>>();
        assert_eq!(logs, vec![true; usize::from(!said.is_empty())], "{lines:?}");
        assert!(!last.to_string().contains(MARK) && !lines.concat().contains(MARK), "{lines:?}");
        seen.push((last, lines));
    }
    let messages = |i: usize| [0, 1].map(|p| text(&seen[i].0["parts"][p]["reason"], "message"));
    assert_eq!(messages(0), ["отказ ядра", "туннели из копии не восстановлены"]);
    let changed = "список туннелей, которые удалит восстановление, изменился; часть туннелей могла быть уже удалена, выберите файл ещё раз";
    assert_eq!(messages(2)[0], changed);
    assert_eq!(messages(3), ["связь с AWG Manager прервалась, итог этой части неизвестен: повторите восстановление", "связь с AWG Manager прервалась"]);
    for (i, end) in [
        (0, "core — отказ (tunnels_failed), firc — пропущено (tunnels_failed), shoes — пропущено (tunnels_failed)"),
        (3, "core — итог неизвестен (connection_lost), firc — пропущено (connection_lost), shoes — пропущено (connection_lost)"),
    ] {
        let lines = &seen[i].1;
        assert_eq!((&*lines[0], lines.last().unwrap()), ("I восстановление из копии начато", &format!("I восстановление из копии закончено: {end}")));
    }
    m.stop().await;
}

// Предел — копии, а не axum (2 МиБ). Мутации: без слоя; текст про 2 МиБ → красный.
#[tokio::test]
async fn body_over_4mib_is_413() {
    let h = able("long").await;
    let m = h.started(run).await;
    let padded = |size: usize| format!("{COPY}{}", " ".repeat(size - COPY.len()));
    assert_eq!(h.call("POST", CHECK, &padded(4 << 20)).await.0, 200);
    let asked_before = asked(&h, 0);
    for path in [CHECK, RESTORE] {
        let want = json!({"code": "body_too_large", "message": "копия больше 4 МиБ"});
        assert_eq!(h.call("POST", path, &padded((4 << 20) + 1)).await, (413, want));
    }
    assert_eq!(asked(&h, 0), asked_before);
    m.stop().await;
}

// Браузер ушёл, пока занимали слот. Мутация: `restore` без `whole` → слот не отдан, красный.
#[tokio::test]
async fn abandoned_restore_goes_to_the_end() {
    let h = able("gone").await;
    let (mut held, mut end) = (h.hits("POST", "/backup/slot"), finished(&h));
    let k = keeper(&h);
    tokio::select! {
        biased;
        _ = held.recv() => {}
        _ = crate::restore::restore(k.clone(), COPY.into(), BTreeSet::new()) => panic!("кончилось раньше обрыва"),
    }
    within("конец восстановления", end.recv()).await.unwrap();
    assert_eq!(asked(&h, 0)[3..], ["POST slot", "PUT core", "PUT modules/firc", "PUT modules/shoes", "DELETE slot"]);
    let v = serde_json::to_value(k.view()).unwrap();
    assert_eq!(states(&v["last"]), ["core", "firc", "shoes"].map(|id| (id, "restored", None)));
}
