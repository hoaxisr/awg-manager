//! Последние `RING` байт вывода с номером байта от начала сеанса (B19–B21).

use std::collections::VecDeque;

/// Столько вывода помнит сеанс; он же — окно подтверждений (B26).
pub const RING: usize = 256 << 10;
/// Где искать начало первой целой строки (B21).
const LINE_SEARCH: usize = 4096;

/// Память — ровно `RING`, выделена сразу и не растёт: лишнее уходит до записи нового.
pub struct Ring {
    buf: VecDeque<u8>,
    end: u64,
}

impl Ring {
    pub fn new() -> Ring {
        Ring { buf: VecDeque::with_capacity(RING), end: 0 }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.end += bytes.len() as u64;
        let tail = &bytes[bytes.len().saturating_sub(RING)..];
        let over = (self.buf.len() + tail.len()).saturating_sub(RING);
        self.buf.drain(..over);
        self.buf.extend(tail);
    }

    /// Номер байта за последним — сколько вывода было за сеанс.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Номер первого байта, который ещё в буфере.
    pub fn start(&self) -> u64 {
        self.end - self.buf.len() as u64
    }

    /// Вывод с байта `at` до конца — двумя кусками подряд; `None` — байт вытеснен или его ещё не было.
    pub fn from(&self, at: u64) -> Option<(&[u8], &[u8])> {
        if at > self.end {
            return None;
        }
        let skip = at.checked_sub(self.start())? as usize;
        let (a, b) = self.buf.as_slices();
        Some(match skip.checked_sub(a.len()) {
            None => (&a[skip..], b),
            Some(skip) => (&b[skip..], &[]),
        })
    }

    /// С какого байта показывать вывод новому окну (B21): с начала сеанса, а когда оно вытеснено — с
    /// первой целой строки. Конца строки рядом нет — с первого байта, не продолжающего символ UTF-8.
    pub fn fresh_start(&self) -> u64 {
        let start = self.start();
        if start == 0 {
            return 0;
        }
        let line = self.buf.iter().take(LINE_SEARCH).position(|&b| b == b'\n').map(|i| i + 1);
        let skip = line.unwrap_or_else(|| self.buf.iter().take_while(|&&b| b & 0xc0 == 0x80).count());
        start + skip as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Байты вывода с номерами `from..to`: по значению видно сдвиг.
    fn output(from: usize, to: usize) -> Vec<u8> {
        (from..to).map(|i| (i % 251) as u8).collect()
    }

    fn read(r: &Ring, at: u64) -> Vec<u8> {
        let (a, b) = r.from(at).unwrap();
        [a, b].concat()
    }

    /// Буфер, из которого вытеснено `evicted` байт; в нём `head`, дальше — `x` до полного.
    fn evicted(evicted: usize, head: &[u8]) -> Ring {
        let mut r = Ring::new();
        r.push(&vec![b'\n'; evicted]);
        r.push(head);
        r.push(&vec![b'x'; RING - head.len()]);
        assert_eq!(r.start(), evicted as u64);
        r
    }

    // B19, B20. Мутации: `start()` без вычитания; `from` без проверки `at > end`; `extend` раньше
    // `drain` (память растёт) → красный.
    #[test]
    fn ring_keeps_last_256k_with_offsets() {
        const N: usize = 300_000;
        let mut r = Ring::new();
        assert_eq!((r.start(), r.end(), read(&r, 0)), (0, 0, vec![]));
        for from in (0..N).step_by(7_000) {
            r.push(&output(from, (from + 7_000).min(N)));
        }
        assert_eq!((r.end(), r.start()), (N as u64, (N - RING) as u64));
        for at in [N - RING, N - RING + 1, 280_000, N - 1, N] {
            assert!(read(&r, at as u64) == output(at, N), "{at}");
        }
        assert_eq!(r.from(r.start() - 1), None);
        assert_eq!(r.from(r.end() + 1), None);
        assert_eq!(r.buf.capacity(), RING);
    }

    // Граница: ровно `RING` ничего не вытесняет. Мутация: не обрезать кусок длиннее `RING` → красный.
    #[test]
    fn ring_push_larger_than_ring() {
        let mut r = Ring::new();
        r.push(&output(0, RING));
        assert_eq!((r.start(), r.end()), (0, RING as u64));
        let end = 2 * RING + 5_000;
        r.push(&output(RING, end));
        assert_eq!((r.start(), r.end()), ((end - RING) as u64, end as u64));
        assert!(read(&r, r.start()) == output(end - RING, end));
        r.push(&output(end, end + 3));
        assert!(read(&r, r.start()) == output(end + 3 - RING, end + 3));
        assert_eq!(r.buf.capacity(), RING);
    }

    // B21. Второе число вытесненных байт кладёт стык кусков внутрь просмотра. Мутации: вернуть
    // `start()`; `\n` включительно (без `+ 1`); просмотр на байт короче и на байт длиннее → красный.
    #[test]
    fn ring_fresh_start_after_newline() {
        let mut r = Ring::new();
        r.push(b"a\nb");
        assert_eq!(r.fresh_start(), 0);
        for n in [1, RING - 100] {
            for (nl, want) in [(0, 1), (10, 11), (4095, 4096), (4096, 0)] {
                let mut head = vec![b'x'; nl];
                head.extend(b"\nabc\n");
                assert_eq!(evicted(n, &head).fresh_start(), (n + want) as u64, "{n} {nl}");
            }
        }
    }

    // B21. Мутация: вернуть `start()` → красный.
    #[test]
    fn ring_fresh_start_skips_utf8_tail() {
        // От «😀» (F0 9F 98 80) в буфере остались два последних байта.
        let r = evicted(2, &["😀".as_bytes()[2..].to_vec(), "я".into()].concat());
        assert_eq!(r.fresh_start(), r.start() + 2);
        assert_eq!(evicted(2, "я".as_bytes()).fresh_start(), 2);
        let mut all = Ring::new();
        all.push(&vec![0x80; RING + 1]);
        assert_eq!(all.fresh_start(), all.end());
    }
}
