//! Режимы экрана, которые включила программа (B22): новое окно получает их до вывода из буфера.

use std::fmt::Write;

/// Режимы в порядке `prelude`; место в списке — номер бита: от порядка зависят `INITIAL` и `MOUSE`.
/// 47 и 1047 — тот же экран, что 1049.
const LIST: [u16; 8] = [1049, 1, 25, 2004, 1000, 1002, 1003, 1006];
/// Включено с начала сеанса: курсор виден.
const INITIAL: u8 = 1 << 2;
/// 1000, 1002, 1003 — один протокол мыши: новый заменяет прежний, выключение любого выключает его.
const MOUSE: u8 = 0b111 << 4;

/// Место разбора в потоке. Прочитанные числа сразу становятся битами: байты последовательности,
/// разрезанной между чтениями, не хранятся, и её длина не ограничена.
#[derive(Clone, Copy)]
enum State {
    Text,
    Esc,
    Csi,
    /// После `ESC [ ?`: текущее число и режимы, названные до него.
    Private { num: u16, named: u8 },
    /// После `ESC [ !`.
    Soft,
}

pub struct Modes {
    on: u8,
    state: State,
}

impl Modes {
    pub fn new() -> Modes {
        Modes { on: INITIAL, state: State::Text }
    }

    /// Всё, кроме `ESC [ ? числа h|l` и сбросов `ESC c`, `ESC [ ! p`, — текст. Управляющие байты — как
    /// у xterm: `ESC` начинает последовательность заново, CAN и SUB её отменяют, остальные внутри неё
    /// ничего не меняют. Сбросы — как у xterm.js: полный не трогает видимость курсора, мягкий — экран и мышь.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.state = match (self.state, b) {
                (_, 0x1b) => State::Esc,
                (_, 0x18 | 0x1a) => State::Text,
                (s, 0..=0x1f | 0x7f) => s,
                (State::Esc, b'[') => State::Csi,
                (State::Esc, b'c') => {
                    self.on &= bit(25);
                    State::Text
                }
                (State::Csi, b'!') => State::Soft,
                (State::Soft, b'p') => {
                    self.on = self.on & !(bit(1) | bit(2004)) | bit(25);
                    State::Text
                }
                (State::Csi, b'?') => State::Private { num: 0, named: 0 },
                (State::Private { num, named }, b'0'..=b'9') => {
                    State::Private { num: num.saturating_mul(10).saturating_add((b - b'0').into()), named }
                }
                (State::Private { num, named }, b';') => State::Private { num: 0, named: add(named, bit(num)) },
                (State::Private { num, named }, b'h' | b'l') => {
                    let named = add(named, bit(num));
                    self.on = if b == b'h' { add(self.on, named) } else { remove(self.on, named) };
                    State::Text
                }
                _ => State::Text,
            };
        }
    }

    /// Сброс атрибутов и режимы, отличные от исходных: всё, что новому окну нужно до буфера (B21).
    pub fn prelude(&self) -> String {
        let mut out = String::from("\x1b[0m");
        for n in LIST.into_iter().filter(|&n| (self.on ^ INITIAL) & bit(n) != 0) {
            let end = if self.on & bit(n) != 0 { 'h' } else { 'l' };
            write!(out, "\x1b[?{n}{end}").expect("запись в строку");
        }
        out
    }
}

/// Бит режима; за незнакомым модуль не следит — 0.
fn bit(n: u16) -> u8 {
    let n = if matches!(n, 47 | 1047) { 1049 } else { n };
    LIST.iter().position(|&m| m == n).map_or(0, |i| 1 << i)
}

fn add(on: u8, named: u8) -> u8 {
    if named & MOUSE == 0 { on | named } else { on & !MOUSE | named }
}

fn remove(on: u8, named: u8) -> u8 {
    if named & MOUSE == 0 { on & !named } else { on & !(MOUSE | named) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &str = "\x1b[0m\x1b[?1049h\x1b[?1h\x1b[?25l\x1b[?2004h\x1b[?1000h\x1b[?1006h";
    const NONE: &str = "\x1b[0m";

    fn after(chunks: &[&str]) -> String {
        let mut m = Modes::new();
        for c in chunks {
            m.feed(c.as_bytes());
        }
        m.prelude()
    }

    // B22. Мутации: исходно курсор скрыт; `l` как `h`; `;` не заканчивает число; 25 без разбора
    // `h`/`l` в `prelude` → красный.
    #[test]
    fn modes_tracks_set_and_reset() {
        assert_eq!(after(&[]), NONE);
        let mut m = Modes::new();
        // Порядок `prelude` свой, а не порядок включения.
        m.feed("vi\x1b[?1h\x1b[?25l\x1b[?2004hтекст\x1b[?1000;1006h\x1b[?1049h~\r\n".as_bytes());
        assert_eq!(m.prelude(), ALL);
        m.feed(b"\x1b[?1049l\x1b[?25h");
        assert_eq!(m.prelude(), "\x1b[0m\x1b[?1h\x1b[?2004h\x1b[?1000h\x1b[?1006h");
        m.feed(b"\x1b[?1;1000;1006;2004l");
        assert_eq!(m.prelude(), NONE);
    }

    // 47, 1047 и 1049 — один экран. Мутация: 47 без замены на 1049 → красный.
    #[test]
    fn modes_alt_screen_is_one_bit() {
        for on in ["47", "1047", "1049"] {
            for off in ["47", "1047", "1049"] {
                let on = format!("\x1b[?{on}h");
                assert_eq!(after(&[&on]), "\x1b[0m\x1b[?1049h");
                assert_eq!(after(&[&on, &format!("\x1b[?{off}l")]), NONE);
            }
        }
    }

    // Протокол мыши один, как у xterm. Мутации: `add` без снятия `MOUSE`; `remove` без него → красный.
    #[test]
    fn modes_mouse_protocol_is_one() {
        for (seq, want) in [
            ("\x1b[?1003h\x1b[?1000h", "\x1b[0m\x1b[?1000h"),
            ("\x1b[?1003;1002h", "\x1b[0m\x1b[?1002h"),
            ("\x1b[?1000h\x1b[?1h", "\x1b[0m\x1b[?1h\x1b[?1000h"),
            ("\x1b[?1002;1006h\x1b[?1000l", "\x1b[0m\x1b[?1006h"),
        ] {
            assert_eq!(after(&[seq]), want, "{seq:?}");
        }
    }

    // Последовательность длиннее 32 Б — тоже целиком. Мутация: сброс `state` в начале `feed` → красный.
    #[test]
    fn modes_split_across_reads() {
        let long = "\x1b[?1049;1;2004;1000;1006;0007;0012;0045;1004h\x1b[?25l";
        for seq in ["\x1b[?1049h\x1b[?1h\x1b[?25l\x1b[?2004h\x1b[?1000;1006h", long] {
            assert_eq!(after(&[seq]), ALL);
            for i in 0..=seq.len() {
                assert_eq!(after(&[&seq[..i], &seq[i..]]), ALL, "{i}");
            }
            let bytes: Vec<&str> = (0..seq.len()).map(|i| &seq[i..=i]).collect();
            assert_eq!(after(&bytes), ALL);
        }
    }

    // Память разбора — размер самого `Modes`. Мутации: `h` без `?`; `wrapping_*` вместо `saturating_*`
    // в числе (66585 = 65536 + 1049); незнакомый байт не прерывает последовательность → красный.
    #[test]
    fn modes_ignores_other_sequences() {
        let digits = format!("\x1b[?{}", "7".repeat(100));
        for seq in [
            "\x1b[1;31m\x1b[0m",
            "\x1b[?7h",
            "\x1b[?h",
            "\x1b[1049h",
            "\x1b[25l",
            "\x1b[>1049h",
            "\x1b[1?1049h",
            "\x1b[?1049$h",
            "\x1b[?1049 h",
            "\x1b[?1049$p",
            "\x1b[?1049яh",
            "\x1b[?1049s",
            "\x1b[?66585h",
            "\x1b(?1049h",
            "[?1049h",
            "\x1b]0;[?1049h\x07",
            "\x1b]0;?1049h\x1b\\",
            "\x1bP[?1049h\x1b\\",
            &digits,
        ] {
            assert_eq!(after(&[seq]), NONE, "{seq:?}");
            // Разбор не застрял: следующая последовательность видна.
            assert_eq!(after(&[seq, "\x1b[?1h"]), "\x1b[0m\x1b[?1h", "{seq:?}");
        }
        assert!(size_of::<Modes>() <= 32);
    }

    // Сброс — как у xterm.js 6.0.0. Мутации: любая из двух не сбрасывает; `ESC c` открывает курсор;
    // `ESC [ ! p` не открывает его, гасит всё или оставляет 2004; `p` без `!`; `!` пропускается;
    // сброс `state` в начале `feed` → красный.
    #[test]
    fn modes_reset_like_xterm() {
        for (seq, want) in [
            ("\x1bc", "\x1b[0m\x1b[?25l"),
            ("\x1b[!p", "\x1b[0m\x1b[?1049h\x1b[?1000h\x1b[?1006h"),
            ("\x1b[!p\x1bc", NONE),
        ] {
            for i in 0..=seq.len() {
                assert_eq!(after(&[ALL, &seq[..i], &seq[i..]]), want, "{seq:?} {i}");
            }
        }
        for seq in ["c", "\x1b[c", "\x1b(c", "\x1b[?c", "\x1b[p", "\x1b[!q", "\x1b[!!p", "\x1b[?!p", "\x1b[$p", "\x1b[!\x18p"] {
            assert_eq!(after(&[ALL, seq]), ALL, "{seq:?}");
        }
    }

    // Как у xterm. Мутации: `ESC` посреди последовательности — просто незнакомый байт; CAN и SUB
    // пропускаются, как прочие управляющие; прочие управляющие прерывают → красный.
    #[test]
    fn modes_control_bytes_inside_sequence() {
        for seq in ["\x1b[?10\x1b[?1049h", "\x1b\x1b[?1049h", "\x1b]0;имя\x1b[?1049h", "\x1b\n[\r?10\x0749\x7fh"] {
            assert_eq!(after(&[seq]), "\x1b[0m\x1b[?1049h", "{seq:?}");
        }
        for seq in ["\x1b[?1049\x18h", "\x1b[?1049\x1ah", "\x1b\x18[?1049h", "\x1b[?1049\x1bh"] {
            assert_eq!(after(&[seq]), NONE, "{seq:?}");
        }
    }
}
