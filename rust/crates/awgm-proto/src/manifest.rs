//! Манифест модуля (MODULES.md §3). Неизвестное поле — отказ (`deny_unknown_fields` на
//! каждом уровне); правила, которых не выражает serde, проверяет `Manifest::parse`.

use std::fmt;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backup::BackupDecl;
use crate::card::CardDecl;
use crate::name::{ModuleName, THIRD_PARTY};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Manifest {
    pub name: ModuleName,
    /// В исходнике поля нет — его дописывает упаковка (`stamp`, решение В2); у стороннего — своё.
    pub version: String,
    /// Номер контракта и автор — у стороннего модуля оба обязательны, у прочих их нет (Q11, Q14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub title: L10n,
    pub description: L10n,
    pub bin: String,
    pub executors: Vec<Executor>,
    pub requires: Requires,
    /// Раздел меню, под которым компонент стоит в списке панели. Сторонний может не называть, у
    /// модуля каталога поля требует упаковка (`awgm-devkit catalog`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ShellSection>,
    /// Группа взаимоисключения; поля нет — модуль ни с кем не делит движок.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<Exclusive>,
    pub capabilities: Vec<Capability>,
    pub resources: Vec<String>,
    pub streams: Vec<String>,
    /// По умолчанию пусто (MODULES.md §3).
    #[serde(default)]
    pub public: Vec<String>,
    /// Ключи, которые модуль открывает соседям на `SHARED_PATH` (MODULES.md §1).
    #[serde(default)]
    pub shares: Vec<String>,
    /// Ключи соседей, которые модуль читает.
    #[serde(default)]
    pub reads: Vec<String>,
    pub menu: Vec<MenuItem>,
    pub ui: Ui,
    /// Карточка на «Обзоре»; поля нет — нет и карточки.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardDecl>,
    /// Модуль отвечает на `DIAGNOSTICS_PATH`: его раздел входит в отчёт диагностики.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub diagnostics: bool,
    /// Модуль отвечает на `TUNNELS_PATH`: его туннели стоят на странице «Туннели».
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tunnels: bool,
    /// Модуль отвечает на `TRAFFIC_PATH`: трафик его прокси виден рядом с трафиком туннелей.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub traffic: bool,
    /// Модуль понимает `bin release`: ядро зовёт его после конца без перезапуска (§4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub release: bool,
    /// Файлы модуля вне файла данных, которые входят в резервную копию; бинарь понимает `backup-scope` (§4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupDecl>,
    pub schema: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct L10n {
    pub ru: String,
    pub en: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Executor {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Requires {
    pub modules: Vec<ModuleName>,
    pub kmod: bool,
}

/// Движок группы `group` одновременно включён только у одного модуля.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Exclusive {
    pub group: String,
    /// Замки (`flock`) служб вне AWGM, с которыми движок не уживается.
    #[serde(default)]
    pub locks: Vec<LockFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LockFile {
    pub path: String,
    /// Название службы для панели.
    pub title: String,
}

/// Закрытый список прав (MODULES.md §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Capability {
    #[serde(rename = "tunnels.read")]
    TunnelsRead,
    #[serde(rename = "tunnels.write")]
    TunnelsWrite,
    #[serde(rename = "ndms.read")]
    NdmsRead,
    #[serde(rename = "ndms.write")]
    NdmsWrite,
    #[serde(rename = "ports")]
    Ports,
    #[serde(rename = "publications")]
    Publications,
    #[serde(rename = "policies")]
    Policies,
    #[serde(rename = "backup")]
    Backup,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::TunnelsRead => "tunnels.read",
            Capability::TunnelsWrite => "tunnels.write",
            Capability::NdmsRead => "ndms.read",
            Capability::NdmsWrite => "ndms.write",
            Capability::Ports => "ports",
            Capability::Publications => "publications",
            Capability::Policies => "policies",
            Capability::Backup => "backup",
        }
    }

    /// Право только у модулей каталога: копия настроек содержит все ключи.
    pub fn catalog_only(self) -> bool {
        matches!(self, Capability::Backup)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MenuItem {
    pub section: Section,
    pub id: String,
    pub href: String,
    pub label: L10n,
    pub order: i32,
}

/// Раздел оболочки по id либо новый раздел. У untagged serde имени лишнего поля не называет —
/// отказ есть, текст общий (известное ограничение, F7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Section {
    Shell(ShellSection),
    New { id: String, label: L10n, icon: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellSection {
    Status,
    Internet,
    Servers,
    Home,
    Rules,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Ui {
    pub routes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// Не JSON или не та форма (текст serde: у неизвестного поля — его имя).
    Json(String),
    /// Форма верна, нарушено правило контракта: поле и значение.
    Invalid(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Json(e) => write!(f, "манифест: {e}"),
            ManifestError::Invalid(e) => write!(f, "манифест: {e}"),
        }
    }
}

impl std::error::Error for ManifestError {}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Manifest, ManifestError> {
        let m: Manifest = serde_json::from_slice(bytes).map_err(|e| ManifestError::Json(e.to_string()))?;
        m.check()?;
        Ok(m)
    }

    /// Модуль годен этому ядру (Q11): модуль каталога — той же версии, сторонний — по номеру
    /// контракта.
    pub fn compatible(&self, core_version: &str) -> bool {
        if self.name.is_third_party() { self.contract == Some(crate::CONTRACT) } else { self.version == core_version }
    }

    fn check(&self) -> Result<(), ManifestError> {
        let bad = |field: String, v: &str, why: &str| Err(ManifestError::Invalid(format!("{field} = {v:?}: {why}")));
        if !version_ok(&self.version) {
            return bad("version".to_owned(), &self.version, "один компонент пути [0-9A-Za-z][0-9A-Za-z.+_~-]{0,31}, не current");
        }
        for (field, set) in [("contract", self.contract.is_some()), ("author", self.author.is_some())] {
            if set != self.name.is_third_party() {
                let why = if set { "только у стороннего компонента (имя x-…)" } else { "обязательно у стороннего компонента (имя x-…)" };
                return Err(ManifestError::Invalid(format!("{field}: {why}")));
            }
        }
        if let Some((i, c)) = self.capabilities.iter().enumerate().find(|(_, c)| c.catalog_only() && self.name.is_third_party()) {
            return bad(format!("capabilities[{i}]"), c.as_str(), "только у компонентов каталога");
        }
        let text = |field: String, s: &str, max: usize| {
            if text_ok(s, max) { Ok(()) } else { bad(field, s, &format!("длина — 1…{max}, {NAME_RULE}")) }
        };
        let label = |field: &str, l: &L10n| text(format!("{field}.ru"), &l.ru, LABEL_MAX).and_then(|()| text(format!("{field}.en"), &l.en, LABEL_MAX));
        if let Some(a) = &self.author {
            text("author".to_owned(), a, LABEL_MAX)?;
        }
        label("title", &self.title)?;
        // Описания может и не быть.
        for (l, s) in [("ru", &self.description.ru), ("en", &self.description.en)].into_iter().filter(|(_, s)| !s.is_empty()) {
            text(format!("description.{l}"), s, TEXT_MAX)?;
        }
        let key = format!("{}.", self.name);
        // Ключ потока — имя события SSE, открытый ключ — сегмент пути: перевод строки и `/` в них недопустимы.
        let key_chars = |field: String, k: &str| {
            if k.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) { Ok(()) } else { bad(field, k, "символы ключа — [A-Za-z0-9._-]") }
        };
        for (field, list) in [("resources", &self.resources), ("streams", &self.streams), ("shares", &self.shares)] {
            for (i, k) in list.iter().enumerate() {
                if !k.starts_with(&key) {
                    return bad(format!("{field}[{i}]"), k, &format!("ключ должен начинаться с {key:?}"));
                }
                key_chars(format!("{field}[{i}]"), k)?;
            }
        }
        for (i, k) in self.reads.iter().enumerate() {
            let owner = k.split_once('.').and_then(|(n, _)| n.parse::<ModuleName>().ok());
            if owner.is_none_or(|n| n == self.name) {
                return bad(format!("reads[{i}]"), k, "ключ — <имя другого компонента>.<…>");
            }
            key_chars(format!("reads[{i}]"), k)?;
        }
        let paths = std::iter::once(("bin".to_owned(), &self.bin))
            .chain(self.executors.iter().enumerate().map(|(i, e)| (format!("executors[{i}].path"), &e.path)));
        for (field, p) in paths {
            // Путь к файлу попадает в текст отказа и в журнал.
            text(field.clone(), p, TEXT_MAX)?;
            let path = Path::new(p);
            if path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
                return bad(field, p, "путь — относительный, без ..");
            }
        }
        for (i, e) in self.executors.iter().enumerate() {
            text(format!("executors[{i}].name"), &e.name, LABEL_MAX)?;
        }
        let public = format!("/api/m/{}/", self.name);
        for (i, p) in self.public.iter().enumerate() {
            if !p.starts_with(&public) {
                return bad(format!("public[{i}]"), p, &format!("путь должен начинаться с {public:?}"));
            }
            // По этому списку решают, ставить ли сторонний модуль (Q13): каждая запись значит ровно то, что
            // показано, — сам путь и вложенное. Одно начало кончается на «/» и тоже отвергается: весь модуль не открыть.
            text(format!("public[{i}]"), p, TEXT_MAX)?;
            if p.ends_with('/') || !plain_path(p) {
                return bad(format!("public[{i}]"), p, &format!("после {public:?} — непустой путь, видимые ASCII, без / на конце, //, .., сегмента . и символов % \\ ; ? #"));
            }
        }
        let addr = |field: String, s: &str| page_addr(&self.name, s).or_else(|why| bad(field, s, &why));
        let id = |field: String, s: &str| {
            let ok = (1..=LABEL_MAX).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
            if ok { Ok(()) } else { bad(field, s, &format!("длина — 1…{LABEL_MAX}, символы — [A-Za-z0-9._-]")) }
        };
        for (i, r) in self.ui.routes.iter().enumerate() {
            addr(format!("ui.routes[{i}]"), r)?;
        }
        for (i, m) in self.menu.iter().enumerate() {
            addr(format!("menu[{i}].href"), &m.href)?;
            id(format!("menu[{i}].id"), &m.id)?;
            label(&format!("menu[{i}].label"), &m.label)?;
            if let Section::New { id: s, label: l, icon } = &m.section {
                id(format!("menu[{i}].section.id"), s)?;
                label(&format!("menu[{i}].section.label"), l)?;
                text(format!("menu[{i}].section.icon"), icon, LABEL_MAX)?;
            }
        }
        if let Some(c) = &self.card {
            if let Some(t) = &c.title {
                label("card.title", t)?;
            }
            if let Some(h) = &c.href {
                addr("card.href".to_owned(), h)?;
            }
        }
        // Без ключа ядро не примет инвалидацию, и показанное молча не обновлялось бы.
        for (field, set) in [("card", self.card.is_some()), ("tunnels", self.tunnels)] {
            let res = format!("{key}{field}");
            if set && !self.resources.contains(&res) {
                return Err(ManifestError::Invalid(format!("{field}: нужен ресурс {res:?} в resources")));
            }
        }
        // Ключ ряда у обоих — `<модуль>:<id>`: одинаковые id двух списков дали бы чужие счётчики.
        if self.traffic && self.tunnels {
            return Err(ManifestError::Invalid("traffic: вместе с tunnels нельзя".to_owned()));
        }
        if let Some(x) = &self.exclusive {
            if !engine_group_ok(&x.group) {
                return bad("exclusive.group".to_owned(), &x.group, "группа — [a-z0-9-], до 64 символов");
            }
            for (i, l) in x.locks.iter().enumerate() {
                let p = Path::new(&l.path);
                if !p.is_absolute() || p.file_name().is_none() || p.components().any(|c| c == Component::ParentDir) {
                    return bad(format!("exclusive.locks[{i}].path"), &l.path, "путь — абсолютный, к файлу, без ..");
                }
                if x.locks[..i].iter().any(|o| Path::new(&o.path) == p) {
                    return bad(format!("exclusive.locks[{i}].path"), &l.path, "замок назван дважды");
                }
                text(format!("exclusive.locks[{i}].path"), &l.path, TEXT_MAX)?;
                text(format!("exclusive.locks[{i}].title"), &l.title, LABEL_MAX)?;
            }
        }
        if let Some(b) = &self.backup {
            b.check().map_err(ManifestError::Invalid)?;
            // Этот замок у права группы держит само ядро: копия всегда отказывала бы.
            if let Some(l) = b.lock.as_ref().filter(|l| self.exclusive.iter().flat_map(|x| &x.locks).any(|o| o.path == **l)) {
                return bad("backup.lock".to_owned(), l, "замок уже назван в exclusive.locks");
            }
        }
        if let Some(i) = self.requires.modules.iter().position(|m| *m == self.name) {
            return bad(format!("requires.modules[{i}]"), self.name.as_str(), "компонент не зависит от себя");
        }
        Ok(())
    }
}

/// Пределы строк, которые видит человек, в символах: имена и подписи; описание и пути.
const LABEL_MAX: usize = 64;
const TEXT_MAX: usize = 256;

/// Чего ещё требует `text_ok` — для текста отказа.
pub(crate) const NAME_RULE: &str = "не одни пробелы, без управляющих и невидимых";

/// Символа не видно либо он меняет вид соседних.
pub(crate) fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// Строка для панели видна целиком, не рвётся и не меняет вид соседних (мягкий перенос, символы
/// нулевой ширины, направляющие, разделители строк — отказ).
pub(crate) fn text_ok(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= max && !s.chars().any(hidden)
}

/// Имя группы движков (`exclusive`): одно правило манифесту и каталогу.
pub(crate) fn engine_group_ok(s: &str) -> bool {
    (1..=LABEL_MAX).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Путь, который ядро и любой разбор на стороне модуля поймут одинаково: видимые ASCII, без кодированных
/// символов, параметров, пустых сегментов и переходов `.` и `..`. Доступны без входа только такие.
pub fn plain_path(p: &str) -> bool {
    p.bytes().all(|b| b.is_ascii_graphic() && !b"%\\;?#".contains(&b)) && !p.contains("//") && !p.contains("..") && p.split('/').all(|s| s != ".")
}

/// Адрес страницы, на которую модуль `name` вправе сослаться: пункт меню, карточка, туннель. Отказ — чем негоден.
pub fn page_addr(name: &ModuleName, s: &str) -> Result<(), String> {
    let under = |s: &str, base: &str| s.strip_prefix(base).is_some_and(|r| r.is_empty() || r.starts_with('/'));
    if !addr_ok(s) {
        return Err(format!("адрес панели: начинается с / (не //), видимые ASCII без \\, до {TEXT_MAX}"));
    }
    // B26: страницы стороннего — только свои; `plain_path` — чтобы `..` не увёл браузер из них.
    if name.is_third_party() {
        let own = format!("/x/{name}");
        return if plain_path(s) && under(s, &own) { Ok(()) } else { Err(format!("у стороннего компонента — {own:?} или ниже, без символов % ; ? # и сегментов . и ..")) };
    }
    let path = s.split(['?', '#']).next().unwrap_or_default();
    // `..`, `.` и `%` браузер или маршрутизатор панели свернёт — занятое начало иначе не увидеть.
    if !plain_path(path) {
        return Err("путь без //, .., сегмента . и символов % ;".to_owned());
    }
    match ["/x", "/_x", "/_app", "/api", "/mcp", "/.well-known"].into_iter().find(|b| under(path, b)) {
        Some(b) => Err(format!("начало {b}/ занято")),
        None => Ok(()),
    }
}

/// Адрес страницы этой панели: `//узел` и `/\узел` браузер счёл бы чужим узлом.
fn addr_ok(s: &str) -> bool {
    s.len() <= TEXT_MAX && s.starts_with('/') && !s.starts_with("//") && s.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
}

/// П16: версия — один компонент пути (каталог `<имя>/<версия>`), не `current`.
fn version_ok(version: &str) -> bool {
    let v = version.as_bytes();
    (1..=32).contains(&v.len())
        && v[0].is_ascii_alphanumeric()
        && v.iter().all(|b| b.is_ascii_alphanumeric() || b".+_~-".contains(b))
        && version != "current"
}

/// Сторонний модуль под другой номер контракта (Q11). Форма такого манифеста этому ядру неизвестна,
/// поэтому здесь только то, что прочитано наверняка.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Foreign {
    pub name: ModuleName,
    /// `None` — поля нет или это не версия в нашем смысле.
    pub version: Option<String>,
}

impl Foreign {
    /// Нестрогое чтение: незнакомые поля не мешают. `None` — модуль не сторонний, контракт наш или
    /// имени с номером не прочитать; тогда судит `Manifest::parse`.
    pub fn read(bytes: &[u8]) -> Option<Foreign> {
        #[derive(Deserialize)]
        struct Head {
            name: ModuleName,
            contract: u32,
            #[serde(default)]
            version: Value,
        }
        let h: Head = serde_json::from_slice(bytes).ok()?;
        let version = h.version.as_str().filter(|v| version_ok(v)).map(str::to_owned);
        (h.name.is_third_party() && h.contract != crate::CONTRACT).then_some(Foreign { name: h.name, version })
    }
}

/// Дописывает `version` в исходный манифест (упаковка, решение В2). Поле уже есть — отказ:
/// версию ставит только упаковка. У стороннего модуля наоборот: версия своя (Q11), нет её — отказ,
/// `version` не нужна. Результат — канонический вид: ключи по алфавиту, с
/// отступами; порядок ключей в контракт не входит.
pub fn stamp(source: &[u8], version: &str) -> Result<Vec<u8>, ManifestError> {
    let mut v: Value = serde_json::from_slice(source).map_err(|e| ManifestError::Json(e.to_string()))?;
    let Some(obj) = v.as_object_mut() else {
        return Err(ManifestError::Invalid("манифест — не объект JSON".into()));
    };
    let third = obj.get("name").and_then(Value::as_str).is_some_and(|n| n.starts_with(THIRD_PARTY));
    match (third, obj.contains_key("version")) {
        (true, true) => {}
        (true, false) => return Err(ManifestError::Invalid("version: сторонний модуль (имя x-…) указывает свою версию в исходнике".into())),
        (false, true) => return Err(ManifestError::Invalid("version уже есть в исходнике: его дописывает упаковка".into())),
        (false, false) => drop(obj.insert("version".into(), Value::String(version.into()))),
    }
    serde_json::to_vec_pretty(&v).map_err(|e| ManifestError::Json(e.to_string()))
}

#[cfg(test)]
mod tests;
