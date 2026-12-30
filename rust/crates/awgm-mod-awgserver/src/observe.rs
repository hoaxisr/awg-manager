//! Состояние сервера — наблюдение (B25): включён ли он, запись не хранит.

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
}

pub fn state(list: &[IfaceOut], data: &Data, server: &OwnId, mismatched: bool) -> State {
    match entry(list, data, server) {
        None => State::Missing,
        Some(_) if mismatched => State::Mismatch,
        Some(i) if i.conf == "running" => State::Running,
        Some(_) => State::Stopped,
    }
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
        assert_eq!(state(&[ours.clone()], &data, &id, false), State::Running);
        assert_eq!(state(&[ours.clone()], &data, &id, true), State::Mismatch);
        ours.conf = "disabled".into();
        assert_eq!(state(&[ours.clone()], &data, &id, false), State::Stopped);
        ours.description = "Дом".into();
        assert_eq!(state(&[ours], &data, &id, false), State::Missing);
        assert_eq!(state(&[], &data, &id, true), State::Missing);
    }
}
