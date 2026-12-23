//! Единственное место печати крейта: строки `E `/`W `/`I ` в stderr (MODULES.md §1 «Журнал»).

pub use awgm_proto::log::{error, info, warn};
#[cfg(test)]
pub use awgm_proto::log::take_lines;
