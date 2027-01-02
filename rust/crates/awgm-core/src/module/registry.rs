//! Реестр модулей, пути ядра к ним и то, что о модуле видят снаружи.

use super::*;

/// Установленные модули: одна карта на надзор и право группы. Замок не держится через `await`;
/// под ним берутся замки `Shared`, владельцев и шины, но не наоборот.
#[derive(Clone)]
pub struct Registry(Arc<Mutex<Reg>>);

pub(super) struct Reg {
    /// По имени: порядок списка.
    pub(super) slots: BTreeMap<ModuleName, Arc<Slot>>,
    /// `Modules::shutdown` вызван: новых записей нет.
    pub(super) closed: bool,
    /// Внешние файлы — смесь (`Unrestored`): не запускать.
    pub(super) unrestored: BTreeSet<ModuleName>,
}

impl Registry {
    /// Одно имя дважды — отказ: у двух модулей был бы один сокет.
    pub fn new(found: Vec<Found>) -> Result<Registry, String> {
        let mut slots = BTreeMap::new();
        for f in found {
            let s = Slot::new(f);
            if let Some(old) = slots.insert(s.name().clone(), Arc::new(s)) {
                return Err(format!("модуль {} задан дважды", old.name()));
            }
        }
        Ok(Registry(Arc::new(Mutex::new(Reg { slots, closed: false, unrestored: BTreeSet::new() }))))
    }

    /// Манифест модуля с годными файлами.
    pub fn manifest(&self, name: &str) -> Option<Arc<Manifest>> {
        Some(self.slot(name)?.found.installed()?.manifest.clone())
    }

    /// Манифесты всех модулей с годными файлами.
    pub fn manifests(&self) -> Vec<Arc<Manifest>> {
        self.slots().iter().filter_map(|s| Some(s.found.installed()?.manifest.clone())).collect()
    }

    pub(super) fn slot(&self, name: &str) -> Option<Arc<Slot>> {
        self.lock().slots.values().find(|s| s.name().as_str() == name).cloned()
    }

    pub(super) fn slots(&self) -> Vec<Arc<Slot>> {
        self.lock().slots.values().cloned().collect()
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Reg> {
        lock(&self.0)
    }

    #[cfg(test)]
    pub(crate) fn of(mods: Vec<Installed>) -> Registry {
        Registry::new(mods.into_iter().map(Found::Ok).collect()).unwrap()
    }
}

/// Каталоги модулей: `run` — сокеты и рабочие каталоги (`/var/run/awgm-core`), `data` —
/// файлы данных (`<data-dir>/modules`, общий с модулем ядра, В11). `fetch` — бинарь `awgm-fetch`:
/// модулю и установщику один и тот же.
pub struct Paths {
    pub run: PathBuf,
    pub data: PathBuf,
    pub fetch: PathBuf,
}

/// Сокет модуля `mod-<имя>.sock` в каталоге `run`: его слушает модуль, туда ходит прокси.
pub fn sock_path(run: &Path, name: &ModuleName) -> PathBuf {
    run.join(awgm_proto::module_sock_file(name))
}

/// Файл данных модуля `<имя>.json` в каталоге `data`.
pub fn data_path(data: &Path, name: &ModuleName) -> PathBuf {
    data.join(format!("{name}.json"))
}

/// Строка списка модулей (`GET /api/modules`, В9).
#[derive(Debug, Clone)]
pub struct ModuleInfo {
    pub name: ModuleName,
    /// `None` — файлы повреждены или манифест чужого контракта.
    pub manifest: Option<Arc<Manifest>>,
    pub version: Option<String>,
    pub source: Source,
    /// Файлы на месте, и модуль годен этому ядру.
    pub fits: bool,
    pub state: ModuleState,
    pub reason: Option<Reason>,
    pub waiting_for: Option<Dep>,
    pub stderr_tail: Vec<String>,
    /// «Запустить» применимо (F3): `stopped`/`failed` и ожидание по `/blocked`; ожидание
    /// `requires.modules` — нет (П16).
    pub startable: bool,
    /// Хук удаления запустить нечем: удаление обойдётся без него.
    pub hookless: bool,
    /// Каталог версии модуля, годного ядру: в его `ui/` — вход страницы (panel B25).
    pub pages: Option<PathBuf>,
}

impl ModuleInfo {
    /// Файлы повреждены (B14); чужой контракт — не порча.
    pub fn broken(&self) -> bool {
        self.manifest.is_none() && self.state == ModuleState::Failed
    }

    /// Обновление не закончено: от версии остался один манифест (`Installed::bare`). Сторонних не срезают.
    pub fn stripped(&self) -> bool {
        self.manifest.is_some() && self.hookless && !self.name.is_third_party()
    }
}
