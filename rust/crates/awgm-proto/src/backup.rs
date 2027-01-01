//! Резервная копия: внешние файлы модуля (MODULES.md §3 и §4) — поле `backup` манифеста и аргумент `backup-scope` — и
//! ручки права `backup` (§1).

mod parts;

pub use parts::{CorePlan, DELETES_CHANGED, NEWER, Named, PartReply, Place, Taken, Unread, deletes_from, deletes_query, over_limit, too_large};

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::name::ModuleName;

/// Аргумент бинаря: ядро спрашивает им, можно ли сейчас читать и писать файлы из `backup`.
pub const SCOPE_ARG: &str = "backup-scope";
/// Конец имени временного файла ядра рядом с настоящим; у своих файлов модуля такого имени не бывает.
pub const PART: &str = ".awgm-part";
/// Предел внешнего файла, байт.
pub const FILE_MAX: u32 = 1 << 20;
/// Предел всей копии, байт.
pub const ARCHIVE_MAX: usize = 4 << 20;

const FILES_MAX: usize = 16;
const DIRS_MAX: usize = 4;
const DIR_FILES_MAX: u32 = 128;
const PATH_MAX: usize = 256;
const NAME_MAX: usize = 128;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BackupDecl {
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dirs: Vec<BackupDir>,
    /// Файл, замок (`flock`) которого держит служба, пока работает с этими файлами.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<String>,
}

/// Каталог целиком, на один уровень.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BackupDir {
    pub path: String,
    pub max_files: u32,
    /// Предел одного файла.
    pub max_bytes: u32,
}

impl BackupDecl {
    /// Отказ называет поле и значение.
    pub(crate) fn check(&self) -> Result<(), String> {
        let (files, dirs) = (self.files.len(), self.dirs.len());
        if files + dirs == 0 || files > FILES_MAX || dirs > DIRS_MAX {
            return Err(format!("backup: files — до {FILES_MAX}, dirs — до {DIRS_MAX}, и хотя бы один путь"));
        }
        let files = self.files.iter().enumerate().map(|(i, p)| (format!("backup.files[{i}]"), p));
        let dirs = self.dirs.iter().enumerate().map(|(i, d)| (format!("backup.dirs[{i}].path"), &d.path));
        let all: Vec<_> = files.chain(dirs).collect();
        for (i, (field, p)) in all.iter().enumerate() {
            if !path_ok(p, &["/opt/"]) || p.ends_with(PART) {
                return Err(format!("{field} = {p:?}: путь — под /opt/, до {PATH_MAX} символов, без .., ., //, / на конце и управляющих, не {PART}"));
            }
            // И повтор: путь лежит в самом себе.
            if let Some((_, o)) = all[..i].iter().find(|(_, o)| Path::new(p).starts_with(o) || Path::new(o).starts_with(p)) {
                return Err(format!("{field} = {p:?}: повторяет {o:?} или один лежит в другом"));
            }
        }
        for (i, d) in self.dirs.iter().enumerate() {
            if !(1..=DIR_FILES_MAX).contains(&d.max_files) || !(1..=FILE_MAX).contains(&d.max_bytes) {
                return Err(format!("backup.dirs[{i}]: maxFiles — 1…{DIR_FILES_MAX}, maxBytes — 1…{FILE_MAX}"));
            }
        }
        match &self.lock {
            Some(l) if !path_ok(l, &["/tmp/", "/var/run/"]) => {
                Err(format!("backup.lock = {l:?}: путь — под /tmp/ или /var/run/, до {PATH_MAX} символов, без .., ., //, / на конце и управляющих"))
            }
            _ => Ok(()),
        }
    }
}

/// Записан ровно так, как его поймёт система: сборка пути из частей даёт ту же строку.
fn path_ok(p: &str, roots: &[&str]) -> bool {
    let plain = Path::new(p).components().skip(1).all(|c| matches!(c, Component::Normal(_)));
    let same = Path::new(p).components().collect::<std::path::PathBuf>().as_os_str() == p;
    roots.iter().any(|r| p.len() > r.len() && p.starts_with(r)) && plain && same && p.chars().count() <= PATH_MAX && !p.contains(char::is_control)
}

/// Имя файла в каталоге из `dirs`.
pub fn name_ok(n: &str) -> bool {
    (1..=NAME_MAX).contains(&n.len()) && n != "." && n != ".." && !n.contains(|c: char| c == '/' || c.is_control()) && !n.ends_with(PART)
}

/// «Версия файлов», которую печатает `backup-scope`.
pub fn version_ok(v: &str) -> bool {
    (1..=64).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

/// Операция, которой занимают слот ядра.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupKind {
    Backup,
    Restore,
}

impl BackupKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BackupKind::Backup => "backup",
            BackupKind::Restore => "restore",
        }
    }
}

/// Тело `POST /backup/slot`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Hold {
    pub kind: BackupKind,
}

/// Ответ `POST /backup/slot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    /// Установленные компоненты без вызвавшего; пока слот занят, список не меняется.
    pub modules: Vec<ModuleName>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn decl(v: Value) -> Result<BackupDecl, String> {
        let d: BackupDecl = serde_json::from_value(v).map_err(|e| e.to_string())?;
        d.check().map(|()| d)
    }

    fn dir(path: &str) -> Value {
        json!({"path": path, "maxFiles": 128, "maxBytes": 1 << 20})
    }

    #[test]
    fn backup_accepts_files_dirs_and_lock() {
        let v = json!({"files": ["/opt/etc/a/a.conf", "/opt/etc/a/b"], "dirs": [dir("/opt/etc/a/d"), dir("/opt/etc/a/dd")], "lock": "/tmp/a/a.lock"});
        assert_eq!(serde_json::to_value(decl(v.clone()).unwrap()).unwrap(), v);
        // Одни каталоги; предел длины — в символах.
        let long = format!("/opt/{}", "я".repeat(PATH_MAX - 5));
        for v in [json!({"dirs": [dir("/opt/d")]}), json!({"files": [long]}), json!({"files": ["/opt/a"], "lock": "/var/run/a"})] {
            assert!(decl(v.clone()).is_ok(), "{v}");
        }
    }

    // Мутации: снять проверку начала; принять `..`; сравнивать без `same`; снять любой предел → красный.
    #[test]
    fn backup_refuses_bad_paths() {
        for p in ["opt/a", "/etc/x", "/opt", "/opt/", "/opt/../etc/x", "/opt/a//b", "/opt/a/.", "/opt/./a", "/opt/dir/", "/opt/a\nb", "/opt/a.awgm-part", "/optx/a"] {
            assert!(decl(json!({"files": [p]})).unwrap_err().contains("backup.files[0]"), "{p:?}");
            assert!(decl(json!({"dirs": [dir(p)]})).unwrap_err().contains("backup.dirs[0].path"), "{p:?}");
        }
        for l in ["/opt/a", "tmp/a", "/tmp/", "/tmp/../opt/a", "/var/run//a"] {
            assert!(decl(json!({"files": ["/opt/a"], "lock": l})).unwrap_err().contains("backup.lock"), "{l:?}");
        }
        let many = |n: usize| (0..n).map(|i| format!("/opt/{i}")).collect::<Vec<_>>();
        let dirs = |n: usize| many(n).iter().map(|p| dir(p)).collect::<Vec<_>>();
        assert!(decl(json!({"files": many(FILES_MAX)})).is_ok() && decl(json!({"dirs": dirs(DIRS_MAX)})).is_ok());
        for v in [json!({}), json!({"files": []}), json!({"files": many(FILES_MAX + 1)}), json!({"dirs": dirs(DIRS_MAX + 1)}), json!({"files": [format!("/opt/{}", "a".repeat(PATH_MAX - 4))]})] {
            assert!(decl(v.clone()).is_err(), "{v}");
        }
        for (k, n) in [("maxFiles", 0), ("maxFiles", 129), ("maxBytes", 0), ("maxBytes", (1 << 20) + 1)] {
            let mut d = dir("/opt/d");
            d[k] = json!(n);
            assert!(decl(json!({"dirs": [d]})).unwrap_err().contains("backup.dirs[0]"), "{k} = {n}");
        }
        let mut odd = dir("/opt/d");
        odd["deep"] = json!(true);
        assert!(decl(json!({"dirs": [odd]})).is_err() && decl(json!({"files": ["/opt/a"], "x": 1})).is_err());
    }

    // Мутация: сравнивать пути только на равенство или в одну сторону → красный.
    #[test]
    fn backup_refuses_nested_and_repeated_paths() {
        for v in [
            json!({"files": ["/opt/a", "/opt/a"]}),
            json!({"files": ["/opt/d/a"], "dirs": [dir("/opt/d")]}),
            json!({"files": ["/opt/d"], "dirs": [dir("/opt/d")]}),
            json!({"files": ["/opt/d"], "dirs": [dir("/opt/d/e")]}),
            json!({"dirs": [dir("/opt/d/e"), dir("/opt/d")]}),
            json!({"dirs": [dir("/opt/d"), dir("/opt/d/e")]}),
        ] {
            assert!(decl(v.clone()).unwrap_err().contains("один лежит в другом"), "{v}");
        }
    }

    // Мутация: снять любое из условий → красный.
    #[test]
    fn file_names_and_versions() {
        for (n, ok) in [(".order", true), ("я", true), ("", false), (".", false), ("..", false), ("a/b", false), ("a\u{7f}", false), ("a.awgm-part", false)] {
            assert_eq!(name_ok(n), ok, "{n:?}");
        }
        assert!(name_ok(&"a".repeat(NAME_MAX)) && !name_ok(&"я".repeat(NAME_MAX / 2 + 1)));
        for (v, ok) in [("1.0.0-1", true), ("a b", true), ("", false), ("1\t", false), ("ю", false)] {
            assert_eq!(version_ok(v), ok, "{v:?}");
        }
        assert!(version_ok(&"1".repeat(64)) && !version_ok(&"1".repeat(65)));
    }
}
