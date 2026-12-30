//! Состояние сервера — наблюдение (B25): включён ли он, запись не хранит.

use awgm_proto::core::Core;
use awgm_proto::error::ErrorBody;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::IfaceOut;
use serde::Serialize;

use crate::data::Data;
use crate::owned::entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Running,
    Stopped,
    /// На роутере нет: интерфейса записи нет или метка не наша.
    Missing,
    /// Не совпадает с записью: последняя правка не дошла (B5).
    Mismatch,
    /// Список интерфейсов роутера не прочитан: запись известна, остальное — нет.
    Unknown,
}

/// Интерфейсы роутера или почему их нет.
pub type Listed = Result<Vec<IfaceOut>, ErrorBody>;

/// Список для состояний; `fresh` — читать с роутера заново. Не прочитан — записи всё равно отдаются (B25).
pub async fn listed(core: &Core, fresh: bool) -> Listed {
    core.ndms_interfaces(fresh).await.map_err(|e| Fail::from(e).1)
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Status {
    pub state: State,
    /// Почему `unknown`.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<ErrorBody>,
}

pub fn status(list: &Result<Vec<IfaceOut>, ErrorBody>, data: &Data, server: &OwnId, mismatched: bool) -> Status {
    let list = match list {
        Ok(list) => list,
        Err(why) => return Status { state: State::Unknown, reason: Some(why.clone()) },
    };
    let state = match entry(list, data, server) {
        None => State::Missing,
        Some(_) if mismatched => State::Mismatch,
        Some(i) if i.conf == "running" => State::Running,
        Some(_) => State::Stopped,
    };
    Status { state, reason: None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{data, iface};

    // Мутации: `mismatched` раньше `Missing`; `conf` не смотрится; `state` вместо `conf`: красный.
    #[test]
    fn observe_b25_states() {
        let (data, id) = (data(), "s-0a1b2c3d".parse().expect("id"));
        let mut ours = iface("Wireguard2", "Wireguard", "Дом [awgm:awgserver/s-0a1b2c3d]", "10.8.0.1", "255.255.255.0");
        let state = |list: &[IfaceOut], mismatched| status(&Ok(list.to_vec()), &data, &id, mismatched).state;
        assert_eq!(state(&[ours.clone()], false), State::Running);
        assert_eq!(state(&[ours.clone()], true), State::Mismatch);
        ours.conf = "disabled".into();
        assert_eq!(state(&[ours.clone()], false), State::Stopped);
        ours.description = "Дом".into();
        assert_eq!(state(&[ours], false), State::Missing);
        assert_eq!(state(&[], true), State::Missing);
    }

    // Мутация: непрочитанный список — «нет на роутере» → красный.
    #[test]
    fn observe_b25_unread_list_is_not_missing() {
        let why = ErrorBody::new(awgm_proto::error::Code::NdmsTimeout, "NDMS не ответил");
        let got = status(&Err(why.clone()), &data(), &"s-0a1b2c3d".parse().expect("id"), true);
        assert_eq!(got, Status { state: State::Unknown, reason: Some(why) });
    }
}
