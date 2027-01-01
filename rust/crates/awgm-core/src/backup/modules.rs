//! Компоненты в резервной копии (backup B4, B16): файл данных — целиком, ядро в нём смотрит только схему. У кого
//! есть и внешние файлы (`backup` в манифесте), того на это время останавливают, и решает `backup-scope`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use awgm_proto::backup::{ARCHIVE_MAX, BackupDecl};
use awgm_proto::error::ErrorBody as Reason;
use awgm_proto::events::ModuleState;
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use serde_json::json;
use tokio::runtime::Handle;
use tokio::task::spawn_blocking;

use super::archive::{Archive, Data, FileEntry, ModulePart, Skipped, place};
use super::files::{Files, fits};
use super::reason::ReasonCode;
use super::{PartState, Refused, stopping};
use crate::http::{App, action_error};
use crate::log;
use crate::module::{ActionError, Claim, HookError, ModuleInfo, Modules, Source};
use crate::ndms::write::escape;

/// Компонент, чьи файлы занимают больше всего: из-за них копия больше предела.
pub struct Largest {
    pub module: ModuleName,
    pub bytes: u64,
}

/// Установленные компоненты. Каталог из `serve --module` — не установка.
pub(super) fn on_disk(m: &Modules) -> impl Iterator<Item = ModuleInfo> {
    m.list().into_iter().filter(|i| i.source == Source::Disk)
}

/// То же с файлами данных.
pub(super) fn installed(m: &Modules) -> Vec<(ModuleInfo, PathBuf)> {
    on_disk(m).filter_map(|i| m.data_file(&i.name).map(|f| (i, f))).collect()
}

/// Манифест компонента с целыми файлами; `Err` — почему его нет.
fn fit(m: &ModuleInfo) -> Result<&Manifest, Reason> {
    m.manifest.as_deref().ok_or_else(|| Reason::new(ReasonCode::NotReady, m.reason.as_ref().map_or("", |r| &r.message)))
}

fn said(name: &ModuleName, e: ActionError) -> String {
    action_error(name.as_str(), e).message().to_owned()
}

fn interrupted(why: &str) -> Reason {
    Reason::new(ReasonCode::Interrupted, why)
}

/// Положить в копию файлы компонентов. Без `backup` в манифесте компонент при этом работает (B8), с ним —
/// останавливается, по одному. Возврат — чьи файлы самые большие.
pub(super) async fn collect(a: &App, to: &mut Archive, mods: Vec<(ModuleInfo, PathBuf)>) -> Result<Option<Largest>, Refused> {
    let mut top: Option<Largest> = None;
    for (m, file) in mods {
        let got = match fit(&m) {
            Ok(have) => match &have.backup {
                Some(decl) => outer(a, &m, have.clone(), decl.clone(), file).await?,
                None => blocking(have.clone(), file, |_| ()).await?,
            },
            Err(why) => Err(why),
        };
        match got {
            Ok((p, bytes)) => {
                if top.as_ref().is_none_or(|t| t.bytes < bytes) {
                    top = Some(Largest { module: m.name.clone(), bytes });
                }
                to.modules.insert(m.name, p);
            }
            Err(reason) => to.skipped.push(Skipped { module: m.name, reason }),
        }
    }
    Ok(top)
}

type Got = Result<(ModulePart, u64), Reason>;

/// Часть компонента с внешними файлами: он остановлен, замок его службы — у ядра (B17).
async fn outer(a: &App, m: &ModuleInfo, have: Manifest, decl: BackupDecl, file: PathBuf) -> Result<Got, Refused> {
    if a.backup.unrestored().has(&m.name) {
        return Ok(Err(interrupted("прежнее восстановление компонента не закончено")));
    }
    let claim = a.modules.claim(m.name.as_str()).await.map_err(|e| match e {
        ActionError::Closed => Refused::closed(),
        e => Refused::Module(m.name.clone(), said(&m.name, e)),
    })?;
    let got = match claim.scope(None).await {
        Err(HookError::Closed) => Err(Refused::closed()),
        Err(HookError::Failed(why)) => Ok(Err(Reason::new(ReasonCode::OutOfScope, why))),
        Ok(version) => {
            let root = a.backup.root().to_owned();
            let add = move |p: &mut ModulePart| match Files::hold(&root, &decl).and_then(|f| f.read()) {
                Ok(files) => (p.files, p.files_version) = (Some(files), version),
                Err(why) => p.files_skipped = Some(why),
            };
            blocking(have, file, add).await
        }
    };
    release(a, m, claim, works(m)).await;
    got
}

async fn blocking(have: Manifest, file: PathBuf, add: impl FnOnce(&mut ModulePart) + Send + 'static) -> Result<Got, Refused> {
    spawn_blocking(move || part(have, &file, add)).await.expect("чтение файлов не паникует")
}

/// Файл данных и то, что добавит `add`. `Err` — он один больше копии. Второе — сколько байт в файлах.
fn part(have: Manifest, file: &Path, add: impl FnOnce(&mut ModulePart)) -> Result<Got, Refused> {
    let mut bytes = std::fs::metadata(file).map_or(0, |f| f.len());
    // ponytail: файл с отступами больше, чем в копии, и у самого предела отказ лишний; зато лишнее не
    // читается в память. Мешает — читать потоком, без отступов.
    if bytes > ARCHIVE_MAX as u64 {
        return Err(Refused::TooLarge(Some(Largest { module: have.name, bytes })));
    }
    let data = match read(file) {
        Ok(d) => d,
        Err(why) => return Ok(Err(why)),
    };
    let mut p = ModulePart { version: have.version, schema: have.schema, title: have.title, data, files: None, files_version: None, files_skipped: None };
    add(&mut p);
    bytes += p.files.iter().flatten().map(|f| if let FileEntry::Data { data, .. } = f { data.len() as u64 } else { 0 }).sum::<u64>();
    Ok(Ok((p, bytes)))
}

fn works(m: &ModuleInfo) -> bool {
    matches!(m.state, ModuleState::Starting | ModuleState::Running | ModuleState::Waiting)
}

/// Отпустить компонент; `on` — и запустить. С незаконченным восстановлением он не запустится, а причину покажет.
async fn release(a: &App, m: &ModuleInfo, claim: Claim, on: bool) {
    drop(claim);
    let marked = a.backup.unrestored().has(&m.name);
    if (on || marked) && let Err(e) = a.modules.start(m.name.as_str()).await && !marked {
        log::warn(format_args!("модуль {}: не запущен после работы с копией: {}", m.name, escape(&said(&m.name, e))));
    }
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
    if let Some(files) = &part.files {
        fits(have.backup.as_ref().unwrap_or(&BackupDecl::default()), files)?;
    }
    Ok(at)
}

/// Заменить файлы, пока компонент стоит; работавший запускается снова и после отказа, если прежние файлы целы.
/// `holders` — права групп из копии.
pub(super) async fn restore(a: &App, name: &ModuleName, part: ModulePart, holders: &BTreeMap<String, ModuleName>) -> (PartState, Option<Reason>) {
    let now = installed(&a.modules);
    let (m, file) = match verdict(&now, name, &part) {
        Ok(at) => at,
        Err(why) => return (PartState::Skipped, Some(why)),
    };
    // Прежнее восстановление оборвалось: до него компонент работал.
    let on = works(m) || a.backup.unrestored().has(name);
    let claim = match a.modules.claim(name.as_str()).await {
        Ok(c) => c,
        Err(ActionError::Closed) => return (PartState::Skipped, Some(stopping())),
        Err(e) => return (PartState::Failed, Some(Reason::new(ReasonCode::StopFailed, said(name, e)))),
    };
    let have = m.manifest.as_deref();
    let done = put(a, &claim, name, have.and_then(|m| m.backup.as_ref()), file, part).await;
    let mut right = None;
    if done.is_ok() && have.and_then(|m| holders.get(&m.exclusive.as_ref()?.group)) == Some(name) {
        // Q4: до запуска. Чужое право не отбирается: файл на месте, движок выбирает человек.
        right = a.exclusive.take(name).await.err().map(|e| Reason::new(ReasonCode::EngineNotEnabled, e.text()));
    }
    release(a, m, claim, on).await;
    match done {
        Ok(()) => (PartState::Restored, right),
        Err((state, why)) => (state, Some(why)),
    }
}

/// Записать файлы занятого компонента.
async fn put(a: &App, claim: &Claim, name: &ModuleName, decl: Option<&BackupDecl>, file: &Path, part: ModulePart) -> Result<(), (PartState, Reason)> {
    let failed = |why| (PartState::Failed, why);
    let marks = a.backup.unrestored();
    let was = marks.has(name);
    if decl.is_some() {
        claim.scope(part.files_version).await.map_err(|e| match e {
            HookError::Failed(why) => (PartState::Skipped, Reason::new(ReasonCode::OutOfScope, why)),
            HookError::Closed => (PartState::Skipped, stopping()),
        })?;
    }
    let (file, data) = (file.to_owned(), part.data);
    let own = move || data.map_or(Ok(()), |d| write(&file, &d));
    let (Some(decl), Some(files)) = (decl.cloned(), part.files) else {
        if was {
            return Err(failed(interrupted("внешних файлов компонента в этой копии нет: нужна копия с ними")));
        }
        let r = spawn_blocking(own).await.expect("запись файла не паникует");
        return r.map_err(|e| failed(Reason::new(ReasonCode::WriteFailed, e)));
    };
    let (root, set, n, rt) = (a.backup.root().to_owned(), marks.clone(), name.clone(), Handle::current());
    let work = move || {
        // Файл данных — уже под отметкой: отказ до неё не меняет ничего.
        let mark = || {
            rt.block_on(set.set(&n))?;
            own().inspect_err(|_| {
                if !was && let Err(e) = rt.block_on(set.clear(&n)) {
                    log::error(format_args!("модуль {n}: отметка о восстановлении не снята: {e}"));
                }
            })
        };
        Files::hold(&root, &decl)?.write(&files, mark)
    };
    spawn_blocking(work).await.expect("запись файлов не паникует").map_err(failed)?;
    marks.clear(name).await.map_err(|e| failed(interrupted(&e)))
}

fn write(file: &Path, data: &Data) -> Result<(), String> {
    // Компонент мог ещё ни разу не запускаться.
    file.parent().map_or(Ok(()), crate::create_data_dir)?;
    let bytes = serde_json::to_vec_pretty(data).map_err(|e| e.to_string())?;
    crate::store::write_atomic(file, &bytes, |m| log::warn(m)).map_err(|e| e.to_string())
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
