//! Части резервной копии: разбор присланного. У типов частей нет `Debug`: внутри ключи.

use awgm_proto::backup::{NEWER, Unread, version_ok};
use awgm_proto::error::ErrorBody as Reason;
use awgm_proto::manifest::L10n;
use base64ct::{Base64, Encoding};
use serde::de::{DeserializeOwned, Error};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::data::{CORE_SCHEMA, CoreBackup};

/// Файл данных компонента: корень — объект.
pub type Data = Map<String, Value>;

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

/// Отказ взять часть в работу.
pub enum Unfit {
    /// Не та версия; текст готов.
    Version(&'static str),
    Unread(Unread),
}

impl From<Unread> for Unfit {
    fn from(e: Unread) -> Unfit {
        Unfit::Unread(e)
    }
}

/// Часть ядра (B12). Схема смотрится раньше строгого разбора: у новой копии свои поля, и отказ должен назвать причину,
/// а не поле.
pub fn core_part(bytes: &[u8]) -> Result<CoreBackup, Unfit> {
    #[derive(Deserialize)]
    struct Head {
        schema: u32,
    }
    match strict::<Head>(bytes)?.schema {
        s if s > CORE_SCHEMA => Err(Unfit::Version(NEWER)),
        s if s < CORE_SCHEMA => Err(Unfit::Version("копия из версии, которую это ядро не читает")),
        _ => Ok(strict(bytes)?),
    }
}

/// Часть компонента; годится ли она установленной версии, решает `modules::verdict`.
pub fn module_part(bytes: &[u8]) -> Result<ModulePart, Unfit> {
    Ok(strict(bytes)?)
}

fn strict<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Unread> {
    serde_json::from_slice(bytes).map_err(|e| Unread::from(&e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_proto::backup::Taken;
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
        let _ = <Taken<ModulePart> as NoDebug<_>>::OK;
        let _ = <ModulePart as NoDebug<_>>::OK;
        let _ = <FileEntry as NoDebug<_>>::OK;
        let _ = <CoreBackup as NoDebug<_>>::OK;
        let _ = <TunnelBackup as NoDebug<_>>::OK;
    };

    fn core() -> Value {
        let awg = json!({"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0, "h1": "", "h2": "", "h3": "", "h4": ""});
        let tunnel = json!({
            "name": "a", "enabled": true, "backend": "kernel", "defaultRoute": false, "wan": "auto",
            "interface": {"privateKey": KEY, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [], "awg": awg},
            "peer": {"publicKey": KEY, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}, "createdAt": 1,
        });
        json!({
            "schema": 1, "tunnels": {"t-aaaaaa": tunnel}, "exclusive": {"routing": "shoes"},
            "settings": {"auth": {"sessionTtlHours": 24}, "checks": {"url": "http://a/"}},
        })
    }

    fn module() -> Value {
        let files = json!([{"path": "/opt/etc/a", "mode": 384, "data": "QQ=="}, {"path": "/opt/etc/b", "absent": true}]);
        json!({"version": "3.0.0", "schema": 3, "title": {"ru": "М", "en": "M"}, "data": {"schema": 3, "своё": 1}, "files": files, "filesVersion": "1.0.0-2"})
    }

    /// Разбор `v` как части `core` или компонента; отказ — как его увидит человек.
    fn parse(of_core: bool, v: &Value) -> Result<Value, String> {
        let text = serde_json::to_string_pretty(v).unwrap();
        let done = if of_core { core_part(text.as_bytes()).map(serde_json::to_value) } else { module_part(text.as_bytes()).map(serde_json::to_value) };
        done.map(Result::unwrap).map_err(|e| match e {
            Unfit::Version(why) => why.to_owned(),
            Unfit::Unread(e) => e.to_string(),
        })
    }

    /// Образец с заменой по указателю.
    fn with(of_core: bool, at: &str, f: impl FnOnce(&mut Value)) -> Value {
        let mut v = if of_core { core() } else { module() };
        f(v.pointer_mut(at).unwrap());
        v
    }

    // Мутация: снять `rename_all` с любого типа → красный.
    #[test]
    fn parts_roundtrip() {
        assert_eq!(parse(true, &core()), Ok(core()));
        assert_eq!(parse(false, &module()), Ok(module()));
        let bare = json!({"version": "3.0.0", "schema": 1, "title": {"ru": "М", "en": "M"}, "filesSkipped": {"code": "lock_busy", "message": "занят"}});
        assert_eq!(parse(false, &bare), Ok(bare));
    }

    // Копия беты 4; конверт того же файла читает компонент. Мутация: переименовать или сделать обязательным любое поле
    // части → красный.
    #[test]
    fn beta4_parts_are_read() {
        let file: Value = serde_json::from_str(include_str!("../../../awgm-proto/testdata/backup_beta4.json")).unwrap();
        assert_eq!(parse(true, &file["core"]).as_ref(), Ok(&file["core"]));
        let modules = file["modules"].as_object().unwrap();
        assert_eq!(modules.len(), 2);
        for (name, part) in modules {
            assert_eq!(parse(false, part).as_ref(), Ok(part), "{name}");
        }
    }

    #[test]
    fn core_schemas_refused() {
        // Разборщик читает только схему 1. Новая: добавь шаги подъёма в `core_part`.
        assert_eq!(CORE_SCHEMA, 1, "новая схема core.json: добавь шаги подъёма в backup::archive::core_part");
        // Незнакомое поле новой версии отказа не подменяет. Мутация: строгий разбор первым → красный.
        for (schema, want) in [(2, "копия из более новой версии AWG Manager"), (0, "копия из версии, которую это ядро не читает")] {
            let v = with(true, "", |v| (v["schema"], v["новое"]) = (json!(schema), json!(1)));
            assert_eq!(parse(true, &v).unwrap_err(), want);
        }
        for (text, want) in [("{\n  \"schema\": ", "строка 2, столбец 12"), ("", "строка 1, столбец 0")] {
            let Err(Unfit::Unread(e)) = core_part(text.as_bytes()) else { panic!("{text}") };
            assert_eq!(e.to_string(), format!("копия не читается: {want}"));
        }
    }

    // B12. Мутация: снять `deny_unknown_fields` с любого уровня → красный на нём.
    #[test]
    fn unknown_field_refused_at_every_level() {
        let core = ["", "/tunnels/t-aaaaaa", "/tunnels/t-aaaaaa/interface", "/tunnels/t-aaaaaa/interface/awg", "/tunnels/t-aaaaaa/peer", "/settings", "/settings/auth", "/settings/checks"];
        let module = ["", "/title", "/files/0", "/files/1"];
        for (of_core, at) in core.map(|a| (true, a)).into_iter().chain(module.map(|a| (false, a))) {
            let e = parse(of_core, &with(of_core, at, |v| v["bogusField"] = json!(MARK))).unwrap_err();
            assert!(e.contains("«bogusField»") && e.contains("строка") && !e.contains(MARK), "{at}: {e}");
        }
        // Файл данных модуля — его дело. Мутация: типизировать `data` → красный.
        assert!(parse(false, &with(false, "/data", |v| *v = json!({"любое": [1, {"поле": null}]}))).is_ok());
    }

    // B7: значения в отказ не попадают. Мутация: `Unread` несёт `e.to_string()` → красный.
    #[test]
    fn refusal_hides_values() {
        for (of_core, at, value) in [
            (true, "/tunnels/t-aaaaaa/interface/mtu", json!(MARK)),
            (true, "/tunnels/t-aaaaaa/interface/privateKey", json!(31337)),
            (true, "/tunnels/t-aaaaaa/interface/dns", json!([MARK])),
            (true, "/tunnels/t-aaaaaa/backend", json!(MARK)),
            (true, "/tunnels/t-aaaaaa/wan", json!(MARK)),
            (true, "/settings/auth/sessionTtlHours", json!(31337)),
            (true, "/exclusive/routing", json!("S3CRET MARK")),
            (true, "/schema", json!(MARK)),
            (false, "/files/0/mode", json!(MARK)),
            (false, "/files/0", json!({"path": MARK})),
            // Мутации: `data` не разбирать здесь; снять предел прав; не смотреть версию → принят, красный.
            (false, "/files/0/data", json!(MARK)),
            (false, "/files/0/mode", json!(0o1000)),
            (false, "/filesVersion", json!("S3CRET\n")),
            // Мутация: `data` — `Value` → принят, красный.
            (false, "/data", json!(MARK)),
        ] {
            let e = parse(of_core, &with(of_core, at, |v| *v = value)).unwrap_err();
            assert!(e.starts_with("копия не читается: строка ") && !["S3CRET", "31337"].iter().any(|m| e.contains(m)), "{at}: {e}");
        }
    }
}
