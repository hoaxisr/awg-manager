//! Манифест модуля (MODULES.md §3). Неизвестное поле — отказ (`deny_unknown_fields` на
//! каждом уровне); правила, которых не выражает serde, проверяет `Manifest::parse`.

use std::fmt;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    pub menu: Vec<MenuItem>,
    pub ui: Ui,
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
        }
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
            return bad("version".to_owned(), &self.version, "один компонент пути [0-9A-Za-z][0-9A-Za-z.+_-]{0,31}, не current");
        }
        for (field, set) in [("contract", self.contract.is_some()), ("author", self.author.is_some())] {
            if set != self.name.is_third_party() {
                let why = if set { "только у стороннего компонента (имя x-…)" } else { "обязательно у стороннего компонента (имя x-…)" };
                return Err(ManifestError::Invalid(format!("{field}: {why}")));
            }
        }
        let text = |field: String, s: &str, max: usize| {
            if text_ok(s, max) { Ok(()) } else { bad(field, s, &format!("длина — 1…{max}, не одни пробелы, без управляющих и невидимых")) }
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
        for (field, list) in [("resources", &self.resources), ("streams", &self.streams)] {
            for (i, k) in list.iter().enumerate() {
                if !k.starts_with(&key) {
                    return bad(format!("{field}[{i}]"), k, &format!("ключ должен начинаться с {key:?}"));
                }
                // Ключ потока — имя события SSE: перевод строки в нём недопустим.
                if !k.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
                    return bad(format!("{field}[{i}]"), k, "символы ключа — [A-Za-z0-9._-]");
                }
            }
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
        let own = format!("/x/{}", self.name);
        let under = |s: &str, base: &str| s.strip_prefix(base).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        let addr = |field: String, s: &str| {
            if !addr_ok(s) {
                return bad(field, s, &format!("адрес панели: начинается с / (не //), видимые ASCII без \\, до {TEXT_MAX}"));
            }
            // B26: страницы стороннего — только свои; `plain_path` — чтобы `..` не увёл браузер из них.
            if self.name.is_third_party() {
                return if plain_path(s) && under(s, &own) { Ok(()) } else { bad(field, s, &format!("у стороннего компонента — {own:?} или ниже, без символов % ; ? # и сегментов . и ..")) };
            }
            let path = s.split(['?', '#']).next().unwrap_or_default();
            // `..`, `.` и `%` браузер или маршрутизатор панели свернёт — занятое начало иначе не увидеть.
            if !plain_path(path) {
                return bad(field, s, "путь без //, .., сегмента . и символов % ;");
            }
            match ["/x", "/_x", "/_app", "/api", "/mcp", "/.well-known"].into_iter().find(|b| under(path, b)) {
                Some(b) => bad(field, s, &format!("начало {b}/ занято")),
                None => Ok(()),
            }
        };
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
        if let Some(x) = &self.exclusive {
            if x.group.is_empty() || !x.group.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return bad("exclusive.group".to_owned(), &x.group, "символы группы — [a-z0-9-]");
            }
            text("exclusive.group".to_owned(), &x.group, LABEL_MAX)?;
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
        if let Some(i) = self.requires.modules.iter().position(|m| *m == self.name) {
            return bad(format!("requires.modules[{i}]"), self.name.as_str(), "компонент не зависит от себя");
        }
        Ok(())
    }
}

/// Пределы строк, которые видит человек, в символах: имена и подписи; описание и пути.
const LABEL_MAX: usize = 64;
const TEXT_MAX: usize = 256;

/// Строка для панели видна целиком, не рвётся и не меняет вид соседних (мягкий перенос, символы
/// нулевой ширины, направляющие, разделители строк — отказ).
fn text_ok(s: &str, max: usize) -> bool {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
    };
    !s.trim().is_empty() && s.chars().count() <= max && !s.chars().any(hidden)
}

/// Путь, который ядро и любой разбор на стороне модуля поймут одинаково: видимые ASCII, без кодированных
/// символов, параметров, пустых сегментов и переходов `.` и `..`. Доступны без входа только такие.
pub fn plain_path(p: &str) -> bool {
    p.bytes().all(|b| b.is_ascii_graphic() && !b"%\\;?#".contains(&b)) && !p.contains("//") && !p.contains("..") && p.split('/').all(|s| s != ".")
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
        && v.iter().all(|b| b.is_ascii_alphanumeric() || b".+_-".contains(b))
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
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const INGRESS: &str = include_str!("../testdata/manifest_ingress.json");

    fn expected() -> Manifest {
        let l = |ru: &str, en: &str| L10n { ru: ru.into(), en: en.into() };
        Manifest {
            name: "ingress".parse().unwrap(),
            version: "3.1.0".into(),
            contract: None,
            author: None,
            title: l("VLESS / REALITY", "VLESS / REALITY"),
            description: l("VLESS- и REALITY-серверы на роутере", "…"),
            bin: "awgm-mod-ingress".into(),
            executors: vec![Executor { name: "xhttpd".into(), path: "bin/xhttpd".into() }],
            requires: Requires { modules: vec![], kmod: false },
            group: None,
            exclusive: None,
            capabilities: vec![Capability::TunnelsRead, Capability::NdmsRead, Capability::NdmsWrite],
            resources: vec!["ingress.list".into(), "ingress.clients".into()],
            streams: vec!["ingress.clientTraffic".into()],
            public: vec![],
            menu: vec![MenuItem {
                section: Section::Shell(ShellSection::Servers),
                id: "srv-vless".into(),
                href: "/servers/vless".into(),
                label: l("VLESS / Reality", "VLESS / Reality"),
                order: 20,
            }],
            ui: Ui { routes: vec!["/servers/vless".into()] },
            schema: 1,
        }
    }

    fn with(f: impl FnOnce(&mut Value)) -> Vec<u8> {
        let mut v: Value = serde_json::from_str(INGRESS).unwrap();
        f(&mut v);
        serde_json::to_vec(&v).unwrap()
    }

    #[test]
    fn manifest_parses_contract_example() {
        assert_eq!(Manifest::parse(INGRESS.as_bytes()).unwrap(), expected());
        // В2(б): исходник без `version`, версию дописывает упаковка.
        let src = with(|v| {
            v.as_object_mut().unwrap().remove("version");
        });
        assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("version")));
        assert_eq!(Manifest::parse(&stamp(&src, "3.1.0").unwrap()).unwrap(), expected());
        // Без `public` — пустой список (MODULES.md §3).
        let src = with(|v| {
            v.as_object_mut().unwrap().remove("public");
        });
        assert_eq!(Manifest::parse(&src).unwrap(), expected());
        // Уже со штампом — отказ.
        assert!(matches!(stamp(INGRESS.as_bytes(), "3.1.0"), Err(ManifestError::Invalid(e)) if e.contains("version")));
        // Новый раздел меню.
        let m = Manifest::parse(&with(|v| {
            v["menu"][0]["section"] = json!({"id": "vpn", "label": {"ru": "ВПН", "en": "VPN"}, "icon": "globe"});
        }))
        .unwrap();
        let l = L10n { ru: "ВПН".into(), en: "VPN".into() };
        assert_eq!(m.menu[0].section, Section::New { id: "vpn".into(), label: l, icon: "globe".into() });
        assert_eq!(Capability::NdmsWrite.as_str(), "ndms.write");
        assert_eq!(Capability::TunnelsRead.as_str(), "tunnels.read");
        assert_eq!(Capability::NdmsRead.as_str(), "ndms.read");
    }

    // Мутация: снять `rename` у `Ports` → красный.
    #[test]
    fn ports_capability_parses() {
        let m = Manifest::parse(&with(|v| v["capabilities"] = json!(["ports"]))).unwrap();
        assert_eq!(m.capabilities, [Capability::Ports]);
        assert_eq!(serde_json::to_value(Capability::Ports).unwrap(), Capability::Ports.as_str());
    }

    // Мутация: снять `rename` у `Publications` → красный.
    #[test]
    fn publications_capability_parses() {
        let m = Manifest::parse(&with(|v| v["capabilities"] = json!(["publications"]))).unwrap();
        assert_eq!(m.capabilities, [Capability::Publications]);
        assert_eq!(serde_json::to_value(Capability::Publications).unwrap(), Capability::Publications.as_str());
    }

    // П14: разделы оболочки — закрытый список. Мутации: убрать `Rules`; добавить `Manage` → красный.
    #[test]
    fn shell_sections_match_panel() {
        let section = |s: &str| Manifest::parse(&with(|v| v["menu"][0]["section"] = json!(s))).map(|m| m.menu[0].section.clone());
        for s in ["status", "internet", "servers", "home", "rules", "system"] {
            assert_eq!(serde_json::to_value(section(s).unwrap()).unwrap(), json!(s));
        }
        assert!(matches!(section("manage"), Err(ManifestError::Json(_))));
    }

    // Группа — раздел меню из того же закрытого списка; сторонний может её не называть. Мутация:
    // `String` вместо перечисления → `vpn` принят, красный.
    #[test]
    fn manifest_group_optional_and_closed() {
        let group = |v: &Value| Manifest::parse(&with(|m| m["group"] = v.clone())).map(|m| m.group);
        assert_eq!(Manifest::parse(INGRESS.as_bytes()).unwrap().group, None);
        assert_eq!(group(&json!("rules")).unwrap(), Some(ShellSection::Rules));
        assert!(matches!(group(&json!("vpn")), Err(ManifestError::Json(e)) if e.contains("vpn")));
    }

    // Мутация: снять `deny_unknown_fields` у `Manifest` → красный.
    #[test]
    fn manifest_unknown_field_named() {
        let src = with(|v| v["colour"] = json!("red"));
        assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("colour")));
        // Вложенные типы — тоже.
        let src = with(|v| v["menu"][0]["label"]["de"] = json!("x"));
        assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("de")));
        // Untagged `Section`: отказ есть, имени поля serde не называет (F7).
        let src = with(|v| {
            v["menu"][0]["section"] = json!({"id": "vpn", "label": {"ru": "В", "en": "V"}, "icon": "g", "x": 1});
        });
        assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(_))));
    }

    // Мутация: не проверять первый символ (`v[0]`) → `.new`, `.staging` приняты, красный.
    #[test]
    fn manifest_version_is_one_component() {
        let long = "1".repeat(33);
        for bad in ["../../x", "a/b", "current", ".new", ".staging", "", long.as_str()] {
            let src = with(|v| v["version"] = json!(bad));
            match Manifest::parse(&src) {
                Err(ManifestError::Invalid(e)) => assert!(e.starts_with("version"), "{bad:?}: {e}"),
                r => panic!("{bad:?}: {r:?}"),
            }
        }
        for ok in ["3.0.0", "dev-1+g0a", "origin.json", &"1".repeat(32)] {
            let m = Manifest::parse(&with(|v| v["version"] = json!(ok))).unwrap();
            assert_eq!(m.version, ok);
        }
    }

    /// Манифест стороннего модуля `x-foo`.
    fn third(f: impl FnOnce(&mut Value)) -> Vec<u8> {
        with(|v| {
            for (k, x) in [("name", json!("x-foo")), ("version", json!("0.4.1")), ("contract", json!(1)), ("author", json!("Автор"))] {
                v[k] = x;
            }
            v["resources"] = json!(["x-foo.list"]);
            v["streams"] = json!([]);
            v["menu"][0]["href"] = json!("/x/x-foo");
            v["ui"]["routes"] = json!(["/x/x-foo"]);
            f(v);
        })
    }

    // Q11, Q14. Мутация на правило: снять проверку → свой случай красный.
    #[test]
    fn manifest_third_party_fields() {
        let m = Manifest::parse(&third(|v| v["public"] = json!(["/api/m/x-foo/sub"]))).unwrap();
        assert_eq!((m.name.as_str(), m.contract, m.author.as_deref()), ("x-foo", Some(1), Some("Автор")));
        assert_eq!(m.resources, ["x-foo.list"]);
        // Номер, которого ядро не знает, — не порча манифеста: решает `compatible`.
        assert_eq!(Manifest::parse(&third(|v| v["contract"] = json!(2))).unwrap().contract, Some(2));
        let long = "я".repeat(64);
        assert_eq!(Manifest::parse(&third(|v| v["author"] = json!(long))).unwrap().author, Some(long));
        let without = |k: &str| third(|v| drop(v.as_object_mut().unwrap().remove(k)));
        for (what, src, field) in [
            ("без contract", without("contract"), "contract"),
            ("без author", without("author"), "author"),
            ("пустой author", third(|v| v["author"] = json!("")), "author"),
            ("65 символов", third(|v| v["author"] = json!("a".repeat(65))), "author"),
            ("перевод строки", third(|v| v["author"] = json!("a\nb")), "author"),
            ("contract у модуля каталога", with(|v| v["contract"] = json!(1)), "contract"),
            ("author у модуля каталога", with(|v| v["author"] = json!("a")), "author"),
            ("чужой ключ", third(|v| v["resources"] = json!(["foo.list"])), "resources[0]"),
        ] {
            match Manifest::parse(&src) {
                Err(ManifestError::Invalid(e)) => assert!(e.starts_with(field), "{what}: {e}"),
                r => panic!("{what}: {r:?}"),
            }
        }
    }

    // Мутации: снять проверку пробелов, длины, любого из диапазонов; не проверять одно из полей →
    // красный.
    #[test]
    fn manifest_shown_text_visible() {
        type Put = fn(&mut Value, &str);
        fn lock(v: &mut Value, path: &str, title: &str) {
            v["exclusive"] = json!({"group": "g", "locks": [{"path": path, "title": title}]});
        }
        fn section(v: &mut Value, ru: &str, en: &str, icon: &str) {
            v["menu"][0]["section"] = json!({"id": "vpn", "label": {"ru": ru, "en": en}, "icon": icon});
        }
        // Поле, предел, обязательное начало, запись.
        let fields: [(&str, usize, &str, Put); 15] = [
            ("author", 64, "", |v, s| v["author"] = json!(s)),
            ("title.ru", 64, "", |v, s| v["title"]["ru"] = json!(s)),
            ("title.en", 64, "", |v, s| v["title"]["en"] = json!(s)),
            ("description.ru", 256, "", |v, s| v["description"]["ru"] = json!(s)),
            ("description.en", 256, "", |v, s| v["description"]["en"] = json!(s)),
            ("menu[0].label.ru", 64, "", |v, s| v["menu"][0]["label"]["ru"] = json!(s)),
            ("menu[0].label.en", 64, "", |v, s| v["menu"][0]["label"]["en"] = json!(s)),
            ("menu[0].section.label.ru", 64, "", |v, s| section(v, s, "a", "globe")),
            ("menu[0].section.label.en", 64, "", |v, s| section(v, "a", s, "globe")),
            ("menu[0].section.icon", 64, "", |v, s| section(v, "a", "a", s)),
            ("exclusive.locks[0].title", 64, "", |v, s| lock(v, "/tmp/x", s)),
            ("exclusive.locks[0].path", 256, "/", |v, s| lock(v, s, "X")),
            ("bin", 256, "", |v, s| v["bin"] = json!(s)),
            ("executors[0].name", 64, "", |v, s| v["executors"][0]["name"] = json!(s)),
            ("executors[0].path", 256, "", |v, s| v["executors"][0]["path"] = json!(s)),
        ];
        let mut bad = vec!["a\nb".to_owned()];
        for r in [
            '\u{AD}'..='\u{AD}',
            '\u{61C}'..='\u{61C}',
            '\u{200B}'..='\u{200F}',
            '\u{2028}'..='\u{202E}',
            '\u{2060}'..='\u{2064}',
            '\u{2066}'..='\u{2069}',
            '\u{FEFF}'..='\u{FEFF}',
        ] {
            bad.extend(r.map(|c| format!("a{c}b")));
        }
        for (field, max, head, put) in fields {
            let mut bad = bad.clone();
            bad.push("я".repeat(max + 1 - head.len()));
            if head.is_empty() {
                bad.extend([" ", "\u{a0}\u{3000} "].map(str::to_owned));
            }
            // Описания может и не быть.
            if head.is_empty() && !field.starts_with("description") {
                bad.push(String::new());
            }
            for s in bad.iter().map(|s| format!("{head}{s}")) {
                match Manifest::parse(&third(|v| put(v, &s))) {
                    Err(ManifestError::Invalid(e)) => assert!(e.starts_with(field), "{field} {s:?}: {e}"),
                    r => panic!("{field} {s:?}: {r:?}"),
                }
            }
            for s in ["я".repeat(max - head.len()), "Ünï «Ко» — 日本 & Co.".to_owned()] {
                Manifest::parse(&third(|v| put(v, &format!("{head}{s}")))).unwrap();
            }
        }
        Manifest::parse(&third(|v| v["description"] = json!({"ru": "", "en": ""}))).unwrap();
        let group = |n: usize| Manifest::parse(&third(|v| v["exclusive"] = json!({"group": "g".repeat(n)})));
        assert!(group(64).is_ok() && group(65).is_err());
        // Название модуля каталога — по тому же правилу.
        assert!(Manifest::parse(&with(|v| v["title"]["ru"] = json!("\u{202E}x"))).is_err());
    }

    // Запись `public` значит одно: сам путь и вложенное. Весь модуль ею не открыть, и нет записей, которые ядро
    // не применит никогда. Мутации: без отказа «/» на конце; без `plain_path`; без предела
    // длины → красный.
    #[test]
    fn manifest_public_entries_are_effective() {
        let parse = |s: &str| Manifest::parse(&third(|v| v["public"] = json!(["/api/m/x-foo/ok", s])));
        for tail in ["rpc", "rpc/a", "a.b", ".well-known/x", "a_b-c~d@e:f!$&'()*+,="] {
            let s = format!("/api/m/x-foo/{tail}");
            assert_eq!(parse(&s).unwrap().public[1], s);
        }
        let bad = [
            "", "/", "rpc/", "rpc//a", "/rpc", "%72pc", "rpc;a", "rpc\\a", "../x-bar/rpc", "rpc/..", "a..b", ".", "./rpc", "rpc/./a", "rpc/.", "rpc?a", "rpc#a", "r c", " ", "я", "rpc/．．",
            "a\nb", "a\u{200B}b",
        ];
        for s in bad.map(|t| format!("/api/m/x-foo/{t}")).iter().map(String::as_str).chain(["/api/m/x-foo", "/api/m/x-foobar/rpc", "/api/m/x-bar/rpc", ""]) {
            match parse(s) {
                Err(ManifestError::Invalid(e)) => assert!(e.starts_with("public[1]"), "{s:?}: {e}"),
                r => panic!("{s:?}: {r:?}"),
            }
        }
        let long = |n: usize| format!("/api/m/x-foo/{}", "a".repeat(n - "/api/m/x-foo/".len()));
        assert!(parse(&long(256)).is_ok() && parse(&long(257)).is_err());
    }

    // Адрес не уводит на чужой узел, id — без сюрпризов. Мутация: снять любое из условий или проверку
    // одного из полей → красный.
    #[test]
    fn manifest_addresses_and_ids_strict() {
        type Put = fn(&mut Value, &str);
        fn check(fields: &[(&str, Put)], bad: &[&str], ok: &[&str]) {
            for (field, put) in fields {
                for s in bad {
                    match Manifest::parse(&with(|v| put(v, s))) {
                        Err(ManifestError::Invalid(e)) => assert!(e.starts_with(field), "{field} {s:?}: {e}"),
                        r => panic!("{field} {s:?}: {r:?}"),
                    }
                }
                for s in ok {
                    Manifest::parse(&with(|v| put(v, s))).unwrap();
                }
            }
        }
        let long = |n: usize| format!("/{}", "a".repeat(n - 1));
        check(
            &[("menu[0].href", |v, s| v["menu"][0]["href"] = json!(s)), ("ui.routes[0]", |v, s| v["ui"]["routes"][0] = json!(s))],
            &["", "a/b", "//evil.example/x", "/\\evil.example", "/a\\b", "/a b", "/я", "/a\nb", "/a\u{202e}b", &long(257)],
            &["/", "/a", "/a/b?c=%20&d#e", &long(256)],
        );
        check(
            &[("menu[0].id", |v, s| v["menu"][0]["id"] = json!(s)), ("menu[0].section.id", |v, s| v["menu"][0]["section"] = json!({"id": s, "label": {"ru": "В", "en": "V"}, "icon": "globe"}))],
            &["", "a b", "a/b", "я", "a\nb", "a\u{202e}b", &"a".repeat(65)],
            &["srv-wireguard", "A.b_1", &"a".repeat(64)],
        );
    }

    type Put = fn(&mut Value, &str);
    const ADDRESSES: [(&str, Put); 2] = [("menu[0].href", |v, s| v["menu"][0]["href"] = json!(s)), ("ui.routes[0]", |v, s| v["ui"]["routes"][0] = json!(s))];

    fn refused(src: Vec<u8>, field: &str) {
        match Manifest::parse(&src) {
            Err(ManifestError::Invalid(e)) => assert!(e.starts_with(field), "{field}: {e}"),
            r => panic!("{field}: {r:?}"),
        }
    }

    // B26. Мутации: `starts_with` без границы сегмента; без `plain_path`; без правила → красный.
    #[test]
    fn manifest_third_party_routes_under_x() {
        for (field, put) in ADDRESSES {
            for ok in ["/x/x-foo", "/x/x-foo/", "/x/x-foo/a/b"] {
                Manifest::parse(&third(|v| put(v, ok))).unwrap();
            }
            for bad in ["/x/x-foobar", "/x/other", "/x", "/settings", "/x/x-foo/../x-bar", "/x/x-foo/%2e%2e/a", "/x/x-foo?a=1"] {
                refused(third(|v| put(v, bad)), field);
            }
        }
    }

    // B26. Мутации: без правила; `starts_with` без границы сегмента; путь вместе с запросом → красный.
    #[test]
    fn manifest_catalog_routes_not_reserved() {
        for (field, put) in ADDRESSES {
            for bad in ["/x", "/x/a", "/_x/a", "/_app", "/_app/a", "/api", "/api/m/ingress", "/api?a", "/mcp", "/mcp/a", "/.well-known", "/.well-known/x"] {
                refused(with(|v| put(v, bad)), field);
            }
            for ok in ["/xray", "/x-a", "/apis", "/_apps", "/a/api", "/mcpx"] {
                Manifest::parse(&with(|v| put(v, ok))).unwrap();
            }
        }
        // Записи, которые браузер или маршрутизатор панели свернёт в занятое начало.
        for (field, put) in ADDRESSES {
            for bad in ["/a/../x/x-foo", "/./_app/a", "/%78/x-foo"] {
                refused(with(|v| put(v, bad)), field);
            }
        }
        // Манифесты модулей из дерева правилу отвечают.
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let all: Vec<_> = std::fs::read_dir(crates).unwrap().filter_map(|d| std::fs::read(d.unwrap().path().join("manifest.json")).ok()).collect();
        assert!(all.len() >= 6, "{}", all.len());
        for src in all {
            Manifest::parse(&stamp(&src, "3.1.0").unwrap()).unwrap();
        }
    }

    // Q11: чужой контракт узнаётся и там, где строгий разбор отказывает. Мутации: без сверки имени →
    // модуль каталога «чужой»; без сверки номера → свой контракт «чужой»; версия без проверки → `../x`
    // — красный.
    #[test]
    fn manifest_foreign_contract_read_loosely() {
        let new = |c: Value, v: Value| {
            third(|m| {
                m["contract"] = c;
                m["version"] = v;
                m["colour"] = json!("red");
                m["bin"] = json!(["a", "b"]);
            })
        };
        let src = new(json!(2), json!("2.0"));
        assert!(Manifest::parse(&src).is_err());
        let f = |version: Option<&str>| Some(Foreign { name: "x-foo".parse().unwrap(), version: version.map(str::to_owned) });
        assert_eq!(Foreign::read(&src), f(Some("2.0")));
        for v in [json!(null), json!(2), json!({"major": 2}), json!("../x"), json!("a\nb")] {
            assert_eq!(Foreign::read(&new(json!(2), v.clone())), f(None), "{v}");
        }
        assert_eq!(Foreign::read(&third(|v| v["contract"] = json!(0))), f(Some("0.4.1")));
        for c in [json!(1), json!("2"), json!(null), json!(-1)] {
            assert_eq!(Foreign::read(&new(c.clone(), json!("2.0"))), None, "{c}");
        }
        assert_eq!(Foreign::read(&with(|v| v["contract"] = json!(2))), None);
        assert_eq!(Foreign::read(b"{"), None);
        // Свой контракт — незнакомое поле по-прежнему отказ с его именем.
        assert!(matches!(Manifest::parse(&third(|v| v["colour"] = json!("red"))), Err(ManifestError::Json(e)) if e.contains("colour")));
    }

    // Q11: версия стороннего — его. Мутации: подставить версию выпуска; не требовать своей; не
    // отказывать модулю каталога → красный.
    #[test]
    fn stamp_third_party_keeps_own_version() {
        let m = Manifest::parse(&stamp(&third(|_| {}), "3.1.0").unwrap()).unwrap();
        assert_eq!((m.name.as_str(), m.version.as_str()), ("x-foo", "0.4.1"));
        let src = third(|v| drop(v.as_object_mut().unwrap().remove("version")));
        assert!(matches!(stamp(&src, "3.1.0"), Err(ManifestError::Invalid(e)) if e.starts_with("version") && e.contains("сторонн")));
        assert!(matches!(stamp(INGRESS.as_bytes(), "3.1.0"), Err(ManifestError::Invalid(e)) if e.contains("дописывает упаковка")));
    }

    // Q11. Мутации: версия у всех; номер контракта у всех → красный.
    #[test]
    fn manifest_compatible_by_version_or_contract() {
        let own = Manifest::parse(INGRESS.as_bytes()).unwrap();
        assert!(own.compatible("3.1.0") && !own.compatible("3.1.1"));
        let x = |c: u32| Manifest::parse(&third(|v| v["contract"] = json!(c))).unwrap();
        assert!(x(crate::CONTRACT).compatible("3.1.0"));
        for bad in [crate::CONTRACT + 1, crate::CONTRACT - 1] {
            assert!(!x(bad).compatible("0.4.1"), "{bad}");
        }
    }

    // Мутация на каждое правило: снять проверку → свой случай красный (случаи независимы:
    // каждый ломает ровно одно правило).
    #[test]
    fn manifest_rules_reject() {
        type Case = (&'static str, fn(&mut Value));
        let cases: [Case; 19] = [
            ("other.list", |v| v["resources"][1] = json!("other.list")),
            ("other.s", |v| v["streams"][0] = json!("other.s")),
            (r"ingress.a\nb", |v| v["resources"][1] = json!("ingress.a\nb")),
            (r"ingress.a\rb", |v| v["streams"][0] = json!("ingress.a\rb")),
            ("ingress.ключ", |v| v["streams"][0] = json!("ingress.ключ")),
            ("../bin", |v| v["bin"] = json!("../bin")),
            ("/opt/bin/x", |v| v["bin"] = json!("/opt/bin/x")),
            ("bin/../../x", |v| v["executors"][0]["path"] = json!("bin/../../x")),
            ("/api/m/firc/x", |v| v["public"] = json!(["/api/m/firc/x"])),
            ("servers/wg", |v| v["menu"][0]["href"] = json!("servers/wg")),
            ("srv", |v| v["ui"]["routes"][0] = json!("srv")),
            ("ingress", |v| v["requires"]["modules"] = json!(["firc", "ingress"])),
            ("exclusive.group", |v| v["exclusive"] = json!({"group": ""})),
            ("Routing", |v| v["exclusive"] = json!({"group": "Routing"})),
            ("tmp/x.lock", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "tmp/x.lock", "title": "X"}]})),
            ("/tmp/../x.lock", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/../x.lock", "title": "X"}]})),
            ("exclusive.locks[0].path", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/", "title": "X"}]})),
            ("exclusive.locks[0].title", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/x.lock", "title": ""}]})),
            ("exclusive.locks[1].path", |v| v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/x.lock", "title": "X"}, {"path": "/tmp//x.lock", "title": "Y"}]})),
        ];
        for (bad, f) in cases {
            match Manifest::parse(&with(f)) {
                Err(ManifestError::Invalid(e)) => assert!(e.contains(bad), "{bad}: {e}"),
                r => panic!("{bad}: {r:?}"),
            }
        }
        // Законные формы тех же полей проходят.
        let ok = with(|v| {
            v["public"] = json!(["/api/m/ingress/sub"]);
            v["requires"]["modules"] = json!(["firc"]);
            v["streams"] = json!(["ingress.Peer_1-x.y"]);
            v["executors"][0]["path"] = json!("./bin/x..y");
            v["exclusive"] = json!({"group": "routing", "locks": [{"path": "/tmp/firc/fircd.lock", "title": "FIRC"}]});
        });
        let x = Manifest::parse(&ok).unwrap().exclusive.unwrap();
        assert_eq!((x.group.as_str(), x.locks[0].title.as_str()), ("routing", "FIRC"));
        let m = Manifest::parse(&with(|v| v["exclusive"] = json!({"group": "routing"}))).unwrap();
        assert!(m.exclusive.unwrap().locks.is_empty());
        // Закрытый список прав.
        let src = with(|v| v["capabilities"][0] = json!("ndms.admin"));
        assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("ndms.admin")));
        // `tunnels.write` — в списке (задача 8а); `tunnels.delete` — нет.
        let m = Manifest::parse(&with(|v| v["capabilities"][0] = json!("tunnels.write"))).unwrap();
        assert_eq!(m.capabilities[0], Capability::TunnelsWrite);
        assert_eq!(Capability::TunnelsWrite.as_str(), "tunnels.write");
        let src = with(|v| v["capabilities"][0] = json!("tunnels.delete"));
        assert!(matches!(Manifest::parse(&src), Err(ManifestError::Json(e)) if e.contains("tunnels.delete")));
    }
}
