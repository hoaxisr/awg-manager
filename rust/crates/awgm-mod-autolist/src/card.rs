//! Карточка «Обзора» (B22): идёт ли поиск и сколько найдено — без доменов.

use awgm_proto::card::{Card, Row, Tone, l10n};
use axum::extract::State;
use axum::response::Json;

use crate::life::St;
use crate::shoes::Shoes;

pub const RESOURCE: &str = "autolist.card";

pub async fn get(State(st): State<St>) -> Json<Card> {
    let (data, v) = (st.store.get(), st.desk.view());
    let (word, tone) = if !data.enabled {
        (l10n("Выключен", "Off"), Tone::Off)
    } else if v.watching == Ok(true) {
        (l10n("Включён", "On"), Tone::Ok)
    } else if v.watching.is_err() {
        (l10n("Не работает", "Not working"), Tone::Err)
    } else if v.shoes == Shoes::NoRule {
        (l10n("Не выбран выход", "No exit chosen"), Tone::Warn)
    } else if v.shoes == Shoes::NoDns {
        (l10n("Нужен Fake DNS", "Needs Fake DNS"), Tone::Warn)
    } else {
        (l10n("Ждёт Shoes", "Waiting for Shoes"), Tone::Warn)
    };
    Json(Card {
        rows: vec![
            Row::new(l10n("Поиск сайтов", "Site search"), word).tone(tone),
            Row::new(l10n("Найдено", "Found"), v.found.len().to_string()),
            Row::new(l10n("Добавлено", "Added"), data.added.len().to_string()),
        ],
    })
}
