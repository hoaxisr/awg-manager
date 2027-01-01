//! Проверка туннеля на проводе и в `core.json`: блок `check` записи, его правка, состояние в ответе
//! туннеля (MODULES.md §1) и событие модулям (§2).

use serde::{Deserialize, Serialize};

/// Способ проверки. `Http` — ответ 200…399 по адресу; `Warp` — страница Cloudflare `cdn-cgi/trace`: ещё и
/// город выхода, и признак WARP; `Icmp` — ответ на ping. Перечень пополняется.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckMethod {
    Http,
    Warp,
    Icmp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    /// Выключена в записи.
    Off,
    /// Интерфейс опущен либо путь до сервера нездоров: провалы не считаются.
    Paused,
    /// Идёт, но успеха после старта, паузы, смены настроек или сервера ещё не было.
    Waiting,
    Ok,
    /// Провалы подряд, порога ещё нет.
    Failing,
    Down,
}

/// Почему проба провалена.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckCause {
    NoLink,
    /// Выход — в городе из `excludeColos`.
    SkippedPlace,
    /// Сервер отвечает, но WARP на нём не работает: в ответе нет `warp=on|plus`.
    NotWarp,
}

/// Событие `tunnel.check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckEvent {
    Failed,
    Recovered,
    /// Серия ответов медленнее `maxLatencyMs`. Туннель при этом работает.
    Slow,
}

/// Блок `check` записи туннеля; нет поля — умолчание.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckSettings {
    pub enabled: bool,
    pub method: CheckMethod,
    /// Адрес для `http` (URL) и `icmp` (IPv4 или имя узла); пусто — общий (у `icmp` — его узел). У `warp` всегда пусто.
    pub target: String,
    pub interval_sec: u32,
    /// Провалов подряд до `down`.
    pub fail_threshold: u32,
    /// Коды городов Cloudflare, выход в которых — провал (`warp`).
    pub exclude_colos: Vec<String>,
    /// Убирать туннель из политик доступа роутера на пороге провалов и возвращать на место после двух удач
    /// (B11 п. 1, B12). Выключенное не пишется.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hold: bool,
    /// Ответ дольше, мс, — медленный; нет — задержку не считать.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_latency_ms: Option<u32>,
}

impl Default for CheckSettings {
    fn default() -> Self {
        CheckSettings {
            enabled: true,
            method: CheckMethod::Http,
            target: String::new(),
            interval_sec: 45,
            fail_threshold: 3,
            exclude_colos: Vec::new(),
            hold: false,
            max_latency_ms: None,
        }
    }
}

/// Правка блока `check`: нет поля — прежнее значение.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckEdit {
    pub enabled: Option<bool>,
    pub method: Option<CheckMethod>,
    pub target: Option<String>,
    pub interval_sec: Option<u32>,
    pub fail_threshold: Option<u32>,
    pub exclude_colos: Option<Vec<String>>,
    pub hold: Option<bool>,
    /// `null` — не считать.
    #[serde(default, deserialize_with = "crate::lenient::present")]
    pub max_latency_ms: Option<Option<u32>>,
}

/// Одна проба. Адреса выхода (`ip` из `cdn-cgi/trace`) здесь нет: он не хранится и не показывается.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckProbe {
    /// Секунды Unix.
    pub at: u64,
    pub ok: bool,
    /// Время TCP-соединения (у `icmp` — ответа на ping) без DNS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
    /// Код города выхода (`warp`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colo: String,
    /// Код страны (`warp`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<CheckCause>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Блок `check` в ответе туннеля.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelCheck {
    pub settings: CheckSettings,
    pub state: CheckState,
    /// Провалов подряд.
    pub fails: u32,
    /// Туннель работает, но отвечает медленно: была серия ответов дольше `maxLatencyMs`, быстрого после неё — нет.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub slow: bool,
    /// Первый провал серии, секунды Unix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_since: Option<u64>,
    /// Адрес, по которому проверка идёт на деле.
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<CheckProbe>,
    /// Описания политик доступа, из которых туннель убран до восстановления связи.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // B6. Мутации: `enabled` по умолчанию `false`; писать выключенный `hold` → красный.
    #[test]
    fn check_settings_defaults() {
        let s: CheckSettings = serde_json::from_str("{}").unwrap();
        let want = CheckSettings { enabled: true, method: CheckMethod::Http, target: String::new(), interval_sec: 45, fail_threshold: 3, exclude_colos: vec![], hold: false, max_latency_ms: None };
        assert_eq!(s, want);
        let json = r#"{"enabled":true,"method":"http","target":"","intervalSec":45,"failThreshold":3,"excludeColos":[]}"#;
        assert_eq!(serde_json::to_string(&s).unwrap(), json);
        let held: CheckSettings = serde_json::from_str(r#"{"hold":true}"#).unwrap();
        assert!(held.hold && serde_json::to_string(&held).unwrap().ends_with(r#","hold":true}"#));
        let quick: CheckSettings = serde_json::from_str(r#"{"maxLatencyMs":150}"#).unwrap();
        assert!(quick.max_latency_ms == Some(150) && serde_json::to_string(&quick).unwrap().ends_with(r#","maxLatencyMs":150}"#));
        let ping: CheckSettings = serde_json::from_str(r#"{"method":"icmp"}"#).unwrap();
        assert_eq!(ping.method, CheckMethod::Icmp);
    }

    // Правка — по полям (П11). Мутация: `#[serde(default)]` с готовыми значениями вместо `Option` → не собирается;
    // снять `deny_unknown_fields`; снять `present` — `null` значил бы «не прислано» → красный.
    #[test]
    fn check_edit_absent_field_is_none() {
        assert_eq!(serde_json::from_str::<CheckEdit>("{}").unwrap(), CheckEdit::default());
        let e: CheckEdit = serde_json::from_str(r#"{"method":"warp","intervalSec":30,"excludeColos":[]}"#).unwrap();
        let want = CheckEdit { method: Some(CheckMethod::Warp), interval_sec: Some(30), exclude_colos: Some(vec![]), ..CheckEdit::default() };
        assert_eq!(e, want);
        assert!(serde_json::from_str::<CheckEdit>(r#"{"interval":30}"#).is_err());
        let latency = |s: &str| serde_json::from_str::<CheckEdit>(s).unwrap().max_latency_ms;
        assert_eq!((latency(r#"{"maxLatencyMs":150}"#), latency(r#"{"maxLatencyMs":null}"#)), (Some(Some(150)), Some(None)));
    }

    // Пустое в ответ не пишется; полный — с причиной. Мутация: снять `skip_serializing_if` у `error` → красный.
    #[test]
    fn tunnel_check_bytes() {
        let probe = CheckProbe { at: 5, ok: true, latency_ms: Some(41), colo: String::new(), loc: String::new(), cause: None, error: String::new() };
        let t = TunnelCheck { settings: CheckSettings::default(), state: CheckState::Ok, fails: 0, slow: false, failing_since: None, target: "http://a/".into(), last: Some(probe), holds: vec![] };
        let settings = serde_json::to_string(&t.settings).unwrap();
        let want = format!(r#"{{"settings":{settings},"state":"ok","fails":0,"target":"http://a/","last":{{"at":5,"ok":true,"latencyMs":41}}}}"#);
        assert_eq!(serde_json::to_string(&t).unwrap(), want);
        let slow = TunnelCheck { slow: true, ..t.clone() };
        assert!(serde_json::to_string(&slow).unwrap().contains(r#""state":"ok","fails":0,"slow":true,"target""#));
        let probe = CheckProbe { at: 5, ok: false, latency_ms: None, colo: "DME".into(), loc: "RU".into(), cause: Some(CheckCause::SkippedPlace), error: "e".into() };
        let t = TunnelCheck { state: CheckState::Down, fails: 3, failing_since: Some(4), last: Some(probe), ..t };
        let want = format!(
            r#"{{"settings":{settings},"state":"down","fails":3,"failingSince":4,"target":"http://a/","last":{{"at":5,"ok":false,"colo":"DME","loc":"RU","cause":"skipped_place","error":"e"}}}}"#
        );
        assert_eq!(serde_json::to_string(&t).unwrap(), want);
        assert_eq!(serde_json::from_str::<TunnelCheck>(&want).unwrap(), t);
        let held = TunnelCheck { holds: vec!["Гости".into()], ..t };
        assert!(serde_json::to_string(&held).unwrap().ends_with(r#","holds":["Гости"]}"#));
    }
}
