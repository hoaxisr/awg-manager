//! Карточка «Обзора» (MODULES.md §6): заметка и число работающих туннелей.

use awgm_proto::card::{Card, Row, l10n};
use awgm_proto::core::Core;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use axum::extract::State;
use axum::response::Json;

use super::{St, running};

pub const RESOURCE: &str = "hello.card";

/// Столько символов заметки видно в карточке.
const NOTE_SHOWN: usize = 64;

/// Заметка и число туннелей: карточка показывает то же.
pub(crate) async fn publish(core: &Core, reason: &str) {
    for resource in [super::RESOURCE, RESOURCE] {
        invalidate(core, resource, reason).await;
    }
}

pub(super) async fn get(State(st): State<St>) -> Result<Json<Card>, Fail> {
    let n = running(&st.core).await.map_err(|e| Fail::common(Code::Unavailable, e.to_string()))?;
    let data = st.store.get();
    let shown: String = data.note.chars().take(NOTE_SHOWN).collect();
    let note = if data.note.trim().is_empty() { l10n("пусто", "empty").into() } else { shown.into() };
    Ok(Json(Card {
        rows: vec![
            Row { label: l10n("Заметка", "Note").into(), value: note, tone: None, href: None },
            Row::new(l10n("Работающих туннелей", "Running tunnels"), n.to_string()),
        ],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{self, NOTE_PATH};
    use awgm_devkit::TmpDir;
    use awgm_devkit::rig::ask;
    use awgm_proto::testkit::{FakeCore, assert_card};
    use serde_json::{Value, json};

    const CARD: &str = "/api/m/hello/card";

    async fn hx() -> (TmpDir, FakeCore, axum::Router) {
        let d = TmpDir::new("hello-card");
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let store = awgm_store::load(d.join("hello.json"), crate::data::HELLO_SCHEMA, |_| {}).unwrap();
        let core = Core::new(d.join("c.sock"), "hello".parse().unwrap());
        (d, fake, api::router(api::St::new(core, store)))
    }

    // B13. Мутации: не обрезать заметку; `пусто` не подставлять; лишнее поле туннеля в строку → красный.
    #[tokio::test]
    async fn card_shape_and_no_secrets() {
        let (_d, fake, app) = hx().await;
        let mut tunnel: Value = serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
        tunnel["state"] = json!("running");
        fake.rule("GET", "/tunnels", 200, json!([tunnel]));
        let row = |ru: &str, en: &str, value: Value| json!({"label": {"ru": ru, "en": en}, "value": value});
        let tail = row("Работающих туннелей", "Running tunnels", json!("1"));
        let (s, v) = ask(app.clone(), "GET", CARD, "").await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v, json!({"rows": [row("Заметка", "Note", json!({"ru": "пусто", "en": "empty"})), tail]}));
        let long = "n".repeat(70);
        ask(app.clone(), "PUT", NOTE_PATH, &json!({"note": long}).to_string()).await;
        let (_, v) = ask(app.clone(), "GET", CARD, "").await;
        assert_eq!(v, json!({"rows": [row("Заметка", "Note", json!("n".repeat(64))), tail]}));
        let secrets = [&tunnel["peer"]["publicKey"], &tunnel["peer"]["endpoint"], &tunnel["interface"]["addresses"][0]];
        assert_card(&v, &secrets.map(|s| s.as_str().unwrap()));
    }

    // B13. Мутация: пустоту проверять после обрезки → красный.
    #[tokio::test]
    async fn card_of_a_note_that_begins_with_spaces() {
        let (_d, fake, app) = hx().await;
        fake.rule("GET", "/tunnels", 200, json!([]));
        ask(app.clone(), "PUT", NOTE_PATH, &json!({"note": format!("{}x", " ".repeat(70))}).to_string()).await;
        let (_, v) = ask(app, "GET", CARD, "").await;
        assert_eq!(v["rows"][0]["value"], json!(" ".repeat(64)));
    }

    // B13. Мутации: не публиковать `hello.card`; публиковать без перемен → счёт не тот.
    #[tokio::test]
    async fn card_invalidated_on_change() {
        let (d, fake, app) = hx().await;
        let cards = || fake.requests().iter().filter(|r| r.path == "/events" && r.body["resource"] == RESOURCE).count();
        for _ in 0..2 {
            ask(app.clone(), "PUT", NOTE_PATH, r#"{"note":"x"}"#).await;
            assert_eq!(cards(), 1, "заметка");
        }
        let core = Core::new(d.join("c.sock"), "hello".parse().unwrap());
        let mut tunnel: Value = serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
        tunnel["state"] = json!("running");
        fake.rule("GET", "/tunnels", 200, json!([]));
        let mut last = None;
        crate::recount(&core, &mut last).await;
        fake.rule("GET", "/tunnels", 200, json!([tunnel]));
        for _ in 0..2 {
            crate::recount(&core, &mut last).await;
            assert_eq!(cards(), 2, "туннель заработал");
        }
    }
}
