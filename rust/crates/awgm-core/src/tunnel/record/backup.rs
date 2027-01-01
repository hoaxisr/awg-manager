//! Запись туннеля в резервной копии (backup B2, B3).

use super::*;

/// Намерение о туннеле. Без `Debug`: внутри ключи.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelBackup {
    pub(super) name: String,
    pub(super) enabled: bool,
    pub(super) backend: Backend,
    pub(super) default_route: bool,
    pub(super) wan: WanRef,
    pub(super) interface: AwgInterface,
    pub(super) peer: AwgPeer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) relay_port: Option<u16>,
    #[serde(default, skip_serializing_if = "is_default_check")]
    pub(super) check: CheckSettings,
    pub(super) created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) created_by: Option<ModuleName>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::adopt::from_copy")]
    pub(super) adopted_by: Option<ModuleName>,
}

impl Tunnel {
    /// Разбор без `..`: новое поле не компилируется, пока его не отнесли к намерению или к поставленному в
    /// системе.
    pub fn backup(&self) -> TunnelBackup {
        let Tunnel { name, enabled, backend, default_route, wan, interface, peer, relay_port, check, created_at, created_by, adopted_by, intent_rev: _, owned: _ } =
            self.clone();
        TunnelBackup { name, enabled, backend, default_route, wan, interface, peer, relay_port, check, created_at, created_by, adopted_by }
    }
}
