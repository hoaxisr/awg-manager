//! Who holds the right of the routing engine (B49).

use awgm_proto::core::CoreError;
use awgm_proto::fail::Fail;
use serde::Serialize;

use super::{St, blocking, from_core};
use crate::firc;
use crate::manager::lock;

#[derive(Serialize, Default)]
pub(crate) struct RightOut {
    pub(crate) held: bool,
    pub(crate) holder: Option<String>,
    /// The service outside AWGM that has its lock: with the right shoes is not
    /// started, without it an enable is refused.
    pub(crate) lock: Option<String>,
    pub(crate) error: Option<String>,
}

/// Read now.
pub(crate) async fn right(st: &St) -> Result<RightOut, Fail> {
    Ok(match st.core.exclusive().await {
        // The core looks at the locks for a holder only.
        Ok(state) if state.holder.is_none() => {
            let firc = st.firc.clone();
            let locked = blocking(move || firc.locked()).await?;
            // Asked after the lock was read: it is the module's own command
            // that holds it (B55). Its end is published.
            if lock(&st.shared).releasing {
                RightOut::default()
            } else {
                RightOut {
                    lock: matches!(locked, Ok(true)).then(|| firc::TITLE.to_owned()),
                    error: locked
                        .err()
                        .map(|e| format!("the lock of FIRC was not read: {e}")),
                    ..RightOut::default()
                }
            }
        }
        Ok(state) => {
            let holder = state.holder.map(|h| h.to_string());
            RightOut {
                held: holder.as_deref() == Some("shoes"),
                holder,
                ..RightOut::default()
            }
        }
        // Only the holder is answered with an error about the locks.
        Err(CoreError::Api { status, body }) => {
            let lock = body.details.as_ref().and_then(|d| d["lock"].as_str());
            RightOut {
                held: true,
                holder: Some("shoes".to_owned()),
                lock: lock.map(str::to_owned),
                error: (status != 409).then_some(body.message),
            }
        }
        Err(e) => return Err(from_core(e)),
    })
}
