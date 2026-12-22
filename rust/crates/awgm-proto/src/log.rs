//! Строки журнала модуля в stderr (MODULES.md §1 «Журнал»): `E ` — отказ, `W ` — деградация,
//! `I ` — сведения. Ядро читает трубу и ставит метку модуля. У ядра журнал свой. Под feature
//! `testkit` строки ещё и копятся в thread-local: тест модуля считает напечатанное.

use std::fmt::Display;
use std::io::Write;

pub fn error(msg: impl Display) {
    line('E', msg);
}

pub fn warn(msg: impl Display) {
    line('W', msg);
}

pub fn info(msg: impl Display) {
    line('I', msg);
}

fn line(level: char, msg: impl Display) {
    let line = format!("{level} {msg}");
    // Не `eprintln!`: он паникует, когда читателя трубы нет (ядро умерло).
    let _ = writeln!(std::io::stderr(), "{line}");
    #[cfg(feature = "testkit")]
    LINES.with(|l| l.borrow_mut().push(line));
}

#[cfg(feature = "testkit")]
thread_local! {
    static LINES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Строки журнала этого потока (всех уровней) с прошлого вызова.
#[cfg(feature = "testkit")]
pub fn take_lines() -> Vec<String> {
    LINES.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    // Мутация: не копить строку в `line` → красный.
    #[test]
    fn log_lines_collected_under_testkit() {
        super::error("a");
        super::warn(1);
        super::info("c");
        assert_eq!(super::take_lines(), ["E a", "W 1", "I c"]);
        assert!(super::take_lines().is_empty());
    }
}
