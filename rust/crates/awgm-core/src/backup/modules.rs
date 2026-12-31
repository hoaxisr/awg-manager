//! Файлы данных компонентов в резервной копии (backup B4, B16): файл — часть целиком, ядро в нём смотрит только
//! схему.

use std::path::{Path, PathBuf};

use awgm_proto::error::ErrorBody as Reason;
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;

use super::archive::{ARCHIVE_MAX, Archive, Data, ModulePart, Skipped, place};
use super::reason::ReasonCode;
use crate::module::{ModuleInfo, Modules, Source};

/// Самый большой файл данных: из-за него копия больше предела.
pub struct Largest {
    pub module: ModuleName,
    pub bytes: u64,
}

/// Установленные компоненты и их файлы данных. Каталог из `serve --module` — не установка.
pub(super) fn installed(m: &Modules) -> Vec<(ModuleInfo, PathBuf)> {
    m.list().into_iter().filter(|i| i.source == Source::Disk).filter_map(|i| m.data_file(&i.name).map(|f| (i, f))).collect()
}

/// Манифест компонента, который бывает в копии; `Err` — почему этот не бывает.
fn fit(m: &ModuleInfo) -> Result<&Manifest, Reason> {
    // Его файл — кто управляет FIRC на этом роутере: замена сменила бы владельца на ходу. Снять, когда об этом
    // спросят сам компонент (`backup-scope`).
    if m.name.as_str() == "firc" {
        return Err(Reason::new(ReasonCode::OutOfScope, "настройки FIRC в резервную копию пока не входят"));
    }
    m.manifest.as_deref().ok_or_else(|| Reason::new(ReasonCode::NotReady, m.reason.as_ref().map_or("", |r| &r.message)))
}

/// Положить в копию файлы данных; компоненты при этом работают (B8). Возврат — самый большой файл; `Err` — он один
/// больше копии. Блокирующее.
pub(super) fn collect(to: &mut Archive, mods: Vec<(ModuleInfo, PathBuf)>) -> Result<Option<Largest>, Largest> {
    let mut top = None;
    for (m, file) in mods {
        let part = match fit(&m) {
            Ok(have) => {
                let size = Largest { module: m.name.clone(), bytes: std::fs::metadata(&file).map_or(0, |f| f.len()) };
                // ponytail: файл с отступами больше, чем в копии, и у самого предела отказ лишний; зато лишнее не
                // читается в память. Мешает — читать потоком, без отступов.
                if size.bytes > ARCHIVE_MAX as u64 {
                    return Err(size);
                }
                top = top.into_iter().chain([size]).max_by_key(|l: &Largest| l.bytes);
                read(&file).map(|data| ModulePart { version: have.version.clone(), schema: have.schema, title: have.title.clone(), data, files: None, files_skipped: None })
            }
            Err(why) => Err(why),
        };
        match part {
            Ok(p) => drop(to.modules.insert(m.name, p)),
            Err(reason) => to.skipped.push(Skipped { module: m.name, reason }),
        }
    }
    Ok(top)
}

/// Файла нет — `None`. Слов разборщика в отказе нет: они повторяют значения (B7).
fn read(file: &Path) -> Result<Option<Data>, Reason> {
    let unread = |why: String| Reason::new(ReasonCode::NotReady, format!("файл настроек не читается: {why}"));
    match std::fs::read(file) {
        Ok(b) => serde_json::from_slice(&b).map(Some).map_err(|e| unread(place(&e))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unread(e.to_string())),
    }
}
