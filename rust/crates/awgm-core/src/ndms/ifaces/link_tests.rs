//! С какого момента у интерфейса есть связь: `uptime` списка и хуки слоя `link`.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::{Instant, advance};

use super::State;
use super::parse::parse_list;
use super::tests::{layer, listed_state};

const ID: &str = "Wireguard0";

fn list(link: &str, uptime: Value) -> Value {
    json!({ ID: {"id": ID, "type": "Wireguard", "link": link, "uptime": uptime} })
}

fn age(st: &State) -> Option<u64> {
    st.map[ID].link_since.map(|s| s.elapsed().as_secs())
}

// Мутации: `uptime` без `link` → `Some`; не вычитать его из момента списка → красный.
#[tokio::test(start_paused = true)]
async fn ifaces_link_age_from_list() {
    let since = |link, uptime| parse_list(&list(link, uptime), Instant::now()).unwrap()[ID].link_since;
    assert_eq!(since("up", json!(8255)).map(|s| s.elapsed()), Some(Duration::from_secs(8255)));
    assert_eq!(since("down", json!(8255)), None);
    assert_eq!(since("up", Value::Null), None);
}

// Мутации: `running` сдвигает начало; `pending` его не снимает → красный.
#[tokio::test(start_paused = true)]
async fn ifaces_link_age_follows_hooks() {
    let mut st = listed_state(&list("up", json!(100)));
    advance(Duration::from_secs(5)).await;
    st.hook(layer(ID, "link", "running"));
    assert_eq!(age(&st), Some(105), "повтор начала не сдвигает");
    st.hook(layer(ID, "link", "pending"));
    assert_eq!(age(&st), None);
    st.hook(layer(ID, "link", "running"));
    advance(Duration::from_secs(7)).await;
    assert_eq!(age(&st), Some(7), "связь вернулась — счёт заново");
}
