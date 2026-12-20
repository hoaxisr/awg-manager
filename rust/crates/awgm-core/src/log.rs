//! Строки журнала ядра с уровнем: `E ` — отказ, `W ` — деградация, `I ` — сведения.
//! Журнал ядра — stderr (init-скрипт направляет его в файл/syslog); P4 заменит его журналом
//! приложения — все места печати уже здесь. В тестах строки ещё и копятся в thread-local:
//! тест считает напечатанное, а не флаг, которым печать гейтится. Тесты tokio по умолчанию
//! однопоточные — задачи рантайма пишут в тот же поток.

use std::fmt::Display;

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
    eprintln!("{line}");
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
