//! Тесты прерывания операций.

use super::*;

/// Помощник, который не кончит сам; его pid — в `at`.
pub(super) const STUCK: &str = "mkdir \"$dir\"; echo $$ > \"$D/at\"; exec sleep 1000";

// П6. Мутации: `abort` бросает общий приёмник, а не свой → следующая установка сразу прервана; скачивание
// слушает только остановку ядра → висит; отмена — отказ → `errors`; без проверки перед шагом → начат `bb`
// — красный.
#[tokio::test]
async fn abort_kills_download_and_drops_rest() {
    let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
    x.fetch(STUCK);
    let id = x.started(&["bb"], &[("cc", "keep")]).await;
    let pid = x.line("at").await.parse().unwrap();
    assert_eq!(x.steps().await, ["cc/uninstall/done", "aa/install/running", "bb/install/pending"]);
    for _ in 0..2 {
        // Второе нажатие, пока операция не кончилась, — тоже успех.
        assert_eq!(x.abort(id).await, (204, Value::Null));
    }
    x.finished().await;
    assert_eq!((alive(pid), x.ls("mods/aa"), x.has("mods/bb"), x.has("mods/cc")), (false, vec![], false, false));
    assert_eq!((x.reqs().len(), x.inst.view().errors.len(), x.errors()), (1, 0, Vec::new()));
    assert_eq!((x.m.state("aa"), &x.catalog().await["operation"]), (None, &Value::Null));
    // Отменён этот набор, а не установщик.
    x.fetch(GOT);
    x.applied(&["bb"], &[]).await;
    x.fresh("aa");
    x.fresh("bb");
    x.fin().await;
}

// П6: хук и замену файлов отмена не прерывает, но она видна сразу: и в каталоге, и в журнале. Мутации: без
// проверки перед следующим шагом → установка начата; `cancellable` остаётся; повтор — отказ или вторая
// строка журнала; панели не сказано → висит — красный.
#[tokio::test]
async fn abort_during_removal_finishes_it_then_stops() {
    let mut x = set(|d| vec![Found::Ok(put(d, "cc", &with_hook("exit 0", "echo hook > \"$D/at\"; read x < \"$D/gate\""), |_| {}))]).await;
    let id = x.started(&["aa"], &[("cc", "keep")]).await;
    assert_eq!(x.line("at").await, "hook");
    assert_eq!(x.catalog().await["operation"]["cancellable"], true);
    for _ in 0..2 {
        assert_eq!(x.abort(id).await.0, 204);
        assert_eq!(x.catalog().await["operation"]["cancellable"], false);
    }
    assert_eq!(crate::log::take_lines().iter().filter(|l| *l == "I набор компонентов прерван").count(), 1);
    while *x.tap.recv().await.unwrap() != changed("aborted") {}
    assert_eq!(x.steps().await, ["cc/uninstall/running", "aa/install/pending"]);
    assert!(x.has("mods/cc/current"));
    x.gate();
    x.finished().await;
    assert_eq!((x.has("mods/cc"), x.has("mods/aa"), x.begun(), x.inst.view().errors.len()), (false, false, 0, 0));
    x.fin().await;
}

// П6: удаление после отмены отказало само — это отказ, а не отмена. Мутация: удаление судить по приёмнику
// набора → `errors` пуст, красный.
#[tokio::test]
async fn abort_during_removal_keeps_its_failure() {
    let mut x = set(|d| vec![Found::Ok(put(d, "cc", &with_hook("exit 0", "echo hook > \"$D/at\"; read x < \"$D/gate\""), |_| {}))]).await;
    let id = x.started(&["aa"], &[("cc", "keep")]).await;
    assert_eq!(x.line("at").await, "hook");
    x.inst.abort(id).unwrap();
    // Хук прервала остановка модулей: `Unavailable`, как у недоступной NDMS.
    x.m.clone().shutdown().await;
    x.finished().await;
    assert_eq!((x.code("cc"), x.has("mods/cc/current"), x.reqs().len()), (Some(Code::Unavailable), true, 0));
    x.fin().await;
}

// Мутация: нет операции — успех → 204, красный.
#[tokio::test]
async fn abort_without_operation_404() {
    let mut x = set(|_| Vec::new()).await;
    for _ in 0..2 {
        let (s, v) = x.abort(x.inst.view().id).await;
        assert_eq!((s, &v["code"]), (404, &json!("not_found")), "{v}");
        // И после набора, который кончился.
        x.applied(&["dd"], &[]).await;
        assert_eq!(x.uninstall("dd", Settings::Keep, true).await, None);
    }
    x.fin().await;
}

// Мутация: вид операции не смотреть → 204, красный.
#[tokio::test]
async fn abort_single_install_409() {
    let mut x = set(|_| Vec::new()).await;
    // Прежний набор приёмник оставил.
    x.applied(&["dd"], &[]).await;
    x.fetch(&traced("aa", "-"));
    x.inst.install("aa").await.unwrap();
    x.line("at").await;
    let id = x.catalog().await["operation"]["id"].as_u64().unwrap();
    let (s, v) = x.abort(id).await;
    assert_eq!((s, &v["code"], &v["message"]), (409, &json!("conflict"), &json!("эту операцию прервать нельзя")));
    x.gate();
    assert_eq!(x.done("aa").await, None);
    x.fresh("aa");
    x.fin().await;
}

// Отмена прежнего набора пришла, когда идёт следующий: он доходит до конца. Мутации: номер не сверять;
// конец операции его не меняет → 204; каталог отдаёт не тот номер; отказ разбора — текстом axum → красный.
#[tokio::test]
async fn abort_of_ended_leaves_next() {
    let mut x = set(|_| Vec::new()).await;
    let old = x.started(&["dd"], &[]).await;
    x.finished().await;
    x.fetch(&traced("aa", "-"));
    let id = x.started(&["aa", "cc"], &[]).await;
    x.line("at").await;
    let (s, v) = x.abort(old).await;
    assert_eq!((s, &v["code"], &v["message"]), (409, &json!("conflict"), &json!("та операция уже кончилась, идёт другая")));
    for bad in ["install", "-1", "1.0", "18446744073709551616", "%FF"] {
        let (s, v) = x.call("DELETE", &format!("/api/modules/operation/{bad}"), "").await;
        assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{bad}: {v}");
    }
    // Без номера ручки нет.
    assert_eq!(x.call("DELETE", "/api/modules/operation", "").await.0, 404);
    let op = &x.catalog().await["operation"];
    assert_eq!((&op["id"], &op["cancellable"]), (&json!(id), &json!(true)));
    x.gate();
    x.finished().await;
    assert!(x.inst.view().errors.is_empty());
    x.fresh("aa");
    x.fresh("cc");
    x.fin().await;
}

// Мутации: `cancellable` у любой операции; остаётся после набора → красный.
#[tokio::test]
async fn catalog_cancellable_only_for_apply() {
    let mut x = set(|_| Vec::new()).await;
    x.fetch(&traced("aa", "-"));
    for set in [true, false] {
        if set { assert_eq!(x.apply(&["aa"], &[]).await.0, 202) } else { x.inst.install("aa").await.unwrap() }
        x.line("at").await;
        assert_eq!(x.catalog().await["operation"]["cancellable"], set);
        x.gate();
        x.finished().await;
    }
    x.fin().await;
}

// Остановка ядра снимает и скачивание набора. Мутация: приёмник набора переживает `Hand` → висит.
#[tokio::test]
async fn shutdown_drops_apply_stop() {
    let x = set(|_| Vec::new()).await;
    x.fetch(STUCK);
    assert_eq!(x.apply(&["aa"], &[]).await.0, 202);
    let pid = x.line("at").await.parse().unwrap();
    x.inst.clone().shutdown().await;
    assert_eq!((alive(pid), x.inst.view().errors.len(), x.inst.abort(0)), (false, 0, Err(Refused::Closed)));
    x.m.shutdown().await;
}
