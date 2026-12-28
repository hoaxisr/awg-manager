//! Состояние сохранения конфигурации роутера и повтор.

use super::*;
use crate::ndms::save::SaveStatus;
use crate::testutil::Reply;

// Мутации: повтор не заказан; отказ без причины; событие без зрителя или не на каждую смену.
#[tokio::test(start_paused = true)]
async fn failed_save_is_told_and_repeated() {
    let x = hx().await;
    let state = async || x.call("GET", "/api/router/save", None).await;
    assert_eq!(state().await, (StatusCode::OK, json!({ "state": "idle" })));

    let mut tap = x.w.bus.tap();
    let mut st = x.w.ndms.saver().status();
    tokio::spawn(crate::http::save_stream(st.clone(), x.w.bus.clone()));
    let panel = x.w.bus.subscribe(SubKind::Panel);
    x._f.rule("\"save\"", Reply::Status("нет места"));
    assert_eq!(x.call("POST", "/api/router/save", None).await.0, StatusCode::ACCEPTED);
    st.wait_for(|s| matches!(s, SaveStatus::Failed(_))).await.unwrap();
    let (_, v) = state().await;
    assert_eq!(v["state"], "failed");
    assert!(v["error"].as_str().unwrap().contains("нет места"), "{v}");
    tokio::task::yield_now().await;
    let told = testutil::streamed(&mut tap, "router.save");
    // Ожидание до полёта и сам полёт могут слиться: до панели доходит последнее.
    assert_eq!(told.last(), Some(&v));
    assert_eq!(told[0], json!({ "state": "pending" }));

    drop(panel);
    x._f.clear_rules();
    x.call("POST", "/api/router/save", None).await;
    st.wait_for(|s| *s == SaveStatus::Idle).await.unwrap();
    assert_eq!(state().await.1, json!({ "state": "idle" }));
    tokio::task::yield_now().await;
    assert!(testutil::streamed(&mut tap, "router.save").is_empty());
}
