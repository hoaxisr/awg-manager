//! So many at a time, and of one client only so many (B97).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use awgm_proto::log;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub struct Limit {
    places: Arc<Semaphore>,
    size: usize,
    what: &'static str,
    said: AtomicBool,
    shares: Arc<Shares>,
}

/// What each client holds; one that holds nothing is not here.
struct Shares {
    most: usize,
    held: Mutex<BTreeMap<IpAddr, usize>>,
}

/// A part of what one client may hold. It goes back by itself, however the task
/// that has it ends.
pub struct Share {
    of: Arc<Shares>,
    client: IpAddr,
}

impl Limit {
    /// `size` in all, `most` of them for one client.
    pub fn new(size: usize, most: usize, what: &'static str) -> Self {
        let shares = Arc::new(Shares { most, held: Mutex::default() });
        Self { places: Arc::new(Semaphore::new(size)), size, what, said: AtomicBool::new(false), shares }
    }

    /// Waits in turn for a place. That there was none is said once: a crowd that
    /// comes and goes would fill the log.
    pub async fn place(&self) -> OwnedSemaphorePermit {
        if self.is_full() && !self.said.swap(true, Ordering::Relaxed) {
            log::warn(format_args!("DNS: {} {} at once, the rest wait", self.size, self.what));
        }
        Arc::clone(&self.places).acquire_owned().await.expect("never closed")
    }

    /// `None`: the client has all it may have.
    pub fn share(&self, client: IpAddr) -> Option<Share> {
        let mut held = self.shares.held();
        let count = held.entry(client).or_default();
        if *count == self.shares.most {
            return None;
        }
        *count += 1;
        Some(Share { of: Arc::clone(&self.shares), client })
    }

    pub fn is_full(&self) -> bool {
        self.places.available_permits() == 0
    }

    /// The free places, and how many clients hold a share.
    #[cfg(test)]
    pub fn state(&self) -> (usize, usize) {
        (self.places.available_permits(), self.shares.held().len())
    }
}

impl Shares {
    fn held(&self) -> MutexGuard<'_, BTreeMap<IpAddr, usize>> {
        self.held.lock().expect("nothing panics under this lock")
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        let mut held = self.of.held();
        if let Some(count) = held.get_mut(&self.client) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.client);
            }
        }
    }
}
