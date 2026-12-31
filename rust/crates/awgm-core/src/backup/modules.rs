//! Файлы данных компонентов в резервной копии (backup B4, B16): файл — часть целиком, ядро в нём смотрит только
//! схему.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use awgm_proto::error::ErrorBody as Reason;
use awgm_proto::events::ModuleState;
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use serde_json::json;

use super::archive::{ARCHIVE_MAX, Archive, Data, ModulePart, Skipped, place};
use super::reason::ReasonCode;
use super::{PartState, stopping};
use crate::http::{App, action_error};
use crate::log;
use crate::module::{ActionError, ModuleInfo, Modules, Source};
use crate::ndms::write::escape;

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

/// Что мешает восстановить часть: один ответ и на проверку, и на работу.
pub(super) fn verdict<'a>(now: &'a [(ModuleInfo, PathBuf)], name: &ModuleName, part: &ModulePart) -> Result<&'a (ModuleInfo, PathBuf), Reason> {
    let at = now.iter().find(|(m, _)| m.name == *name).ok_or_else(|| Reason::new(ReasonCode::NotInstalled, "компонент не установлен"))?;
    let have = fit(&at.0)?;
    if !have.compatible(crate::VERSION) {
        return Err(Reason::new(ReasonCode::NotReady, at.0.reason.as_ref().map_or("эта версия компонента не для этого ядра", |r| &r.message)));
    }
    let inner = part.data.as_ref().and_then(|d| d.get("schema")?.as_u64()).unwrap_or(0);
    let need = inner.max(part.schema.into());
    if need > have.schema.into() {
        let e = Reason::new(ReasonCode::NewerSchema, "настройки в копии — от более новой версии компонента");
        return Err(e.with_details(json!({"have": have.schema, "need": need})));
    }
    Ok(at)
}

/// Заменить файл данных, пока компонент стоит; работавший запускается снова и после отказа: прежний файл цел.
/// `holders` — права групп из копии.
pub(super) async fn restore(a: &App, name: &ModuleName, part: ModulePart, holders: &BTreeMap<String, ModuleName>) -> (PartState, Option<Reason>) {
    let now = installed(&a.modules);
    let (m, file) = match verdict(&now, name, &part) {
        Ok(at) => at,
        Err(why) => return (PartState::Skipped, Some(why)),
    };
    let on = matches!(m.state, ModuleState::Starting | ModuleState::Running | ModuleState::Waiting);
    let said = |e| action_error(name.as_str(), e).message().to_owned();
    let claim = match a.modules.claim(name.as_str()).await {
        Ok(c) => c,
        Err(ActionError::Closed) => return (PartState::Skipped, Some(stopping())),
        Err(e) => return (PartState::Failed, Some(Reason::new(ReasonCode::StopFailed, said(e)))),
    };
    let done = match part.data {
        Some(data) => write(file.clone(), data).await,
        None => Ok(()),
    };
    let mut right = None;
    if done.is_ok() && m.manifest.as_ref().and_then(|m| holders.get(&m.exclusive.as_ref()?.group)) == Some(name) {
        // Q4: до запуска. Чужое право не отбирается: файл на месте, движок выбирает человек.
        right = a.exclusive.take(name).await.err().map(|e| Reason::new(ReasonCode::EngineNotEnabled, e.text()));
    }
    drop(claim);
    if on && let Err(e) = a.modules.start(name.as_str()).await {
        log::warn(format_args!("модуль {name}: не запущен после восстановления: {}", escape(&said(e))));
    }
    match done {
        Ok(()) => (PartState::Restored, right),
        Err(why) => (PartState::Failed, Some(why)),
    }
}

async fn write(file: PathBuf, data: Data) -> Result<(), Reason> {
    let put = move || {
        // Компонент мог ещё ни разу не запускаться.
        file.parent().map_or(Ok(()), crate::create_data_dir)?;
        let bytes = serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?;
        crate::store::write_atomic(&file, &bytes, |m| log::warn(m)).map_err(|e| e.to_string())
    };
    tokio::task::spawn_blocking(put).await.unwrap_or_else(|e| Err(e.to_string())).map_err(|e| Reason::new(ReasonCode::WriteFailed, e))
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
