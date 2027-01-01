//! Запись в syslog роутера (B16): датаграмма `<приоритет>дата awgm-core[pid]: текст`, facility
//! daemon. Флеш не пишется. Дата обязательна: без неё роутер берёт за дату наше имя, и на его странице
//! «Журнал» вместо времени стоит «month.awgm-core[10649» (KN-1810, 5.02.C.2).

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
    Info = 6,
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `Jan  1 09:05:03` — дата syslog (RFC 3164): месяц по-английски, день с пробелом.
fn stamp(t: &libc::tm) -> String {
    format!("{} {:>2} {:02}:{:02}:{:02}", MONTHS[t.tm_mon as usize], t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec)
}

/// Сейчас по часам роутера: пояс — из `TZ`, его ставит init-скрипт (B14).
fn now() -> libc::tm {
    // SAFETY: `tm` — C-структура без инвариантов, нули валидны; `time` и `localtime_r` пишут только по данным
    // указателям. Отказ `localtime_r` (год не влез) оставил бы нули — годную дату.
    unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        t.tm_mday = 1;
        libc::localtime_r(&libc::time(std::ptr::null_mut()), &mut t);
        t
    }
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

    /// `pid` — чьи это слова: строки ядра шлёт надзор. Строка текста — сообщение; управляющие знаки заменяются пробелом (NUL оборвал бы строку
    /// у syslogd). Отправка по пути, а не по соединению: перезапущенный syslogd получает дальше.
    pub fn send(&self, pid: u32, level: Level, text: &str) -> io::Result<()> {
        let date = stamp(&now());
        for line in text.lines().filter(|l| !l.is_empty()) {
            let mut msg = format!("<{}>{date} awgm-core[{pid}]: ", DAEMON + level as u8);
            msg.extend(line.chars().map(|c| if c.is_control() { ' ' } else { c }));
            msg.truncate(msg.floor_char_boundary(MAX));
            self.sock.send_to(msg.as_bytes(), &self.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testutil::TmpDir;

    const PID: u32 = 4321;

    pub(crate) fn sink(path: &Path) -> UnixDatagram {
        let s = UnixDatagram::bind(path).unwrap();
        s.set_nonblocking(true).unwrap();
        s
    }

    /// Длина даты с пробелом после неё.
    const DATE: usize = 16;

    /// Всё, что уже пришло (датаграммы unix доставляются внутри `send`), без даты: её вид проверен здесь.
    pub(crate) fn got(s: &UnixDatagram) -> Vec<Vec<u8>> {
        let mut buf = [0u8; 8192];
        std::iter::from_fn(|| s.recv(&mut buf).ok().map(|n| undated(&buf[..n]))).collect()
    }

    fn undated(line: &[u8]) -> Vec<u8> {
        let at = line.iter().position(|&b| b == b'>').expect("приоритет") + 1;
        let date = std::str::from_utf8(&line[at..at + DATE]).expect("дата");
        let shape: String = date.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
        let month = MONTHS.iter().any(|m| shape.starts_with(m));
        assert!(month && [" 00 00:00:00 ", "  0 00:00:00 "].contains(&&shape[3..]), "{date:?}");
        [&line[..at], &line[at + DATE..]].concat()
    }

    fn msg(pri: u8, text: &str) -> Vec<u8> {
        format!("<{pri}>awgm-core[{PID}]: {text}").into_bytes()
    }

    // Мутации: месяц с нуля вместо имени; день без пробела; часы без нуля → красный.
    #[test]
    fn syslog_date_is_what_the_router_reads() {
        let mut t = now();
        (t.tm_mon, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec) = (0, 1, 9, 5, 3);
        assert_eq!(stamp(&t), "Jan  1 09:05:03");
        (t.tm_mon, t.tm_mday, t.tm_hour) = (11, 31, 23);
        assert_eq!(stamp(&t), "Dec 31 23:05:03");
    }

    // Мутации: другая facility; без деления по строкам; без замены управляющих → красный.
    #[test]
    fn syslog_line_format() {
        let d = TmpDir::new("syslog");
        let rx = sink(&d.join("log"));
        let log = Syslog::open(&d.join("log")).unwrap();
        log.send(PID, Level::Error, "отказ").unwrap();
        assert_eq!(got(&rx), [msg(27, "отказ")]);
        log.send(PID, Level::Warn, "a\tb\0c\x1b\r\n\nвторая\n").unwrap();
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
            log.send(PID, Level::Error, &text).unwrap();
            let all = got(&rx);
            assert_eq!(all.len(), 1);
            let line = std::str::from_utf8(&all[0]).expect("UTF-8");
            assert!((MAX - 2..=MAX).contains(&(line.len() + DATE)), "{}", line.len());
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
        assert!(log.send(PID, Level::Error, "x").is_err());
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
        log.send(PID, Level::Warn, "x").unwrap();
        assert_eq!(got(&second), [msg(28, "x")]);
    }

    // Мутация: без `set_nonblocking` → `send` встаёт на полной очереди, ответа нет, красный.
    #[test]
    fn syslog_stuck_receiver_does_not_block() {
        let d = TmpDir::new("syslog");
        let _rx = sink(&d.join("log"));
        let log = Syslog::open(&d.join("log")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(std::iter::repeat_with(|| log.send(PID, Level::Warn, "x")).find_map(Result::err)));
        let err = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("send ждёт").unwrap();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    }
}
