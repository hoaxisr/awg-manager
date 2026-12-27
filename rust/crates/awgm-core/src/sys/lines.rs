//! Строки из трубы дочернего процесса: чтение без ожидания, длина строки ограничена.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};

use tokio::net::unix::pipe;

/// Строка длиннее режется, остаток до `\n` отбрасывается.
pub const LINE_MAX: usize = 4096;

pub struct Lines {
    pipe: pipe::Receiver,
    open: bool,
    /// Недочитанная строка; `skip` — она уже отрезана, ждём `\n`.
    line: Vec<u8>,
    skip: bool,
}

impl Lines {
    pub fn new(fd: OwnedFd) -> io::Result<Lines> {
        Ok(Lines { pipe: pipe::Receiver::from_owned_fd(fd)?, open: true, line: Vec::new(), skip: false })
    }

    /// Есть что читать; труба кончилась — не кончается.
    pub async fn readable(&self) {
        if !self.open {
            std::future::pending::<()>().await;
        }
        let _ = self.pipe.readable().await;
    }

    /// Полные строки из одного куска трубы.
    pub fn read(&mut self) -> Vec<String> {
        let mut buf = [0u8; LINE_MAX];
        match self.pipe.try_read(&mut buf) {
            Ok(n @ 1..) => self.feed(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Vec::new(),
            Ok(0) | Err(_) => {
                self.open = false;
                Vec::new()
            }
        }
    }

    fn feed(&mut self, mut b: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        while !b.is_empty() {
            let nl = b.iter().position(|&c| c == b'\n');
            let (seg, end) = match nl {
                Some(i) => (&b[..i], true),
                None => (b, false),
            };
            b = nl.map_or(&[][..], |i| &b[i + 1..]);
            if self.skip {
                self.skip = !end;
                continue;
            }
            let room = LINE_MAX - self.line.len();
            self.line.extend_from_slice(&seg[..seg.len().min(room)]);
            if seg.len() > room || end {
                out.push(text(std::mem::take(&mut self.line)));
                self.skip = seg.len() > room && !end;
            }
        }
        out
    }

    /// После выхода процесса: всё, что он записал, уже в трубе — дочитать без ожидания (не
    /// больше, чем в трубе сейчас: переживший его писатель не задержит), и хвост без `\n`.
    pub fn drain(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let mut left = if self.open { buffered(&self.pipe) } else { 0 };
        let mut buf = [0u8; LINE_MAX];
        while left > 0 {
            // `try_read` tokio отвечает `WouldBlock` по кэшу готовности, не спросив ядро: байты
            // в трубе уже есть, читаем дескриптор напрямую (он неблокирующий).
            let want = left.min(LINE_MAX);
            // SAFETY: запись не больше `want` байт в живой `buf`; дескриптор жив (`self.pipe`).
            let n = unsafe { libc::read(self.pipe.as_raw_fd(), buf.as_mut_ptr().cast(), want) };
            let Ok(n @ 1..) = usize::try_from(n) else { break };
            left -= n.min(left);
            out.extend(self.feed(&buf[..n]));
        }
        if !self.skip && !self.line.is_empty() {
            out.push(text(std::mem::take(&mut self.line)));
        }
        out
    }
}

/// Байты строки — текст с заменой не-UTF-8; замена может удлинить строку, граница — по
/// символу.
pub fn text(b: Vec<u8>) -> String {
    let mut s = String::from_utf8_lossy(&b).into_owned();
    let mut n = s.len().min(LINE_MAX);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.truncate(n);
    s
}

/// Байт в трубе сейчас (`FIONREAD`); отказ — 0.
fn buffered(r: &pipe::Receiver) -> usize {
    let mut n: libc::c_int = 0;
    // SAFETY: FIONREAD пишет один `int` по переданному указателю; дескриптор жив (`r`).
    let rc = unsafe { libc::ioctl(r.as_raw_fd(), libc::FIONREAD, &mut n) };
    if rc == 0 { usize::try_from(n).unwrap_or(0) } else { 0 }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    // Мутация: строка копится целиком и режется в конце → красный.
    #[tokio::test]
    async fn endless_line_does_not_grow() {
        let (r, mut w) = std::io::pipe().unwrap();
        let mut l = Lines::new(r.into()).unwrap();
        for i in 0..100 {
            w.write_all(&[b'a'; LINE_MAX]).unwrap();
            awgm_devkit::soon(l.readable()).await;
            assert_eq!(l.read().len(), usize::from(i == 1), "{i}: отдана один раз, у границы");
            assert!(l.line.capacity() <= 2 * LINE_MAX, "{}", l.line.capacity());
        }
        w.write_all(b"b\nc\n").unwrap();
        awgm_devkit::soon(l.readable()).await;
        assert_eq!(l.read(), ["c"]);
    }
}
