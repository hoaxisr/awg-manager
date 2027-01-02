//! Типы приёма и хода операций установщика и то, что видит панель.

use super::*;

/// Свободно байт и «это ubifs»; `None` — неизвестно (`disk::free_space`).
pub(super) type Space = fn(&Path) -> Option<(u64, bool)>;

/// Что делать с настройками удаляемого модуля (B23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Settings {
    Keep,
    Delete,
}

/// Что снять в наборе (`apply`) и как поступить с настройками.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removal {
    pub name: String,
    pub settings: Settings,
}

/// Шаг набора для панели.
#[derive(Clone, Serialize)]
pub struct Step {
    pub name: ModuleName,
    pub kind: &'static str,
    pub state: StepState,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    Pending,
    Running,
    Done,
    Failed,
    /// Не начинался: не встал тот, кто ему нужен, или не вышла другая половина замены.
    Skipped,
}

/// Шаг набора: `Some` — удалить, так поступив с настройками; `None` — установить.
pub(super) type Todo = (ModuleName, Option<Settings>);

pub(super) fn kind(gone: Option<Settings>) -> &'static str {
    if gone.is_some() { "uninstall" } else { "install" }
}

/// Отказ до начала: ничего не изменилось.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    NotFound,
    /// Идёт другая операция (B5).
    Busy,
    /// Модуль нужен этим (Q6).
    Dependents(Vec<ModuleName>),
    /// Ссылка на сторонний архив не годится (Q10). Самой ссылки в отказе нет.
    BadUrl,
    /// Откуда взят установленный сторонний, не прочитано: обновить его неоткуда.
    NoOrigin,
    /// Операция сейчас невозможна; причина — для панели.
    Conflict(&'static str),
    /// Набор (`apply`) составлен неверно.
    Invalid(&'static str),
    /// Набор: ставить или снимать нечего — такого модуля нет.
    Unknown(String),
    /// Набор: этот модуль уже установлен.
    Installed(ModuleName),
    /// Набор: снимаемый `name` нужен устанавливаемому `by`.
    Needed { name: ModuleName, by: ModuleName },
    /// Версия каталога — не для этого ядра.
    Misfit(ModuleName, Misfit),
    /// Место движка занято этим модулем (B5): ставить — только вместо него.
    Occupied(ModuleName),
    /// Не хватает места (B9), байт.
    NoSpace { need: u64, have: u64 },
    /// Ядро останавливается.
    Closed,
}

/// Файлы модуля из `--module` не наши.
#[cfg(feature = "dev")]
pub(super) const FLAG: Refused = Refused::Conflict("компонент задан флагом --module: не ставится и не снимается");

/// Отказ операции: то, что видит панель.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpError {
    pub code: Code,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    /// Отказал шаг удаления, который `force` пропускает; наружу — только у удаления (`Failure`).
    #[serde(skip)]
    pub forcible: bool,
}

impl OpError {
    pub fn new(code: Code, message: String) -> OpError {
        OpError { code, message, details: None, forcible: false }
    }
}

/// Отказ операции над модулем: `kind` — вид этой операции, `install` или `uninstall`, чтобы панель повторила её же.
/// У удаления ещё `force` — «Удалить всё равно» обойдёт этот отказ — и `settings`, выбор пользователя для повтора.
#[derive(Clone, Serialize)]
pub struct Failure {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Settings>,
    #[serde(flatten)]
    pub error: OpError,
}

/// Отказ `probe` или `confirm` стороннего: `kind` — `probe` или `install`; имя и название — если манифест
/// прочитан.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThirdFailure {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<ModuleName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<L10n>,
    #[serde(flatten)]
    pub error: OpError,
}

/// Скачанный и разобранный, но не подтверждённый сторонний модуль (Q13); файлы — в `.staging`.
/// `Debug` нет намеренно, как и у `Origin`.
#[derive(Clone)]
pub struct Pending {
    pub manifest: Arc<Manifest>,
    /// Целиком; наружу — только `shown`. `None` — архив загружен из локального файла.
    pub url: Option<String>,
    pub sha256: String,
    pub size: u64,
    pub unpacked_size: u64,
    /// Версия установленного модуля с этим именем.
    pub installed: Option<String>,
    /// Ссылка, по которой он взят, — целиком. Другая — модуль заменит, может быть, чужой автор.
    pub from: Option<String>,
    /// Установлен этот же архив: обновлений нет (Q15).
    pub same: bool,
}

/// Ссылка для показа: без строки запроса и фрагмента (В4).
pub fn shown(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// Место на накопителе модулей (П8), байт.
#[derive(Default)]
pub struct Usage {
    /// `None` — неизвестно.
    pub free: Option<u64>,
    pub ubifs: bool,
    /// Все установленные с диска, и сторонние: занимает и освободит замена версии (`disk::freed`).
    pub installed: BTreeMap<ModuleName, (u64, u64)>,
    /// Сколько скачает установка, если меньше полного архива: движок у стоящей версии тот же.
    pub light: BTreeMap<ModuleName, u64>,
    /// Что обновит «Обновить все».
    pub updates: BTreeSet<ModuleName>,
    /// Сторонние без ссылки: «Обновить» им откажет (`relink`), новую версию ставят файлом или по ссылке.
    pub unlinked: BTreeSet<ModuleName>,
}

/// Идущая операция и отказы прежних.
#[derive(Clone, Default)]
pub struct View {
    /// Модуль и вид операции: `install`, `uninstall` или `probe` — у него до разбора архива имени
    /// нет. Установка с зависимостями называет тот, который ставится сейчас.
    pub operation: Option<(Option<ModuleName>, &'static str)>,
    /// Название ставимого стороннего: ни в каталоге, ни в списке модулей его ещё нет.
    pub title: Option<L10n>,
    /// Номер идущей операции; конец операции его увеличивает. Первый у каждого запуска ядра свой
    /// (`first_id`).
    pub id: u64,
    /// Шаги идущего набора; у прочих операций пусто.
    pub steps: Vec<Step>,
    /// Набор ещё можно прервать.
    pub cancellable: bool,
    /// Последний отказ каждого модуля; стирается началом операции над ним же (B17), а принятым
    /// набором — у всех.
    pub errors: BTreeMap<ModuleName, Failure>,
    pub pending: Option<Pending>,
    /// Отказ загрузки по ссылке или установки нового стороннего; стирается следующим `probe`, `cancel` и
    /// `dismiss`. Вместе с `pending` или идущим `probe` не бывает.
    pub probe_error: Option<ThirdFailure>,
    /// Пока слот был занят, пришёл повод обновить модули.
    pub(super) due: bool,
}

impl View {
    pub(super) fn begin(&mut self, name: &ModuleName, kind: &'static str) {
        self.errors.remove(name);
        self.operation = Some((Some(name.clone()), kind));
    }

    /// Конец операции: слот свободен. `true` — её конца ждало обновление модулей (`due`).
    #[must_use]
    pub(super) fn end(&mut self) -> bool {
        (self.operation, self.title) = (None, None);
        self.id += 1;
        self.steps.clear();
        self.cancellable = false;
        std::mem::take(&mut self.due)
    }
}
