use super::*;

// Мутация: `close` без сверки `sid` → красный.
#[tokio::test]
async fn session_close_wrong_sid_is_noop() {
    let (hub, pids, _k) = sh(EVAL);
    let mut a = Win::new(&hub, by("A")).await;
    within("close", hub.close(&"0".repeat(32), "A")).await;
    a.until("R").await;
    a.say("echo цел\n");
    a.until("цел").await;
    assert!(!dead(pids.only()));
}

// Мутация: `close` без сравнения `client` → красный.
#[tokio::test]
async fn session_close_from_replaced_client_is_noop() {
    let (hub, pids, _k) = sh(EVAL);
    let a = Win::new(&hub, by("A")).await;
    let mut b = Win::new(&hub, take("B")).await;
    let sid = b.sid();
    within("close", hub.close(&sid, "A")).await;
    b.until("R").await;
    b.say("echo цел\n");
    b.until("цел").await;
    drop(a);
    within("close", hub.close(&sid, "B")).await;
    assert!(dead(pids.only()));
    assert_eq!(within("gone", &mut b.link.gone).await, Ok(Gone::Closed));
}

// Мутация: без соединения не закрывать → красный.
#[tokio::test]
async fn session_close_without_link_closes() {
    let (hub, pids, _k) = sh(EVAL);
    let sid = Win::new(&hub, by("B")).await.sid();
    within("close", hub.close(&sid, "A")).await;
    assert!(dead(pids.only()));
    assert_ne!(Win::new(&hub, by("A")).await.sid(), sid);
}
