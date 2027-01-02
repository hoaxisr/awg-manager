//! One stream of shoes the manager follows (B59, B102).

use crate::controller::{ControllerError, StreamCloser};

#[derive(Default)]
pub(super) struct Watch {
    /// The open one, with its number.
    open: Option<(u64, StreamCloser)>,
    opened: u64,
    /// A lost stream is opened once more at once: there was a reason to
    /// converge, or other news, since the last time that was done.
    pub(super) again: bool,
}

impl Watch {
    /// Opens the stream with `with`, which gets its number, unless one is open.
    pub(super) fn open(
        &mut self,
        with: impl FnOnce(u64) -> Result<StreamCloser, ControllerError>,
    ) -> Result<(), ControllerError> {
        if !self.is_open() {
            self.opened += 1;
            self.open = Some((self.opened, with(self.opened)?));
        }
        Ok(())
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Whether this is the number of the open one: what an earlier one still
    /// says is nobody's.
    pub(super) fn is(&self, number: u64) -> bool {
        self.open.as_ref().is_some_and(|(open, _)| *open == number)
    }

    /// The stream ended of itself: whether to open it once more at once.
    pub(super) fn lost(&mut self) -> bool {
        self.open = None;
        std::mem::take(&mut self.again)
    }

    pub(super) fn close(&mut self) {
        if let Some((_, closer)) = self.open.take() {
            closer.close();
        }
    }
}
