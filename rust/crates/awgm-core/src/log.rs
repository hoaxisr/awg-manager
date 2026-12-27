//! Строки журнала ядра с уровнем: `E ` — отказ, `W ` — деградация, `I ` — сведения.
//! Журнал ядра — stderr: под надзором `E`, `W` и строки без уровня (паника) уходят в syslog роутера
//! (`run/supervise.rs`), `I` — никуда. P4 заменит его журналом
//! приложения — все места печати уже здесь. В тестах строки ещё и копятся в thread-local:
//! тест считает напечатанное, а не флаг, которым печать гейтится. Тесты tokio по умолчанию
//! однопоточные — задачи рантайма пишут в тот же поток.

use std::fmt::Display;
use std::io::Write;

pub(crate) fn error(msg: impl Display) {
    line('E', msg);
}

pub(crate) fn warn(msg: impl Display) {
    line('W', msg);
}

pub(crate) fn info(msg: impl Display) {
    line('I', msg);
}

fn line(level: char, msg: impl Display) {
    let line = format!("{level} {msg}");
    // Не `eprintln!`: он паникует, когда читателя трубы нет.
    let _ = writeln!(std::io::stderr(), "{line}");
    #[cfg(test)]
    LINES.with(|l| l.borrow_mut().push(line));
}

#[cfg(test)]
thread_local! {
    static LINES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Строки журнала этого потока (всех уровней) с прошлого вызова.
#[cfg(test)]
pub(crate) fn take_lines() -> Vec<String> {
    LINES.with(|l| std::mem::take(&mut *l.borrow_mut()))
}
