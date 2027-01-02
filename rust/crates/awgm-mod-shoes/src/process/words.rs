//! How bad shoes says a line of its output is.

use super::REJECTED;

/// Reads the lines of one run in order.
#[derive(Default)]
pub(super) struct Words {
    /// The line before was the place of a panic: this one says what it was.
    panicked: bool,
}

impl Words {
    /// The level of `line` for the journal: `E`, `W` or `I`.
    ///
    /// The logger of shoes writes it itself: `[<time> <LEVEL> <target>] <text>`
    /// (`src/logging.rs`). What ends shoes is printed past the logger, always in
    /// one of three forms: `shoes: <error>` ahead of exit status 1
    /// (`src/cli.rs`), a panic, and memory that ran out. So is a refused reload,
    /// after which shoes goes on. Anything else printed so tells of the work.
    pub(super) fn level(&mut self, line: &str) -> char {
        if let Some(record) = line.strip_prefix('[') {
            return match record.split(' ').nth(1) {
                Some("ERROR") => 'E',
                Some("WARN") => 'W',
                _ => 'I',
            };
        }
        let said = self.panicked;
        self.panicked = line.starts_with("thread '") && line.contains(" panicked at ");
        let out_of_memory = line.starts_with("memory allocation of ") && line.ends_with(" bytes failed");
        match said || self.panicked || out_of_memory || line.starts_with("shoes: ") {
            true => 'E',
            false if line.starts_with(REJECTED) => 'W',
            false => 'I',
        }
    }
}

/// Whether `line` is a failure of a connection from this router, through the entry for
/// checks (B107): `[…] 127.0.0.1:<port> finished with error: …` (`src/tcp/tcp_server.rs`).
pub(super) fn of_a_check(line: &str) -> bool {
    let text = line.strip_prefix('[').and_then(|record| record.split_once("] "));
    text.is_some_and(|(_, text)| text.starts_with("127.0.0.1:") && text.contains(" finished with error: "))
}

/// What `line`, as the host is given it, says of the end of shoes, if that is
/// what it is about. An error of the logger is of one connection or query.
pub fn last_words(line: &str) -> Option<&str> {
    let text = line.strip_prefix("E shoes: ").filter(|text| !text.starts_with('['))?;
    Some(text.strip_prefix("shoes: ").unwrap_or(text))
}

/// Why a reload was refused, from `line` as the host is given it: `Reload
/// rejected; <what goes on>: <error>` (`src/process.rs`).
pub fn rejection(line: &str) -> Option<&str> {
    let (_, error) = line.strip_prefix("W shoes: ")?.strip_prefix(REJECTED)?.split_once(": ")?;
    Some(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    // B104. The forms are those of shoes `98274cc`. Mutations: the level of the
    // logger not read, or read from the text; any of the three ends missed; the
    // message of a panic not read, or the line after it read too: red.
    #[test]
    fn b104_the_level_is_the_one_shoes_says() {
        let mut words = Words::default();
        for (line, level, last) in [
            ("Servers ready", 'I', None),
            ("[2027-01-02T10:02:52.511 ERROR shoes::tun] Failed to connect", 'E', None),
            ("[2027-01-02T10:02:52.511 WARN shoes::dns] slow", 'W', None),
            ("[2027-01-02T10:02:52.511 INFO shoes::dns] ERROR is a word", 'I', None),
            ("shoes: Could not validate: no", 'E', Some("Could not validate: no")),
            ("thread 'main' (7) panicked at src/a.rs:1:2:", 'E', Some("thread 'main' (7) panicked at src/a.rs:1:2:")),
            ("index out of bounds", 'E', Some("index out of bounds")),
            ("Reload rejected; current servers retained: a: b", 'W', None),
            ("note: run with `RUST_BACKTRACE=1`", 'I', None),
            ("memory allocation of 4096 bytes failed", 'E', Some("memory allocation of 4096 bytes failed")),
        ] {
            assert_eq!(words.level(line), level, "{line}");
            let told = format!("{level} shoes: {line}");
            assert_eq!(last_words(&told), last, "{line}");
            assert_eq!(rejection(&told), line.contains("rejected").then_some("a: b"), "{line}");
        }
    }
}
