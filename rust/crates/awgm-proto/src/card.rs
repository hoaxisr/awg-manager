//! Карточка модуля на «Обзоре» (MODULES.md §6): объявление в манифесте и тело ответа
//! `GET /api/m/<имя>/card`. Проверяет ответ панель, ядро пропускает его как есть; здесь — форма,
//! чтобы модуль выпуска не мог собрать негодную.

use serde::{Deserialize, Serialize};

use crate::manifest::{L10n, Manifest};

/// Пределы, по которым панель режет ответ: строк, символов в тексте, байт тела.
pub const ROWS_MAX: usize = 8;
pub const TEXT_MAX: usize = 128;
pub const BODY_MAX: usize = 16 * 1024;

/// Поле `card` манифеста. Ещё нужен ресурс `<имя>.card` в `resources`: им модуль сообщает, что
/// карточку пора перечитать.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CardDecl {
    /// Страница по ссылке из заголовка; нет — первый пункт меню.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    /// Нет — `title` модуля.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<L10n>,
}

impl CardDecl {
    /// Объявление с подставленными умолчаниями: `title` есть всегда, `href` — если есть куда.
    pub fn resolved(&self, m: &Manifest) -> CardDecl {
        CardDecl {
            title: Some(self.title.clone().unwrap_or_else(|| m.title.clone())),
            href: self.href.clone().or_else(|| m.menu.first().map(|i| i.href.clone())),
        }
    }
}

/// Подпись на двух языках.
pub fn l10n(ru: impl Into<String>, en: impl Into<String>) -> L10n {
    L10n { ru: ru.into(), en: en.into() }
}

/// Не длиннее `max` символов; обрезанное кончается многоточием, как у панели.
pub fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max.saturating_sub(1)).chain(['…']).collect()
}

/// Не больше `room` строк: не поместившиеся заменяет последняя — сколько их.
pub fn fit(mut rows: Vec<Row>, room: usize) -> Vec<Row> {
    if rows.len() > room {
        let left = rows.len() - room.saturating_sub(1);
        rows.truncate(room - 1);
        rows.push(Row::new(l10n("Ещё", "More"), left.to_string()));
    }
    rows
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Card {
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub label: Text,
    pub value: Text,
    /// Значение значком.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    /// Подпись становится ссылкой.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
}

impl Row {
    pub fn new(label: impl Into<Text>, value: impl Into<Text>) -> Row {
        Row { label: label.into(), value: value.into(), tone: None, href: None }
    }

    pub fn tone(mut self, tone: Tone) -> Row {
        self.tone = Some(tone);
        self
    }

    pub fn href(mut self, href: impl Into<String>) -> Row {
        self.href = Some(href.into());
        self
    }
}

/// Только текст, разметка не исполняется.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Text {
    Plain(String),
    L10n(L10n),
}

impl From<&str> for Text {
    fn from(s: &str) -> Text {
        Text::Plain(s.to_owned())
    }
}

impl From<String> for Text {
    fn from(s: String) -> Text {
        Text::Plain(s)
    }
}

impl From<L10n> for Text {
    fn from(l: L10n) -> Text {
        Text::L10n(l)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Ok,
    Warn,
    Err,
    Off,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутации: лишние строки отбрасываются молча; счёт без строки, занятой под «Ещё» → красный.
    #[test]
    fn card_fit_tells_what_is_left() {
        let rows = |n: usize| (0..n).map(|i| Row::new("a", i.to_string())).collect::<Vec<_>>();
        assert_eq!(fit(rows(3), 3), rows(3));
        let cut = fit(rows(5), 3);
        assert_eq!(cut[..2], rows(2)[..]);
        assert_eq!(cut[2], Row::new(l10n("Ещё", "More"), "3"));
    }

    // Мутации: ключи `null` вместо отсутствия; тон с заглавной → красный.
    #[test]
    fn card_wire_format() {
        let l = |ru: &str, en: &str| L10n { ru: ru.into(), en: en.into() };
        let card = Card {
            rows: vec![
                Row::new(l("Состояние", "Status"), l("Работает", "Running")).tone(Tone::Warn),
                Row::new("Германия", "41 мс".to_owned()).href("/x/x-telegram/servers/de"),
            ],
        };
        assert_eq!(
            serde_json::to_value(card).unwrap(),
            json!({"rows": [
                {"label": {"ru": "Состояние", "en": "Status"}, "value": {"ru": "Работает", "en": "Running"}, "tone": "warn"},
                {"label": "Германия", "value": "41 мс", "href": "/x/x-telegram/servers/de"}
            ]})
        );
    }
}
