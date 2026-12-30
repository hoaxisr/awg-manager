//! A stand-in `iptables` in the directory of a test, and what it was asked.

use std::fs;
use std::path::Path;

use awgm_devkit::TmpDir;

use super::Netfilter;

pub(crate) fn iptables(d: &TmpDir) {
    d.script("iptables", include_str!("stand_in.sh"));
}

pub(crate) fn netfilter(d: &TmpDir) -> Netfilter {
    Netfilter { iptables: d.join("iptables"), hooks: d.join("netfilter.d"), ..Netfilter::default() }
}

/// The calls of the stand-in and its table, in a directory.
pub(crate) trait Calls {
    fn dir(&self) -> &Path;

    /// The calls since the last time.
    fn calls(&self) -> Vec<String> {
        let calls = lines(&self.dir().join("calls"));
        let _ = fs::remove_file(self.dir().join("calls"));
        calls
    }

    fn table(&self) -> Vec<String> {
        lines(&self.dir().join("nat"))
    }

    /// Puts these rules into the table, whoever left them.
    fn leave(&self, rules: &[&str]) {
        let table: String = rules.iter().map(|rule| format!("{rule}\n")).collect();
        fs::write(self.dir().join("nat"), table).expect("written");
    }

    /// Refuses the lines with this text from now on; an empty one refuses none.
    fn refuse(&self, text: &str) {
        let path = self.dir().join("nat-refuse");
        if text.is_empty() { fs::remove_file(path) } else { fs::write(path, text) }.expect("written");
    }
}

impl Calls for TmpDir {
    fn dir(&self) -> &Path {
        self
    }
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path).unwrap_or_default().lines().map(str::to_owned).collect()
}

/// What was left by a module that was killed: the chain with a rule to a port
/// nobody listens on, entered twice.
pub(crate) const LEFT: [&str; 5] = [
    "-A PREROUTING -j AWGM_SHOES_DNS",
    "-A PREROUTING -j AWGM_SHOES_DNS",
    "-A PREROUTING -j _NDM_DNAT",
    "-N AWGM_SHOES_DNS",
    "-A AWGM_SHOES_DNS -p udp -d 127.0.0.1 --dport 53 -j DNAT --to-destination :9",
];

/// The calls that take [`LEFT`] off.
pub(crate) const TAKEN_OFF: [&str; 6] = [
    "-S",
    "-D PREROUTING -j AWGM_SHOES_DNS",
    "-D PREROUTING -j AWGM_SHOES_DNS",
    "-D PREROUTING -j AWGM_SHOES_DNS",
    "-F AWGM_SHOES_DNS",
    "-X AWGM_SHOES_DNS",
];
