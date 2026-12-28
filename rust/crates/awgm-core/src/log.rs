//! Строки журнала ядра с уровнем: `E ` — отказ, `W ` — деградация, `I ` — сведения. Строка идёт в журнал
//! приложения (`journal`) и в stderr: под надзором `E`, `W` и строки без уровня (паника) уходят в syslog
//! роутера (`run/supervise.rs`), `I` — никуда. В тестах строки ещё и копятся в thread-local:
//! тест считает напечатанное, а не флаг, которым печать гейтится. Тесты tokio по умолчанию
//! однопоточные — задачи рантайма пишут в тот же поток.

use std::fmt::Display;
use std::io::Write;
use std::panic::Location;

use crate::journal::{CORE, Level, journal};

#[track_caller]
pub(crate) fn error(msg: impl Display) {
    core(Level::Error, area(Location::caller().file()), msg);
}

#[track_caller]
pub(crate) fn warn(msg: impl Display) {
    core(Level::Warn, area(Location::caller().file()), msg);
}

#[track_caller]
pub(crate) fn info(msg: impl Display) {
    core(Level::Info, area(Location::caller().file()), msg);
}

fn core(level: Level, area: &'static str, msg: impl Display) {
    let text = msg.to_string();
    print(format!("{} {text}", level.letter()));
    journal().push(level, CORE, area, text);
}

/// Строка stderr модуля `name`.
pub(crate) fn module(name: &str, level: Level, text: &str) {
    print(format!("{} [{name}] {text}", level.letter()));
    journal().push(level, name, "", text.to_owned());
}

/// Подсистема по файлу вызова: `…/src/tunnel/task/run.rs` и `…/src/tunnel.rs` — `tunnel`.
fn area(file: &'static str) -> &'static str {
    let path = file.rsplit_once("src/").map_or(file, |(_, p)| p);
    path.split(['/', '.']).next().unwrap_or(path)
}

fn print(line: String) {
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

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: первый `src/` вместо последнего; без `#[track_caller]` — подсистема `log`.
    #[test]
    fn area_is_the_subsystem_of_the_caller() {
        assert_eq!(area("crates/awgm-core/src/tunnel/task/run.rs"), "tunnel");
        assert_eq!(area("/src/rust/crates/awgm-core/src/listen.rs"), "listen");
        let text = "area_is_the_subsystem_of_the_caller";
        crate::tunnel::check_words::tests::say(text);
        module("hello", Level::Warn, text);
        assert_eq!(take_lines(), [format!("W {text}"), format!("W [hello] {text}")]);
        let (_, all) = journal().read();
        let ours: Vec<_> = all.iter().filter(|e| e.text == text).map(|e| (e.source.as_str(), e.area)).collect();
        assert_eq!(ours, [("hello", ""), (CORE, "tunnel")]);
    }
}
