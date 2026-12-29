//! Разбор `text/event-stream`: кадры из кусков тела ответа.

/// Предел кадра, байт. События ядра и `fircd` несут только названия и короткие поля (сотни байт);
/// кадр без разделителя длиннее предела — поток сломан, а не повод копить память.
pub const FRAME_MAX: usize = 4096;

/// Кадр длиннее [`FRAME_MAX`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Oversized;

/// Кадр: строки `event:` и `data:`. У комментария (`: …`) нет ни того, ни другого.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub name: Option<String>,
    pub data: String,
}

/// Принятое, но ещё не разобранное (кадр может прийти частями).
#[derive(Debug, Default)]
pub struct Frames {
    buf: Vec<u8>,
    /// Начало буфера, уже просмотренное без разделителя: поиск идёт только по новому хвосту.
    seen: usize,
}

impl Frames {
    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    /// Первый полный кадр буфера, снятый с него. Кадр длиннее [`FRAME_MAX`] — полный или
    /// незаконченный — `Oversized`. Разделитель — `\n\n`: так пишут и ядро, и `fircd` (`\r\n` не
    /// принимается; CARRY задачам 8/10).
    pub fn take(&mut self) -> Result<Option<Frame>, Oversized> {
        let from = self.seen.saturating_sub(1);
        let Some(i) = self.buf[from..].windows(2).position(|w| w == b"\n\n") else {
            self.seen = self.buf.len();
            return if self.buf.len() > FRAME_MAX { Err(Oversized) } else { Ok(None) };
        };
        let end = from + i + 2;
        if end > FRAME_MAX {
            return Err(Oversized);
        }
        self.seen = 0;
        let frame: Vec<u8> = self.buf.drain(..end).collect();
        let frame = String::from_utf8_lossy(&frame);
        let (mut name, mut data) = (None, Vec::new());
        for line in frame.lines() {
            if let Some(v) = line.strip_prefix("event:") {
                name = Some(v.strip_prefix(' ').unwrap_or(v).to_owned());
            } else if let Some(v) = line.strip_prefix("data:") {
                data.push(v.strip_prefix(' ').unwrap_or(v));
            }
        }
        Ok(Some(Frame { name, data: data.join("\n") }))
    }
}
