//! Адрес записи по хукам. Последовательности сняты с KN-1810 (5.2.2) 27.12.2026.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::parse::parse_list;
use super::tests::{hook, layer, listed_state};
use super::{Hook, HookKind, Listed, State};

const ID: &str = "Bridge5";

/// Список из одной записи; `None` — выключена либо без адреса: поля `address` нет вовсе.
fn list(address: Option<&str>) -> Value {
    let level = if address.is_some() { "running" } else { "disabled" };
    let mut e = json!({"id": ID, "type": "Bridge", "security-level": "private", "summary": {"layer": {"ipv4": level}}});
    if let Some(a) = address {
        e["address"] = a.into();
    }
    json!({ ID: e })
}

fn ip(address: &str) -> Hook {
    hook(HookKind::IfIpChanged, ID, "ipv4", "", address)
}

/// `no ip address`: старый адрес — уже после `disabled`.
fn removed() -> Vec<Hook> {
    vec![layer(ID, "ipv4", "disabled"), ip("10.99.98.1")]
}

/// `up` с прежним адресом: `ifipchanged` нет.
fn raised() -> Vec<Hook> {
    vec![layer(ID, "conf", "running"), layer(ID, "link", "pending"), layer(ID, "ipv4", "pending"), layer(ID, "ctrl", "pending")]
}

fn address(st: &State) -> &str {
    &st.map[ID].address
}

/// Карта по списку `before`, затем `hooks` во время списка `taken`.
fn during_list(before: &Value, taken: &Value, hooks: Vec<Hook>) -> State {
    let mut st = listed_state(before);
    let (tx, _rx) = oneshot::channel();
    st.confirm(tx);
    let (seq, ..) = st.start().unwrap();
    for h in hooks {
        st.hook(h);
    }
    st.listed(seq, Ok(Listed { at: Instant::now(), map: parse_list(taken, Instant::now()).unwrap(), names: None }));
    st
}

// Мутации: брать адрес при любом слое; прежний не стирать → красный.
#[tokio::test]
async fn ifaces_removed_address_is_cleared() {
    let mut st = listed_state(&list(Some("10.99.98.1")));
    for h in removed() {
        st.hook(h);
    }
    assert_eq!(address(&st), "");
    // Тот же вид у нового адреса выключенной сети. Мутация: карта остаётся чистой → красный.
    assert!(st.dirty());
    // Поставили снова: сначала слой, затем адрес.
    for h in [layer(ID, "ipv4", "pending"), ip("10.99.97.1")] {
        st.hook(h);
    }
    assert_eq!(address(&st), "10.99.97.1");
    // Сменили: слоя нет.
    st.hook(ip("10.99.96.1"));
    assert_eq!(address(&st), "10.99.96.1");
}

// Список снят до хуков или после — итог один. Мутации те же → красный.
#[tokio::test]
async fn ifaces_removed_address_is_cleared_over_list_in_flight() {
    let (with, without) = (list(Some("10.99.98.1")), list(None));
    for taken in [&with, &without] {
        assert_eq!(address(&during_list(&with, taken, removed())), "", "{taken}");
    }
    let again = removed().into_iter().chain([layer(ID, "ipv4", "pending"), ip("10.99.97.1")]).collect();
    assert_eq!(address(&during_list(&with, &with, again)), "10.99.97.1");
}

// Включение с прежним адресом поверх списка, где адрес уже есть. Мутация: стирать адрес по самому слою → красный.
#[tokio::test]
async fn ifaces_raised_keeps_address_of_list_in_flight() {
    let with = list(Some("10.99.98.1"));
    let hooks = [layer(ID, "ipv4", "disabled")].into_iter().chain(raised()).collect();
    assert_eq!(address(&during_list(&with, &with, hooks)), "10.99.98.1");
    // Список снят у выключенной: адреса нет, пока не прочитают новый.
    let mut st = during_list(&list(None), &list(None), raised());
    assert_eq!((address(&st), st.map[ID].ipv4.as_str()), ("", "pending"));
    let (tx, mut rx) = oneshot::channel();
    st.snapshot(Duration::MAX, tx);
    assert!(rx.try_recv().is_ok(), "карта чистая");
}
