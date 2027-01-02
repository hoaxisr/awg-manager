//! The lines and ends of shoes, passed to the manager.

use super::*;
use crate::process::{last_words, rejection};

pub(super) struct ToManager {
    pub(super) tx: Sender<Msg>,
    /// Cut out of the lines and of what is said of a failure.
    pub(super) hidden: Mutex<Hidden>,
}

impl ToManager {
    pub(super) fn new(tx: Sender<Msg>) -> Self {
        Self { tx, hidden: Mutex::default() }
    }

    pub(super) fn hide(&self, line: &str) -> String {
        self.hidden.lock().expect("nothing panics under this lock").hide(line)
    }
}

impl Host for ToManager {
    fn log(&self, line: &str) {
        let shown = self.hide(line);
        match shown.split_once(' ') {
            Some(("E", text)) => log::error(text),
            Some(("W", text)) => log::warn(text),
            _ => log::info(shown.strip_prefix("I ").unwrap_or(&shown)),
        }
        if let Some(words) = last_words(&shown) {
            let _ = self.tx.send(Msg::LastWords(words.to_owned()));
        }
        if let Some(words) = rejection(&shown) {
            let _ = self.tx.send(Msg::Rejected(words.to_owned()));
        }
        // The name of a list is looked up, so it is read before the hiding.
        if let Some((name, error)) = rulelist::bootstrap_failure(line) {
            let (name, error) = (name.to_owned(), self.hide(error));
            let _ = self.tx.send(Msg::ListFailed { name, error });
        }
    }

    fn settled(&self, run: u64) {
        let _ = self.tx.send(Msg::Settled(run));
    }

    fn exited(&self, run: u64) {
        let _ = self.tx.send(Msg::Exited(run));
    }
}

#[cfg(test)]
pub(crate) fn test_host(tx: Sender<Msg>, proxies: &[ProxyGroup]) -> impl Host {
    let host = ToManager::new(tx);
    host.hidden.lock().expect("nothing panics under this lock").learn(proxies);
    host
}
