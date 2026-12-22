//! Протокол `awgm-fetch` (installer.md B7): запрос в stdin, ход — строками в stdout, итог —
//! кодом выхода.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Запрос `awgm-fetch`, одна JSON-строка в stdin. Ссылки в argv нет (в ней бывает строка
/// запроса).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Request {
    pub source: Source,
    /// Куда класть скачанный архив; после распаковки он удаляется.
    pub archive: PathBuf,
    /// Куда распаковывать; создаёт `awgm-fetch`, готовый каталог либо нет совсем.
    pub dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Предел размера архива, байт.
    pub max_archive: u64,
    /// Предел суммы распакованных файлов, байт.
    pub max_unpacked: u64,
}

/// `{"url":…}` или `{"file":…}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
pub enum Source {
    Url(String),
    File(PathBuf),
}

/// Строка хода в stdout, по одной на событие.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Download { done: u64, total: u64 },
    Verify,
    Unpack { done: u64, total: u64 },
    Done { sha256: String, archive: u64, unpacked: u64 },
}

impl fmt::Display for Progress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Progress::Download { done, total } => write!(f, "download {done} {total}"),
            Progress::Verify => f.write_str("verify"),
            Progress::Unpack { done, total } => write!(f, "unpack {done} {total}"),
            Progress::Done { sha256, archive, unpacked } => write!(f, "done {sha256} {archive} {unpacked}"),
        }
    }
}

impl FromStr for Progress {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("строка хода {s:?}: не download/verify/unpack/done");
        let num = |t: &str| t.parse::<u64>().map_err(|_| bad());
        let parts: Vec<&str> = s.split(' ').collect();
        match parts[..] {
            ["download", d, t] => Ok(Progress::Download { done: num(d)?, total: num(t)? }),
            ["verify"] => Ok(Progress::Verify),
            ["unpack", d, t] => Ok(Progress::Unpack { done: num(d)?, total: num(t)? }),
            ["done", h, a, u] if !h.is_empty() && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) => {
                Ok(Progress::Done { sha256: h.to_owned(), archive: num(a)?, unpacked: num(u)? })
            }
            _ => Err(bad()),
        }
    }
}

/// Коды выхода `awgm-fetch`; 1 — всё прочее.
pub mod exit {
    pub const OK: u8 = 0;
    pub const USAGE: u8 = 2;
    pub const DOWNLOAD: u8 = 10;
    pub const HASH: u8 = 11;
    pub const ARCHIVE: u8 = 12;
    pub const NO_SPACE: u8 = 13;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_roundtrip() {
        let h = "ab".repeat(32);
        for p in [
            Progress::Download { done: 10, total: 200 },
            Progress::Verify,
            Progress::Unpack { done: 5, total: 9 },
            Progress::Done { sha256: h.clone(), archive: 200, unpacked: 900 },
        ] {
            assert_eq!(p.to_string().parse::<Progress>(), Ok(p.clone()), "{p}");
        }
        assert_eq!(Progress::Download { done: 10, total: 200 }.to_string(), "download 10 200");
        assert_eq!(Progress::Done { sha256: h.clone(), archive: 200, unpacked: 900 }.to_string(), format!("done {h} 200 900"));
        for bad in ["download x 1", "done", "", "verify 1", "download 1", "unpack 1 2 3", "done zz 1 2", "nope"] {
            assert!(bad.parse::<Progress>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn request_json_shape() {
        let src = r#"{"source":{"url":"https://h/a"},"archive":"/a","dir":"/d","maxArchive":1,"maxUnpacked":2}"#;
        let r: Request = serde_json::from_str(src).unwrap();
        assert_eq!(r.source, Source::Url("https://h/a".into()));
        assert_eq!((r.archive, r.dir, r.sha256, r.size, r.max_archive, r.max_unpacked),
                   ("/a".into(), "/d".into(), None, None, 1, 2));
        let f = r#"{"source":{"file":"/x"},"archive":"/a","dir":"/d","sha256":"ab","size":5,"maxArchive":1,"maxUnpacked":2}"#;
        let r: Request = serde_json::from_str(f).unwrap();
        assert_eq!((r.source, r.sha256, r.size), (Source::File("/x".into()), Some("ab".into()), Some(5)));
        let extra = r#"{"source":{"url":"https://h/a"},"archive":"/a","dir":"/d","maxArchive":1,"maxUnpacked":2,"x":1}"#;
        assert!(serde_json::from_str::<Request>(extra).unwrap_err().to_string().contains("x"));
        // Туда и обратно: `None` в провод не идёт.
        let r: Request = serde_json::from_str(src).unwrap();
        assert_eq!(serde_json::to_string(&r).unwrap(), src);
    }

    #[test]
    fn exit_codes_are_contract() {
        assert_eq!([exit::OK, exit::USAGE, exit::DOWNLOAD, exit::HASH, exit::ARCHIVE, exit::NO_SPACE], [0, 2, 10, 11, 12, 13]);
    }
}
