//! Данные, где у каждого своего туннеля — отдельный аккаунт.

use awgm_mod_freevpn::data::ModuleData;
use awgm_mod_freevpn::warp::{TargetMode, TunnelAccount, WarpAccount};

/// Туннели `t-dead22` (на аккаунте рабочего слота) и `t-ded222` (на своём).
pub fn dead_and_dedicated(primary: WarpAccount, dedicated: WarpAccount) -> ModuleData {
    let entry = |id: &str, account| TunnelAccount { tunnel_mode: TargetMode::Kernel, tunnel_id: id.into(), account };
    ModuleData {
        account: Some(primary.clone()),
        owned: vec!["t-dead22".into(), "t-ded222".into()],
        tunnel_accounts: vec![entry("t-dead22", primary), entry("t-ded222", dedicated)],
        ..ModuleData::default()
    }
}
