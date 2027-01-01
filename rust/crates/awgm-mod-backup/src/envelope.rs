//! Файл копии, версия 1 (BEHAVIOR.md B1). Части — неразобранные куски; у типов с ними нет `Debug`: внутри ключи.

use std::collections::BTreeMap;
use std::io::{self, Write};

use awgm_proto::VERSION as CORE_VERSION;
use awgm_proto::backup::{NEWER, Unread};
use awgm_proto::error::ErrorBody;
use awgm_proto::manifest::L10n;
use awgm_proto::name::ModuleName;
use axum::body::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

const FILE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct File<'a> {
    #[serde(rename = "type")]
    kind: Kind,
    version: u32,
    /// Секунды Unix.
    exported_at: u64,
    core_version: String,
    #[serde(borrow)]
    core: &'a RawValue,
    #[serde(borrow)]
    modules: BTreeMap<ModuleName, &'a RawValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    skipped: Vec<Skipped>,
}

#[derive(Serialize, Deserialize)]
enum Kind {
    #[serde(rename = "awgm-backup")]
    Backup,
}

/// Компонент, не вошедший целиком.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skipped {
    pub module: ModuleName,
    pub reason: ErrorBody,
}

/// Прочитанный файл; части — срезы его же буфера.
pub struct Envelope {
    pub exported_at: u64,
    pub core_version: String,
    pub core: Bytes,
    pub modules: BTreeMap<ModuleName, Bytes>,
}

/// Часть ядра из файла нашего типа и версии; отказ — готовым текстом. Версии смотрятся раньше строгого разбора: у нового
/// файла свои поля, и отказ должен назвать причину, а не поле.
pub fn core(file: &Bytes) -> Result<Bytes, String> {
    #[derive(Deserialize)]
    struct Head {
        #[serde(rename = "type")]
        _kind: Kind,
        version: u32,
    }
    #[derive(Deserialize)]
    struct Core<'a> {
        #[serde(borrow)]
        core: &'a RawValue,
    }
    let head: Head = serde_json::from_slice(file).map_err(|e| if e.is_data() { "это не резервная копия AWG Manager".to_owned() } else { unread(&e) })?;
    if head.version > FILE_VERSION {
        return Err(NEWER.to_owned());
    }
    let Core { core } = serde_json::from_slice(file).map_err(|e| unread(&e))?;
    Ok(cut(file, core))
}

/// Весь файл, строго.
pub fn parse(file: &Bytes) -> Result<Envelope, String> {
    let File { exported_at, core_version, core, modules, .. } = serde_json::from_slice(file).map_err(|e| unread(&e))?;
    let modules = modules.into_iter().map(|(name, part)| (name, cut(file, part))).collect();
    Ok(Envelope { exported_at, core_version, core: cut(file, core), modules })
}

/// Название компонента в его части: больше модуль в ней ничего не читает.
pub fn title(part: &[u8]) -> Result<L10n, serde_json::Error> {
    #[derive(Deserialize)]
    struct Titled {
        title: L10n,
    }
    serde_json::from_slice::<Titled>(part).map(|t| t.title)
}

/// Собрать файл; часть не JSON — отказ.
pub fn assemble(exported_at: u64, core: &[u8], parts: &BTreeMap<ModuleName, Bytes>, skipped: Vec<Skipped>) -> Result<Vec<u8>, serde_json::Error> {
    let modules = parts.iter().map(|(name, part)| Ok((name.clone(), serde_json::from_slice(part)?))).collect::<Result<_, serde_json::Error>>()?;
    let core = serde_json::from_slice(core)?;
    let file = File { kind: Kind::Backup, version: FILE_VERSION, exported_at, core_version: CORE_VERSION.to_owned(), core, modules, skipped };
    let mut size = Size(0);
    serde_json::to_writer(&mut size, &file)?;
    let mut out = Vec::with_capacity(size.0);
    serde_json::to_writer(&mut out, &file)?;
    Ok(out)
}

/// Считает длину файла: растущий буфер в несколько МиБ занял бы вдвое больше.
struct Size(usize);

impl Write for Size {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0 += b.len();
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Кусок `all` без копирования.
pub fn cut(all: &Bytes, part: &RawValue) -> Bytes {
    all.slice_ref(part.get().as_bytes())
}

/// Место и имя незнакомого поля: прочий текст serde повторяет значения, а в копии ключи.
fn unread(e: &serde_json::Error) -> String {
    Unread::from(e).to_string()
}

#[cfg(test)]
mod tests;
