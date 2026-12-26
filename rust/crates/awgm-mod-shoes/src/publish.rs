//! What the module tells the panel to read again.

use awgm_proto::core::Core;
use awgm_proto::events::Publish;
use tokio::runtime::Handle;

use crate::log;

pub const MODEL: &str = "shoes.model";
pub const STATE: &str = "shoes.state";
/// The card of the overview (`card.rs`).
pub const CARD: &str = "shoes.card";

/// An invalidation for the panel, from the thread of the manager.
pub fn publish(rt: &Handle, core: &Core, resource: &str) {
    rt.block_on(send(core, resource));
}

/// A change the user made through the API: the card shows it too.
pub async fn publish_change(core: &Core, resource: &str) {
    send(core, resource).await;
    send(core, CARD).await;
}

/// A failure is a warning: the change happened.
pub async fn send(core: &Core, resource: &str) {
    let publish = Publish::Invalidate {
        resource: resource.to_owned(),
        reason: "changed".to_owned(),
    };
    if let Err(e) = core.publish(&publish).await {
        log::warn(format_args!("{resource} was not published: {e}"));
    }
}
