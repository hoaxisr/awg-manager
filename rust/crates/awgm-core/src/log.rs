//! Строка журнала уровня W. Журнал ядра — stderr (init-скрипт направляет его в файл/syslog).
//! В тестах строки ещё и копятся в thread-local: тест считает напечатанное, а не флаг,
//! которым печать гейтится. Тесты tokio по умолчанию однопоточные — задачи рантайма
//! пишут в тот же поток.

use std::fmt::Display;

pub(crate) fn warn(msg: impl Display) {
    let line = format!("W {msg}");
    eprintln!("{line}");
    #[cfg(test)]
    LINES.with(|l| l.borrow_mut().push(line));
}

#[cfg(test)]
thread_local! {
    static LINES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// W-строки этого потока с прошлого вызова.
#[cfg(test)]
pub(crate) fn take_warns() -> Vec<String> {
    LINES.with(|l| std::mem::take(&mut *l.borrow_mut()))
}
