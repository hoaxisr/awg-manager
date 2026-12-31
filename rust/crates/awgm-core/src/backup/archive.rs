//! Архив настроек, версия 1. У типов архива нет `Debug`: внутри ключи.

use std::collections::BTreeMap;

use awgm_proto::backup::version_ok;
use awgm_proto::error::ErrorBody as Reason;
use awgm_proto::manifest::L10n;
use awgm_proto::name::ModuleName;
use base64ct::{Base64, Encoding};
use serde::de::{DeserializeOwned, Error};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::data::{CORE_SCHEMA, CoreBackup};

/// Файл данных компонента: корень — объект.
pub type Data = Map<String, Value>;

/// Предел архива (Q7).
pub const ARCHIVE_MAX: usize = 4 << 20;
const ARCHIVE_VERSION: u32 = 1;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Archive {
    #[serde(rename = "type")]
    kind: Kind,
    version: u32,
    /// Секунды Unix.
    pub exported_at: u64,
    pub core_version: String,
    pub core: CoreBackup,
    pub modules: BTreeMap<ModuleName, ModulePart>,
    /// Компоненты, не вошедшие целиком.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Kind {
    #[serde(rename = "awgm-backup")]
    Backup,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ModulePart {
    pub version: String,
    pub schema: u32,
    pub title: L10n,
    /// Файл данных модуля; нет — файла не было. Ядро его не разбирает.
    // ponytail: порядок ключей меняется, модуль читает по именам; понадобятся байты как есть — `RawValue`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Data>,
    /// Внешние файлы; нет — у модуля их нет или они не вошли (`files_skipped`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<FileEntry>>,
    /// Версия файлов, как её назвал `backup-scope`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "files_version")]
    pub files_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_skipped: Option<Reason>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "FileRaw", into = "FileRaw")]
pub enum FileEntry {
    /// В архиве `data` — base64, `mode` — только права.
    Data { path: String, mode: u32, data: Vec<u8> },
    /// Файла не было: восстановление его удаляет.
    Absent { path: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRaw {
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    absent: bool,
}

fn files_version<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Option::<String>::deserialize(d)?;
    if v.as_deref().is_none_or(version_ok) { Ok(v) } else { Err(D::Error::custom("версия файлов — до 64 печатных ASCII")) }
}

impl TryFrom<FileRaw> for FileEntry {
    type Error = &'static str;

    fn try_from(f: FileRaw) -> Result<FileEntry, &'static str> {
        match f {
            FileRaw { path, mode: Some(mode), data: Some(data), absent: false } if mode <= 0o777 => {
                let data = Base64::decode_vec(&data).map_err(|_| "запись файла: data — не base64")?;
                Ok(FileEntry::Data { path, mode, data })
            }
            FileRaw { path, mode: None, data: None, absent: true } => Ok(FileEntry::Absent { path }),
            _ => Err("запись файла: либо mode (права) и data, либо absent"),
        }
    }
}

impl From<FileEntry> for FileRaw {
    fn from(f: FileEntry) -> FileRaw {
        match f {
            FileEntry::Data { path, mode, data } => FileRaw { path, mode: Some(mode), data: Some(Base64::encode_string(&data)), absent: false },
            FileEntry::Absent { path } => FileRaw { path, mode: None, data: None, absent: true },
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skipped {
    pub module: ModuleName,
    pub reason: Reason,
}

impl Archive {
    pub fn new(exported_at: u64, core: CoreBackup) -> Archive {
        let core_version = crate::VERSION.to_owned();
        Archive { kind: Kind::Backup, version: ARCHIVE_VERSION, exported_at, core_version, core, modules: BTreeMap::new(), skipped: Vec::new() }
    }
}

/// Разбор архива (B12); отказ — готовым текстом. Версии смотрятся раньше строгого разбора: у нового архива свои
/// поля, и отказ должен назвать причину, а не поле.
pub fn parse(bytes: &[u8]) -> Result<Archive, String> {
    #[derive(Deserialize)]
    struct Head {
        #[serde(rename = "type")]
        _kind: Kind,
        version: u32,
    }
    #[derive(Deserialize)]
    struct Core {
        core: Schema,
    }
    #[derive(Deserialize)]
    struct Schema {
        schema: u32,
    }
    const NEWER: &str = "копия из более новой версии AWG Manager";
    let head: Head = serde_json::from_slice(bytes).map_err(|e| if e.is_data() { "это не резервная копия AWG Manager".to_owned() } else { refusal(&e) })?;
    if head.version > ARCHIVE_VERSION {
        return Err(NEWER.to_owned());
    }
    match strict::<Core>(bytes)?.core.schema {
        s if s > CORE_SCHEMA => Err(NEWER.to_owned()),
        s if s < CORE_SCHEMA => Err("копия из версии, которую это ядро не читает".to_owned()),
        _ => strict(bytes),
    }
}

fn strict<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|e| refusal(&e))
}

/// Место и имя незнакомого поля. Прочий текст serde повторяет значения, а в архиве ключи (B7).
fn refusal(e: &serde_json::Error) -> String {
    let text = e.to_string();
    let field = text.strip_prefix("unknown field `").and_then(|t| t.split('`').next());
    let field = field.map(|f| format!(", незнакомое поле «{}»", f.chars().take(64).collect::<String>())).unwrap_or_default();
    format!("копия не читается: {}{field}", place(e))
}

/// Место отказа: больше от него наружу ничего не идёт.
pub(super) fn place(e: &serde_json::Error) -> String {
    format!("строка {}, столбец {}", e.line(), e.column())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::record::TunnelBackup;
    use serde_json::json;

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const MARK: &str = "S3CRET-MARK";

    /// Не компилируется, если у типа появится `Debug`: реализаций `NoDebug` станет две.
    const _: () = {
        trait NoDebug<A> {
            const OK: bool = true;
        }
        struct Printed;
        impl<T: ?Sized> NoDebug<()> for T {}
        impl<T: ?Sized + std::fmt::Debug> NoDebug<Printed> for T {}
        let _ = <Archive as NoDebug<_>>::OK;
        let _ = <ModulePart as NoDebug<_>>::OK;
        let _ = <FileEntry as NoDebug<_>>::OK;
        let _ = <CoreBackup as NoDebug<_>>::OK;
        let _ = <TunnelBackup as NoDebug<_>>::OK;
    };

    fn full() -> Value {
        let awg = json!({"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0, "h1": "", "h2": "", "h3": "", "h4": ""});
        let tunnel = json!({
            "name": "a", "enabled": true, "backend": "kernel", "defaultRoute": false, "wan": "auto",
            "interface": {"privateKey": KEY, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [], "awg": awg},
            "peer": {"publicKey": KEY, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}, "createdAt": 1,
        });
        let files = json!([{"path": "/opt/etc/a", "mode": 384, "data": "QQ=="}, {"path": "/opt/etc/b", "absent": true}]);
        let title = json!({"ru": "М", "en": "M"});
        json!({
            "type": "awgm-backup", "version": 1, "exportedAt": 1798723800, "coreVersion": "3.0.0~beta3",
            "core": {
                "schema": 1, "tunnels": {"t-aaaaaa": tunnel}, "exclusive": {"routing": "shoes"},
                "settings": {"auth": {"sessionTtlHours": 24}, "checks": {"url": "http://a/"}},
            },
            "modules": {
                "shoes": {"version": "3.0.0", "schema": 3, "title": title, "data": {"schema": 3, "своё": 1}, "files": files, "filesVersion": "1.0.0-2"},
                "firc": {"version": "3.0.0", "schema": 1, "title": title, "filesSkipped": {"code": "lock_busy", "message": "занят"}},
            },
            "skipped": [{"module": "x-telegram", "reason": {"code": "not_ready", "message": "причина"}}],
        })
    }

    fn refused(v: &Value) -> String {
        parse(serde_json::to_string_pretty(v).unwrap().as_bytes()).err().expect("принят")
    }

    // Мутация: снять `rename_all` с любого типа → красный.
    #[test]
    fn archive_roundtrip() {
        let v = full();
        let a = parse(v.to_string().as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(serde_json::to_value(&a).unwrap(), v);
    }

    #[test]
    fn archive_versions_refused() {
        // Разборщик читает только схему 1. Новая: добавь шаги подъёма в `parse`.
        assert_eq!(CORE_SCHEMA, 1, "новая схема core.json: добавь шаги подъёма в backup::archive::parse");
        const NOT_OURS: &str = "это не резервная копия AWG Manager";
        const NEWER: &str = "копия из более новой версии AWG Manager";
        // Незнакомое поле новой версии отказа не подменяет. Мутация: строгий разбор первым → красный.
        for (at, value, want) in [
            ("/type", json!("другое"), NOT_OURS),
            ("/type", json!(MARK), NOT_OURS),
            ("/version", json!(2), NEWER),
            ("/core/schema", json!(2), NEWER),
            ("/core/schema", json!(0), "копия из версии, которую это ядро не читает"),
        ] {
            let mut v = full();
            v["новое"] = json!(1);
            *v.pointer_mut(at).unwrap() = value;
            assert_eq!(refused(&v), want, "{at}");
        }
        assert_eq!(refused(&json!([])), NOT_OURS);
        assert_eq!(parse(b"{\n  \"type\": ").err().unwrap(), "копия не читается: строка 2, столбец 10");
        assert_eq!(parse(b"").err().unwrap(), "копия не читается: строка 1, столбец 0");
    }

    // B12. Мутация: снять `deny_unknown_fields` с любого уровня → красный на нём.
    #[test]
    fn archive_unknown_field_refused_at_every_level() {
        for at in [
            "", "/core", "/core/tunnels/t-aaaaaa", "/core/tunnels/t-aaaaaa/interface", "/core/tunnels/t-aaaaaa/interface/awg",
            "/core/tunnels/t-aaaaaa/peer", "/core/settings", "/core/settings/auth", "/core/settings/checks", "/modules/shoes",
            "/modules/shoes/title", "/modules/shoes/files/0", "/modules/shoes/files/1", "/skipped/0",
        ] {
            let mut v = full();
            v.pointer_mut(at).unwrap()["bogusField"] = json!(MARK);
            let e = refused(&v);
            assert!(e.contains("«bogusField»") && e.contains("строка") && !e.contains(MARK), "{at}: {e}");
        }
        // Файл данных модуля — его дело. Мутация: типизировать `data` → красный.
        let mut v = full();
        v["modules"]["shoes"]["data"] = json!({"любое": [1, {"поле": null}]});
        assert!(parse(v.to_string().as_bytes()).is_ok());
    }

    // B7: значения в отказ не попадают. Мутация: `refusal` отдаёт `e.to_string()` → красный.
    #[test]
    fn archive_refusal_hides_values() {
        for (at, value) in [
            ("/core/tunnels/t-aaaaaa/interface/mtu", json!(MARK)),
            ("/core/tunnels/t-aaaaaa/interface/privateKey", json!(31337)),
            ("/core/tunnels/t-aaaaaa/interface/dns", json!([MARK])),
            ("/core/tunnels/t-aaaaaa/backend", json!(MARK)),
            ("/core/tunnels/t-aaaaaa/wan", json!(MARK)),
            ("/core/settings/auth/sessionTtlHours", json!(31337)),
            ("/core/exclusive/routing", json!("S3CRET MARK")),
            ("/modules/shoes/files/0/mode", json!(MARK)),
            ("/modules/shoes/files/0", json!({"path": MARK})),
            // Мутации: `data` не разбирать здесь; снять предел прав; не смотреть версию → принят, красный.
            ("/modules/shoes/files/0/data", json!(MARK)),
            ("/modules/shoes/files/0/mode", json!(0o1000)),
            ("/modules/shoes/filesVersion", json!("S3CRET\n")),
            // Мутация: `data` — `Value` → принят, красный.
            ("/modules/shoes/data", json!(MARK)),
        ] {
            let mut v = full();
            *v.pointer_mut(at).unwrap() = value;
            let e = refused(&v);
            assert!(e.starts_with("копия не читается: строка ") && !["S3CRET", "31337"].iter().any(|m| e.contains(m)), "{at}: {e}");
        }
        // Длинное имя обрезается.
        let mut v = full();
        v["я".repeat(1000)] = json!(1);
        assert!(refused(&v).chars().count() < 160);
    }
}
