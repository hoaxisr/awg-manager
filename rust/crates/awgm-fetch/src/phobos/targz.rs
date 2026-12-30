//! Пакет Phobos: из `.tar.gz` в памяти — два текста. На диск не пишется ничего, прочие записи только
//! пропускаются.
//!
//! Архив — недоверенные данные, и в нём ключи: причина отказа не повторяет ни имён, ни содержимого.

use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;

use awgm_proto::fetch::phobos::{PhobosPackage, exit};
use flate2::bufread::GzDecoder;

use crate::module::Fail;
use crate::tarball::{bad, one_more, rel_path};

const UNPACKED_MAX: u64 = 16 << 20;
const ENTRIES_MAX: usize = 64;
/// Предел каждого из двух текстов.
const TEXT_MAX: u64 = 64 << 10;

/// Распакованный поток; сверх остатка — ошибка, а не конец: обрезанный архив сошёл бы за целый.
struct Capped<R>(R, u64);

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1 = self.1.checked_sub(n as u64).ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(n)
    }
}

fn read_fail(e: io::Error) -> Fail {
    match e.kind() {
        io::ErrorKind::FileTooLarge => bad(format!("распакованное больше предела {UNPACKED_MAX}")),
        _ => bad("пакет не разобран"),
    }
}

pub(super) fn read(packed: &[u8]) -> Result<PhobosPackage, Fail> {
    let mut ar = tar::Archive::new(Capped(GzDecoder::new(packed), UNPACKED_MAX));
    let (mut count, mut client, mut instance) = (0, None, None);
    for e in ar.entries().map_err(read_fail)?.raw(true) {
        let mut e = e.map_err(read_fail)?;
        one_more(&mut count, ENTRIES_MAX)?;
        if !e.header().entry_type().is_file() {
            continue;
        }
        // Негодный путь — чужая запись, её не берём.
        let Ok(path) = rel_path(&e.header().path_bytes()) else { continue };
        let mut parts = path.iter();
        let (Some(dir), Some(name), None) = (parts.next(), parts.next(), parts.next()) else { continue };
        let slot = match name.as_bytes() {
            b"wg-socks5-obfuscator.conf" | b"socks5-credentials.env" => return Err(Fail::Phobos(exit::SOCKS5, "пакет SOCKS5, а не WireGuard".into())),
            b"wg-obfuscator.conf" => &mut instance,
            n if n.ends_with(b".conf") => &mut client,
            _ => continue,
        };
        let dir = dir.to_str().ok_or_else(|| bad("имя каталога в пакете — не UTF-8"))?.to_owned();
        if slot.replace((dir, text(&mut e)?)).is_some() {
            return Err(bad("в пакете не один клиентский .conf или wg-obfuscator.conf"));
        }
    }
    // До конца потока: там сумма gzip.
    io::copy(&mut ar.into_inner(), &mut io::sink()).map_err(read_fail)?;
    let (name, client) = client.ok_or_else(|| bad("в пакете нет клиентского .conf"))?;
    let (_, instance) = instance.ok_or_else(|| bad("в пакете нет wg-obfuscator.conf"))?;
    Ok(PhobosPackage { name, client, instance })
}

fn text<R: Read>(e: &mut tar::Entry<R>) -> Result<String, Fail> {
    let size = e.size();
    if size > TEXT_MAX {
        return Err(bad(format!("файл настроек в пакете больше предела {TEXT_MAX}")));
    }
    let mut buf = Vec::with_capacity(size as usize);
    e.read_to_end(&mut buf).map_err(read_fail)?;
    // Поток кончился раньше записи: tar отдаёт это как конец файла.
    if buf.len() as u64 != size {
        return Err(bad("пакет оборван"));
    }
    String::from_utf8(buf).map_err(|_| bad("файл настроек в пакете — не UTF-8"))
}

#[cfg(test)]
pub(crate) mod tests;
