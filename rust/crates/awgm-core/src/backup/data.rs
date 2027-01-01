//! Файл данных компонента в резервной копии: целиком, ядро его не разбирает. Всё блокирующее.

use std::fs::File;
use std::io::{BufReader, ErrorKind, Read, Result as Io, copy, sink};
use std::path::Path;

use awgm_proto::backup::{ARCHIVE_MAX, Place};
use awgm_proto::error::ErrorBody as Reason;

use super::archive::Data;
use super::reason::{ReasonCode, Untaken};
use crate::log;

/// Считает байты без отступов — столько файл займёт в копии — и за `max` читать отказывается.
struct Dense<R> {
    from: R,
    seen: u64,
    max: u64,
    text: bool,
    escaped: bool,
}

impl<R: Read> Read for Dense<R> {
    fn read(&mut self, buf: &mut [u8]) -> Io<usize> {
        let n = self.from.read(buf)?;
        for b in &buf[..n] {
            self.seen += u64::from(self.text || !b.is_ascii_whitespace());
            match b {
                _ if self.escaped => self.escaped = false,
                b'\\' => self.escaped = self.text,
                b'"' => self.text = !self.text,
                _ => {}
            }
        }
        if self.seen > self.max { Err(ErrorKind::OutOfMemory.into()) } else { Ok(n) }
    }
}

/// Файла нет — `None`. Слов разборщика в отказе нет: они повторяют значения (B7). Больше предела копии — `TooLarge`:
/// в память лишнее не идёт.
pub(super) fn read(file: &Path) -> Result<Option<Data>, Untaken> {
    let unread = |why: String| Reason::new(ReasonCode::NotReady, format!("файл настроек не читается: {why}")).into();
    let from = match File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unread(e.to_string())),
    };
    let mut from = Dense { from, seen: 0, max: ARCHIVE_MAX as u64, text: false, escaped: false };
    let got = serde_json::from_reader(BufReader::new(&mut from));
    if from.seen > from.max {
        from.max = u64::MAX;
        copy(&mut from, &mut sink()).map_err(|e| unread(e.to_string()))?;
        return Err(Untaken::TooLarge(from.seen));
    }
    got.map(Some).map_err(|e| unread(if e.is_io() { e.to_string() } else { Place::from(&e).to_string() }))
}

pub(super) fn write(file: &Path, data: &Data) -> Result<(), String> {
    // Компонент мог ещё ни разу не запускаться.
    file.parent().map_or(Ok(()), crate::create_data_dir)?;
    let bytes = serde_json::to_vec_pretty(data).map_err(|e| e.to_string())?;
    crate::store::write_atomic(file, &bytes, |m| log::warn(m)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: пробелы в строках не считать; `\\"` кончает строку; `\\\\` прячет кавычку; за пределом читать дальше → красный.
    #[test]
    fn dense_counts_what_the_copy_takes() {
        let text = "{ \"a \\\" b\" :\t\"c  \\\\\" ,\r\n  \"d\" : [ 1 , \" \" ] }";
        let want = serde_json::from_str::<serde_json::Value>(text).unwrap().to_string().len() as u64;
        let mut d = Dense { from: text.as_bytes(), seen: 0, max: want, text: false, escaped: false };
        assert_eq!((copy(&mut d, &mut sink()).unwrap(), d.seen), (text.len() as u64, want));
        let mut d = Dense { from: text.as_bytes(), seen: 0, max: want - 1, text: false, escaped: false };
        assert!(copy(&mut d, &mut sink()).is_err());
    }
}
