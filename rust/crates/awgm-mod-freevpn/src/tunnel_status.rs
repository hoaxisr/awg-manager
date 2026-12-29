//! Состояние туннеля одним словом и цветом — одно у карточки «Обзора» (B80) и у страницы (B43).

use awgm_proto::card::{Tone, l10n};
use awgm_proto::check::{CheckCause, CheckState};
use awgm_proto::manifest::L10n;
use awgm_proto::tunnel::{Tunnel, TunnelState};
use serde::Serialize;

/// Страница решает по коду, что показать рядом; список кодов в ней — `StatusCode` в `api.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Working,
    Connecting,
    Checking,
    Swapping,
    NoLink,
    Moved,
    NotWarp,
    Paused,
    Off,
    Error,
}

impl Code {
    fn of(t: &Tunnel, searching: bool) -> Code {
        if !t.enabled {
            return Code::Off;
        }
        if t.state == TunnelState::Error {
            return Code::Error;
        }
        let by_state = if t.state == TunnelState::Running { Code::Working } else { Code::Connecting };
        let last = t.check.last.as_ref();
        let cause = last.and_then(|p| p.cause);
        match t.check.state {
            CheckState::Ok | CheckState::Failing => Code::Working,
            CheckState::Waiting | CheckState::Down if searching => Code::Swapping,
            CheckState::Waiting => Code::Checking,
            // Сервер снова ответил, но обрыв ядро закрывает второй удачей подряд.
            CheckState::Down if last.is_some_and(|p| p.ok) => Code::Checking,
            // «Нет связи» — только если её нет: переехавший сервер и сервер без WARP отвечают.
            CheckState::Down => match cause {
                Some(CheckCause::SkippedPlace) => Code::Moved,
                Some(CheckCause::NotWarp) => Code::NotWarp,
                _ => Code::NoLink,
            },
            // Без неудачной пробы это не обрыв: интерфейс ещё поднимается или проверка начинается заново.
            CheckState::Paused if cause == Some(CheckCause::NoLink) => Code::Paused,
            CheckState::Paused | CheckState::Off => by_state,
        }
    }

    fn look(self) -> (&'static str, &'static str, Tone) {
        match self {
            Code::Working => ("Работает", "Working", Tone::Ok),
            Code::Connecting => ("Подключается", "Connecting", Tone::Warn),
            Code::Checking => ("Проверяем", "Checking", Tone::Warn),
            Code::Swapping => ("Меняем сервер", "Switching server", Tone::Warn),
            Code::NoLink => ("Нет связи", "No connection", Tone::Err),
            Code::Moved => ("Сервер переехал", "Server moved", Tone::Err),
            Code::NotWarp => ("WARP не работает", "WARP not working", Tone::Err),
            Code::Paused => ("Ждёт интернета", "Waiting for internet", Tone::Off),
            Code::Off => ("Выключен", "Off", Tone::Off),
            Code::Error => ("Ошибка", "Error", Tone::Err),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub code: Code,
    pub tone: Tone,
    pub text: L10n,
}

impl Status {
    /// `searching` — туннелю ищется сервер, и поиск показывают (`Book::searching`).
    pub(crate) fn of(t: &Tunnel, searching: bool) -> Status {
        let code = Code::of(t, searching);
        let (ru, en, tone) = code.look();
        Status { code, tone, text: l10n(ru, en) }
    }
}

#[cfg(test)]
#[path = "tunnel_status_tests.rs"]
mod tests;
