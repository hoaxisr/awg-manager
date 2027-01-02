//! Что видят модули и панель о публикациях, и отказы.

use super::*;

pub(super) type Why = (PublicationReason, &'static str);

pub(super) const NO_KEENDNS: Why = (PublicationReason::NoKeendns, "KeenDNS не настроен");
pub(super) const FOREIGN: Why = (PublicationReason::Foreign, "домен занят записью роутера");
pub(super) const DRIFTED: Why = (PublicationReason::Drifted, "запись в роутере удалили или изменили");
pub(super) const UNCHECKED: Why = (PublicationReason::Unchecked, "публикация ещё не проверена");
pub(super) const OWNERLESS: Why = (PublicationReason::Ownerless, "владельцев нет, запись ещё не снята");
pub(super) const NO_RIGHT: Why = (PublicationReason::NoRight, "владелец не установлен или без права publications");

/// Обвязка публикаций.
pub struct Cfg {
    /// `/proc`.
    pub proc: PathBuf,
    pub ingress: Ingress,
    pub nginx: Nginx,
    /// Адрес панели, заданный флагом; нет — `127.0.0.1` и порт из настроек.
    pub fixed: Option<SocketAddrV4>,
}

/// Раздел `core.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Published {
    /// Имена, чьи записи `ip http proxy` ведёт ядро: имя здесь раньше, чем запись в роутере.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub owned: BTreeSet<Label>,
    /// Пустого набора владельцев нет: с последней заявкой уходит и имя.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub claims: BTreeMap<Label, BTreeMap<ModuleName, Vec<Route>>>,
    /// Имя самой панели: запись ведёт прямо на неё, мимо входа, поэтому модулям на этом имени места нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel: Option<Label>,
}

impl Published {
    /// Имена, у которых должна быть запись.
    pub(super) fn wanted(&self) -> impl Iterator<Item = &Label> {
        self.claims.keys().chain(&self.panel)
    }

    pub(super) fn wants(&self, name: &Label) -> bool {
        self.claims.contains_key(name) || self.is_panel(name)
    }

    pub(super) fn is_panel(&self, name: &Label) -> bool {
        self.panel.as_ref() == Some(name)
    }

    pub(crate) fn is_empty(&self) -> bool {
        *self == Published::default()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Путь, вложенный в него или накрывающий его — у другого модуля.
    Held(ModuleName),
    /// По этому имени открыта панель.
    Panel(Label),
    /// Имя занято записью роутера, заведённой не ядром.
    Foreign,
    /// Порт цели слушает процесс не этого модуля.
    Listening,
    /// Роутер не ответил или отказал: запись могла остаться, заявка на месте.
    Ndms(GuestError),
    Internal(String),
}

impl From<Lost> for Refusal {
    fn from(lost: Lost) -> Refusal {
        Refusal::Internal(lost.to_string())
    }
}

/// Данные страницы «Публикации» (B24).
#[derive(Debug, PartialEq)]
pub struct Overview {
    pub keendns: Option<KeenDns>,
    pub ssl: bool,
    /// Имя панели; путей у него нет.
    pub panel: Option<Item>,
    pub items: Vec<Item>,
    pub foreign: Vec<Foreign>,
    /// Роутер не прочитан: `keendns`, `ssl` и `foreign` пусты поэтому, состояния — прежние.
    pub error: Option<ErrorBody>,
}

/// Имя панели или имя с заявками; среди `items` без них — имя, чью запись роутер не дал снять.
#[derive(Debug, PartialEq)]
pub struct Item {
    pub name: Label,
    pub fqdn: Option<String>,
    pub state: PublicationState,
    pub reason: Option<ErrorBody>,
    pub claims: BTreeMap<ModuleName, Vec<Route>>,
}

/// Чужая запись — только показать.
#[derive(Debug, PartialEq, Eq)]
pub struct Foreign {
    pub name: String,
    pub upstream: String,
    /// `false` — роутер отвечает по имени только своей сети (стенд 28.12: снаружи вместо неё — веб-интерфейс роутера).
    pub public: bool,
}
