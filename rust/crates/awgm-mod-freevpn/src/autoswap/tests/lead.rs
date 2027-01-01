//! Память о туннелях, которые модуль больше не ведёт (B92).

use super::*;
use crate::api::tests::{OWN_ID, state_with_own_tunnel};
use crate::module::converge;

// Сведение забывает о возвращённом само, не дожидаясь исполнителя (его здесь нет): иначе прежний отказ всплыл бы
// у принятого снова. Мутация: `last` либо `slow_at` переживает сведение → красный.
#[tokio::test]
async fn released_tunnel_leaves_no_old_attempt() {
    let (_dir, fake, st) = state_with_own_tunnel("fv-lead-last").await;
    let attempt = LastAttempt { at: 1, cause: None, slow_ms: None, ended: Ended::Empty, error_code: "x".to_owned() };
    st.auto().last.insert(OWN_ID.to_owned(), attempt);
    st.auto().slow_at.insert(OWN_ID.to_owned(), Instant::now());
    let known = || {
        let auto = st.auto();
        [auto.own.len(), auto.last.len(), auto.slow_at.len()]
    };
    converge(&st).await.unwrap();
    assert_eq!(known(), [1; 3]);
    fake.rule("GET", "/tunnels", 200, serde_json::json!([]));
    converge(&st).await.unwrap();
    assert_eq!(known(), [0; 3]);
}
