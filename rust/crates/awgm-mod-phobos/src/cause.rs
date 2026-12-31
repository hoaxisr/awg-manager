//! Код причины (`reasonCode` в `GET state`, B66): страница подбирает по нему текст. Выводится из вида ошибки,
//! а не из её текста; текст остаётся в `reason`.

use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, UdpSocket};

use awgm_proto::fetch::file::{Fail, FileError, FileErrorKind};
use awgm_proto::spawn::SpawnError;
use awgm_store::{StoreError, UpdateError};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Cause {
    #[serde(rename = "phobos.download_failed")]
    DownloadFailed,
    #[serde(rename = "phobos.download_timeout")]
    DownloadTimeout,
    #[serde(rename = "phobos.download_cert")]
    DownloadCert,
    #[serde(rename = "phobos.hash_mismatch")]
    HashMismatch,
    #[serde(rename = "phobos.loader_failed")]
    LoaderFailed,
    #[serde(rename = "phobos.no_space")]
    NoSpace,
    #[serde(rename = "phobos.engine_damaged")]
    EngineDamaged,
    #[serde(rename = "phobos.engine_save_failed")]
    EngineSaveFailed,
    #[serde(rename = "phobos.no_build")]
    NoBuild,
    #[serde(rename = "phobos.start_failed")]
    StartFailed,
    #[serde(rename = "phobos.engine_crashed")]
    EngineCrashed,
    #[serde(rename = "phobos.port_busy")]
    PortBusy,
    #[serde(rename = "phobos.key_invalid")]
    KeyInvalid,
    #[serde(rename = "phobos.params_missing")]
    ParamsMissing,
    #[serde(rename = "phobos.no_address")]
    NoAddress,
}

/// Отказ загрузчика: код и текст.
pub fn download(e: FileError) -> (Cause, String) {
    // stderr загрузчика: имя узла и причина, секретов в адресе движка нет.
    let said = String::from_utf8_lossy(&e.stderr);
    let said = said.trim();
    match e.kind {
        FileErrorKind::Io(e) => (Cause::LoaderFailed, format!("загрузчик не запустился: {e}")),
        FileErrorKind::Stopped => (Cause::LoaderFailed, "загрузка снята".into()),
        FileErrorKind::Timeout => (Cause::DownloadTimeout, "загрузка не уложилась в срок".into()),
        FileErrorKind::Failed { fail, .. } => {
            let why = if said.is_empty() { fail.reason().to_owned() } else { format!("{}: {said}", fail.reason()) };
            let cause = match fail {
                Fail::Download => Cause::DownloadFailed,
                Fail::Hash => Cause::HashMismatch,
                Fail::NoSpace => Cause::NoSpace,
                Fail::Tls => Cause::DownloadCert,
                Fail::Usage | Fail::Other => Cause::LoaderFailed,
            };
            (cause, why)
        }
    }
}

/// Отказ записи на носитель: нет места — своим кодом, прочее — `other`.
pub fn write(e: &io::Error, other: Cause) -> Cause {
    if e.kind() == ErrorKind::StorageFull { Cause::NoSpace } else { other }
}

/// То же для файла данных.
pub fn stored<E>(e: &UpdateError<E>) -> Cause {
    match e {
        UpdateError::Io(StoreError::Io { source, .. }) => write(source, Cause::EngineSaveFailed),
        _ => Cause::EngineSaveFailed,
    }
}

/// `ENOEXEC` — файл не под этот процессор.
pub fn spawn(e: &SpawnError) -> Cause {
    if e.source.raw_os_error() == Some(libc::ENOEXEC) { Cause::NoBuild } else { Cause::StartFailed }
}

/// Почему вышел движок, который уже остановлен: порт реле занят кем-то ещё — виден пробным открытием.
pub fn ended(relay_port: Option<u16>) -> Cause {
    let taken = relay_port.and_then(|p| UdpSocket::bind((Ipv4Addr::LOCALHOST, p)).err());
    if taken.is_some_and(|e| e.kind() == ErrorKind::AddrInUse) { Cause::PortBusy } else { Cause::EngineCrashed }
}

#[cfg(test)]
mod tests;
