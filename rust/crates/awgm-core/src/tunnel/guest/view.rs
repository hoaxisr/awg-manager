//! Строка туннеля модуля в `GET /api/module-tunnels`. Пустое не пишется.

use awgm_proto::card::Text;
use awgm_proto::check::TunnelCheck;
use awgm_proto::events::ModuleState;
use awgm_proto::guest_tunnel::{GuestState, GuestTunnelId};
use awgm_proto::name::ModuleName;
use serde::{Serialize, Serializer};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub id: GuestTunnelId,
    pub module: ModuleName,
    pub module_state: ModuleState,
    pub name: String,
    pub kind: String,
    /// Нет, пока список не читался ни разу с запуска ядра.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// `None` — `unknown`: нынешний процесс модуля списка ещё не дал.
    #[serde(serialize_with = "or_unknown")]
    pub state: Option<GuestState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<Text>,
    /// Только с меткой этого модуля.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rx: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tx: Option<u64>,
    pub check: TunnelCheck,
}

fn or_unknown<S: Serializer>(s: &Option<GuestState>, out: S) -> Result<S::Ok, S::Error> {
    match s {
        Some(s) => s.serialize(out),
        None => out.serialize_str("unknown"),
    }
}
