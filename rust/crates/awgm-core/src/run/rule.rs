//! Что делать, когда ядро кончилось (Q2, ADR-0009): перезапуск — по причине, без таймеров и счётчиков.

use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

/// Код выхода ядра «запусти меня снова»: перезапуск просил пользователь, это не авария.
pub const EXIT_RESTART: u8 = 100;

/// Докуда дошло это ядро. После перезапуска — снова `Starting`: вторая смерть без нового `Ready`
/// оставляет ядро лежать.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Starting,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Exit {
    Code(u8),
    Signal(i32),
}

impl From<ExitStatus> for Exit {
    fn from(s: ExitStatus) -> Exit {
        // `code` пуст ровно у убитого сигналом; код процесса — один байт.
        s.code().map_or_else(|| Exit::Signal(s.signal().unwrap_or(0)), |c| Exit::Code(c as u8))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Restart,
    /// Авария, после которой ядро не поднимают.
    Stay,
    /// Конец по просьбе.
    Done,
}

/// `stopping` — надзор сам остановил ядро по просьбе `stop`. `failed` — после отказа с кодом ядро уже
/// поднимали: такой перезапуск — один на весь надзор, новый `Ready` его не возвращает.
pub fn next(phase: Phase, exit: Exit, stopping: bool, failed: bool) -> Action {
    match (exit, phase) {
        _ if stopping => Action::Done,
        (Exit::Code(0), _) => Action::Done,
        (Exit::Code(EXIT_RESTART), _) => Action::Restart,
        (Exit::Signal(_), Phase::Ready) => Action::Restart,
        // Ненулевой код после готовности — ядро остановилось само (читатель событий роутера кончился).
        (Exit::Code(_), Phase::Ready) if !failed => Action::Restart,
        (_, _) => Action::Stay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: перезапуск после сигнала до готовности; `Stay` на сигнал после неё; перезапуск при `stopping`;
    // `EXIT_RESTART` как прочие коды; код после готовности → `Stay`; `failed` не учтён; `failed` у сигнала — красный.
    #[test]
    fn rule_table() {
        use Action::*;
        let table = [
            (Exit::Code(0), Done, Done),
            (Exit::Code(1), Stay, Restart),
            (Exit::Code(EXIT_RESTART), Restart, Restart),
            (Exit::Signal(libc::SIGABRT), Stay, Restart),
            (Exit::Signal(libc::SIGKILL), Stay, Restart),
        ];
        for (exit, starting, ready) in table {
            assert_eq!(next(Phase::Starting, exit, false, false), starting, "{exit:?} до готовности");
            assert_eq!(next(Phase::Ready, exit, false, false), ready, "{exit:?} после готовности");
            let again = if exit == Exit::Code(1) { Stay } else { ready };
            assert_eq!(next(Phase::Ready, exit, false, true), again, "{exit:?} после прежнего отказа");
            for phase in [Phase::Starting, Phase::Ready] {
                assert_eq!(next(phase, exit, true, false), Done, "{exit:?} при остановке");
            }
        }
    }
}
