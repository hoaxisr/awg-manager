//! Запись в syslog роутера (B16): датаграмма `<приоритет>awgm-core[pid]: текст`, facility
//! daemon. Флеш не пишется.

// Подключает надзор за ядром (B15–B17); с первым вызовом `expect` перестанет собираться.
#![cfg_attr(not(test), expect(dead_code))]

use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

/// Датаграмма длиннее режется по границе символа.
const MAX: usize = 1000;
/// facility daemon (3) × 8.
const DAEMON: u8 = 24;

#[derive(Debug, Clone, Copy)]
pub enum Level {
    Error = 3,
    Warn = 4,
}

pub struct Syslog {
    sock: UnixDatagram,
    path: PathBuf,
}

impl Syslog {
    /// Нет приёмника — отказ сразу, а не на первой строке. Отправка не ждёт: у зависшего syslogd
    /// строка теряется с отказом, а читатель журнала ядра не встаёт.
    pub fn open(path: &Path) -> io::Result<Syslog> {
        let sock = UnixDatagram::unbound()?;
        sock.connect(path)?;
        sock.set_nonblocking(true)?;
        Ok(Syslog { sock, path: path.to_owned() })
    }

    /// Строка текста — сообщение; управляющие знаки заменяются пробелом (NUL оборвал бы строку
    /// у syslogd). Отправка по пути, а не по соединению: перезапущенный syslogd получает дальше.
    pub fn send(&self, level: Level, text: &str) -> io::Result<()> {
        for line in text.lines().filter(|l| !l.is_empty()) {
            let mut msg = format!("<{}>awgm-core[{}]: ", DAEMON + level as u8, std::process::id());
            msg.extend(line.chars().map(|c| if c.is_control() { ' ' } else { c }));
            msg.truncate(msg.floor_char_boundary(MAX));
            self.sock.send_to(msg.as_bytes(), &self.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;

    fn sink(path: &Path) -> UnixDatagram {
        let s = UnixDatagram::bind(path).unwrap();
        s.set_nonblocking(true).unwrap();
        s
    }

    /// Всё, что уже пришло (датаграммы unix доставляются внутри `send`).
    fn got(s: &UnixDatagram) -> Vec<Vec<u8>> {
        let mut buf = [0u8; 8192];
        std::iter::from_fn(|| s.recv(&mut buf).ok().map(|n| buf[..n].to_vec())).collect()
    }

    fn msg(pri: u8, text: &str) -> Vec<u8> {
        format!("<{pri}>awgm-core[{}]: {text}", std::process::id()).into_bytes()
    }

    // Мутации: другая facility; без деления по строкам; без замены управляющих → красный.
    #[test]
    fn syslog_line_format() {
        let d = TmpDir::new("syslog");
        let rx = sink(&d.join("log"));
        let log = Syslog::open(&d.join("log")).unwrap();
        log.send(Level::Error, "отказ").unwrap();
        assert_eq!(got(&rx), [msg(27, "отказ")]);
        log.send(Level::Warn, "a\tb\0c\x1b\r\n\nвторая\n").unwrap();
        assert_eq!(got(&rx), [msg(28, "a b c "), msg(28, "вторая")]);
    }

    // Мутации: без обрезки; обрезка по байту → красный. Сдвиг на 0..3 байта: при любой длине
    // pid граница хотя бы раз приходится внутрь трёхбайтного символа.
    #[test]
    fn syslog_long_line_cut_at_char_boundary() {
        let d = TmpDir::new("syslog");
        let rx = sink(&d.join("log"));
        let log = Syslog::open(&d.join("log")).unwrap();
        for pad in ["", "a", "ab"] {
            let text = format!("{pad}{}", "€".repeat(5000));
            log.send(Level::Error, &text).unwrap();
            let all = got(&rx);
            assert_eq!(all.len(), 1);
            let line = std::str::from_utf8(&all[0]).expect("UTF-8");
            assert!((MAX - 2..=MAX).contains(&line.len()), "{}", line.len());
            assert!(msg(27, &text).starts_with(&all[0]));
        }
    }

    // Мутации: отказ `connect` или `send_to` проглочен → красный.
    #[test]
    fn syslog_absent_socket_is_error_not_panic() {
        let d = TmpDir::new("syslog");
        assert!(Syslog::open(&d.join("log")).is_err());
        let rx = sink(&d.join("log"));
        let log = Syslog::open(&d.join("log")).unwrap();
        drop(rx);
        std::fs::remove_file(d.join("log")).unwrap();
        assert!(log.send(Level::Error, "x").is_err());
    }

    // Мутация: `send` по соединению → после перезапуска приёмника отказ, красный.
    #[test]
    fn syslog_survives_receiver_restart() {
        let d = TmpDir::new("syslog");
        let first = sink(&d.join("log"));
        let log = Syslog::open(&d.join("log")).unwrap();
        drop(first);
        std::fs::remove_file(d.join("log")).unwrap();
        let second = sink(&d.join("log"));
        log.send(Level::Warn, "x").unwrap();
        assert_eq!(got(&second), [msg(28, "x")]);
    }

    // Мутация: без `set_nonblocking` → `send` встаёт на полной очереди, ответа нет, красный.
    #[test]
    fn syslog_stuck_receiver_does_not_block() {
        let d = TmpDir::new("syslog");
        let _rx = sink(&d.join("log"));
        let log = Syslog::open(&d.join("log")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(std::iter::repeat_with(|| log.send(Level::Warn, "x")).find_map(Result::err)));
        let err = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("send ждёт").unwrap();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    }
}
