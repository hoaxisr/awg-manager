//! Протокол `awgm-fetch` (installer.md B7): запрос в stdin, ход — строками в stdout, итог —
//! кодом выхода.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "client")]
pub mod file;
pub mod phobos;
#[cfg(feature = "client")]
mod route;
#[cfg(feature = "client")]
pub mod spawn;

/// Пределы и значения по умолчанию `awgm-fetch request` (MODULES.md §8).
pub const MAX_REQUEST_BODY: u64 = 1 << 20;
pub const DEFAULT_MAX_RESPONSE: u64 = 1 << 20;
pub const MAX_RESPONSE_LIMIT: u64 = 16 << 20;
pub const DEFAULT_TIMEOUT_SEC: u64 = 30;
pub const MAX_TIMEOUT_SEC: u64 = 300;
pub const MAX_REDIRECTS: u8 = 5;
/// Причина отказа с кодом [`exit::TLS`], когда сертификат «из будущего»: часы роутера не установлены.
pub const CERT_NOT_YET_VALID: &str = "сертификат ещё не действует";
/// Причина отказа с кодом [`exit::TLS`], когда сертификат — чужого узла: под именем отвечает не тот сервер.
pub const CERT_WRONG_HOST: &str = "сертификат не подходит к узлу";
/// Причина отказа с кодом [`exit::DOWNLOAD`], когда tls-соединение не состоялось, а сертификата не было.
pub const TLS_BROKEN: &str = "сбой tls-соединения";
/// Причина отказа с кодом [`exit::DOWNLOAD`], когда сервер ответил, но длиннее `max`.
pub const TOO_LARGE: &str = "ответ больше предела";
/// Предел ссылки на сторонний архив.
pub const URL_MAX: usize = 2048;

/// Ссылка на сторонний архив (installer.md Q10): `https://`, без имени и пароля. Только видимые
/// ASCII — её показывают перед подтверждением. `local` — разрешена ли `file:///` (П3).
pub fn url_ok(url: &str, local: bool) -> bool {
    let host = url.strip_prefix("https://").and_then(|r| r.split(['/', '?', '#']).next());
    let local = local && url.starts_with("file:///");
    url.len() <= URL_MAX && url.bytes().all(|b| b.is_ascii_graphic()) && (local || host.is_some_and(|h| !h.is_empty() && !h.contains('@')))
}

/// Токен HTTP: имя заголовка, метод.
pub fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Заголовок, который запросу не задать: им распоряжается сам `awgm-fetch`.
pub fn header_reserved(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    const OWN: [&str; 9] = [
        "host", "content-length", "transfer-encoding", "connection", "upgrade", "trailer", "te", "keep-alive", "expect",
    ];
    OWN.contains(&name.as_str()) || name.starts_with("proxy-")
}

/// Запрос `awgm-fetch request`, одна JSON-строка в stdin (MODULES.md §8).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirects: Option<u8>,
    /// Через какой интерфейс идти; `None` — как решит система.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// DNS-серверы для `interface`; без них имя разрешает система. Без `interface` не задаётся.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<Vec<String>>,
    /// IP, к которому подключаться вместо разрешения домена из `url`; SNI, `Host` и сертификат — по домену.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Порт входа SOCKS5 на 127.0.0.1, через который идти; без `address` домен передаётся входу.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socks_port: Option<u16>,
}

// Секреты (ссылка, заголовки, тело) не должны попадать в Debug.
impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &"..")
            .field("headers_len", &self.headers.len())
            .field("body_len", &self.body.len())
            .field("max", &self.max)
            .field("timeout_sec", &self.timeout_sec)
            .field("redirects", &self.redirects)
            .field("interface", &self.interface)
            .field("dns", &self.dns)
            .field("address", &self.address)
            .field("socks_port", &self.socks_port)
            .finish()
    }
}

/// Первая строка stdout ответа `awgm-fetch request` (MODULES.md §8).
///
/// Повторные заголовки склеены через `", "`, `Set-Cookie` — через `"\n"`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpResponseHead {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
}

// В заголовках ответа бывает `Set-Cookie`.
impl fmt::Debug for HttpResponseHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponseHead")
            .field("status", &self.status)
            .field("headers_len", &self.headers.len())
            .finish()
    }
}

/// Запрос `awgm-fetch file`, одна JSON-строка в stdin (MODULES.md §8).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRequest {
    pub url: String,
    /// Куда положить: появляется только целым.
    pub out: PathBuf,
    /// Предел размера, байт.
    pub max: u64,
    /// Задан — сверка и докачка с места обрыва.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<Vec<String>>,
}

// Ссылка и заголовки не должны попадать в Debug.
impl fmt::Debug for FileRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileRequest")
            .field("url", &"..")
            .field("out", &self.out)
            .field("max", &self.max)
            .field("sha256", &self.sha256)
            .field("size", &self.size)
            .field("headers_len", &self.headers.len())
            .field("interface", &self.interface)
            .field("dns", &self.dns)
            .finish()
    }
}

/// Запрос `awgm-fetch module`, одна JSON-строка в stdin. Ссылки в argv нет (в ней бывает строка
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
    /// Как у [`HttpRequest`]; для `source.file` не нужны.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<Vec<String>>,
}

/// `{"url":…}` или `{"file":…}`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
pub enum Source {
    Url(String),
    File(PathBuf),
}

// Своя печать: в ссылке бывает строка запроса с ключом, в журнал она не идёт.
impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Url(_) => f.write_str("Url(..)"),
            Source::File(p) => write!(f, "File({p:?})"),
        }
    }
}

/// SHA-256 в записи: ровно 64 символа `[0-9a-f]`.
pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Строка хода в stdout, по одной на событие.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Download { done: u64, total: u64 },
    Verify,
    /// `done` — распаковано байт, `total` — предел распакованного (`maxUnpacked`), не размер:
    /// истинного размера до конца потока нет. Промежуточные строки — только если в запросе задан
    /// `size`; итоговая — всегда, `N N`.
    Unpack { done: u64, total: u64 },
    /// Конец `module`.
    Done { sha256: String, archive: u64, unpacked: u64 },
    /// Конец `file`.
    Saved { sha256: String, size: u64 },
}

impl fmt::Display for Progress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Progress::Download { done, total } => write!(f, "download {done} {total}"),
            Progress::Verify => f.write_str("verify"),
            Progress::Unpack { done, total } => write!(f, "unpack {done} {total}"),
            Progress::Done { sha256, archive, unpacked } => write!(f, "done {sha256} {archive} {unpacked}"),
            Progress::Saved { sha256, size } => write!(f, "done {sha256} {size}"),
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
            ["done", h, a, u] if is_sha256(h) => {
                Ok(Progress::Done { sha256: h.to_owned(), archive: num(a)?, unpacked: num(u)? })
            }
            ["done", h, n] if is_sha256(h) => Ok(Progress::Saved { sha256: h.to_owned(), size: num(n)? }),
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
    pub const TLS: u8 = 14;
    // 15–17 — `phobos-package`.
    /// `request`: отказал вход SOCKS из `socksPort`, до узла дело не дошло.
    pub const SOCKS: u8 = 18;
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
            Progress::Saved { sha256: h.clone(), size: 200 },
        ] {
            assert_eq!(p.to_string().parse::<Progress>(), Ok(p.clone()), "{p}");
        }
        assert_eq!(Progress::Download { done: 10, total: 200 }.to_string(), "download 10 200");
        assert_eq!(Progress::Verify.to_string(), "verify");
        assert_eq!(Progress::Unpack { done: 5, total: 9 }.to_string(), "unpack 5 9");
        assert_eq!(Progress::Done { sha256: h.clone(), archive: 200, unpacked: 900 }.to_string(), format!("done {h} 200 900"));
        assert_eq!(Progress::Saved { sha256: h.clone(), size: 200 }.to_string(), format!("done {h} 200"));
        let upper = format!("done {} 1 2", "AB".repeat(32));
        for bad in ["download x 1", "done", "", "verify 1", "download 1", "unpack 1 2 3", "done zz 1 2", "done ab 1 2", "done ab 1", "nope", upper.as_str()] {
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
        assert!(serde_json::from_str::<Request>(extra).unwrap_err().to_string().contains("unknown field `x`"));
        // Строка запроса ссылки не попадает в Debug запроса.
        let q = r#"{"source":{"url":"https://h/a?key=secret"},"archive":"/a","dir":"/d","maxArchive":1,"maxUnpacked":2}"#;
        let dbg = format!("{:?}", serde_json::from_str::<Request>(q).unwrap());
        assert!(!dbg.contains("secret") && dbg.contains("Url(..)"), "{dbg}");
        // Туда и обратно: `None` в провод не идёт.
        let r: Request = serde_json::from_str(src).unwrap();
        assert_eq!(serde_json::to_string(&r).unwrap(), src);
    }

    #[test]
    fn exit_codes_are_contract() {
        assert_eq!(
            [exit::OK, exit::USAGE, exit::DOWNLOAD, exit::HASH, exit::ARCHIVE, exit::NO_SPACE, exit::TLS],
            [0, 2, 10, 11, 12, 13, 14]
        );
    }

    #[test]
    fn file_request_json_shape_and_redacted_debug() {
        let minimal = r#"{"url":"https://h/a?key=SECRET_URL","out":"/o","max":9}"#;
        let r: FileRequest = serde_json::from_str(minimal).unwrap();
        assert_eq!((r.sha256.as_ref(), r.size, r.headers.len(), r.interface.as_ref(), r.dns.as_ref()), (None, None, 0, None, None));
        assert_eq!(serde_json::to_string(&r).unwrap(), minimal);
        let full = r#"{"url":"https://h/a?key=SECRET_URL","out":"/o","max":9,"sha256":"ab","size":5,"headers":{"Authorization":"SECRET_HDR"},"interface":"opkgtun0","dns":["10.2.0.1"]}"#;
        let r: FileRequest = serde_json::from_str(full).unwrap();
        assert_eq!(serde_json::to_string(&r).unwrap(), full);
        let dbg = format!("{r:?}");
        assert!(!dbg.contains("SECRET") && !dbg.contains("Authorization") && dbg.contains("opkgtun0"), "{dbg}");
        for bad in [r#"{"url":"https://h/a","out":"/o","max":9,"x":1}"#, r#"{"url":"https://h/a","out":"/o"}"#] {
            assert!(serde_json::from_str::<FileRequest>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn http_request_json_shape_and_redacted_debug() {
        let minimal = r#"{"method":"GET","url":"https://h/a?key=SECRET_URL"}"#;
        let r: HttpRequest = serde_json::from_str(minimal).unwrap();
        assert_eq!(r.method, "GET");
        assert!(r.headers.is_empty() && r.body.is_empty());
        assert_eq!((r.max, r.timeout_sec, r.redirects, r.interface.as_deref(), r.dns.as_ref()), (None, None, None, None, None));
        assert_eq!(serde_json::to_string(&r).unwrap(), minimal);

        let full = r#"{"method":"POST","url":"https://h/a?t=SECRET_URL","headers":{"Authorization":"Bearer SECRET_HDR"},"body":"SECRET_BODY","max":2048,"timeoutSec":45,"redirects":0,"interface":"opkgtun0","dns":["10.2.0.1"],"address":"192.0.2.1","socksPort":1080}"#;
        let r: HttpRequest = serde_json::from_str(full).unwrap();
        assert_eq!((r.address.as_deref(), r.socks_port), (Some("192.0.2.1"), Some(1080)));
        assert_eq!(r.max, Some(2048));
        assert_eq!(r.timeout_sec, Some(45));
        assert_eq!(r.redirects, Some(0));
        assert_eq!(r.interface.as_deref(), Some("opkgtun0"));
        assert_eq!(r.dns.as_deref(), Some(&["10.2.0.1".to_owned()][..]));
        let dbg = format!("{r:?}");
        for secret in ["SECRET_URL", "SECRET_HDR", "SECRET_BODY", "Authorization"] {
            assert!(!dbg.contains(secret), "{dbg}");
        }

        // Неизвестное поле (в т.ч. отвергнутое rejectPrivateIps) отклоняется.
        let legacy = r#"{"method":"GET","url":"https://h/a","rejectPrivateIps":true}"#;
        assert!(serde_json::from_str::<HttpRequest>(legacy).unwrap_err().to_string().contains("unknown field `rejectPrivateIps`"));
        let extra = r#"{"method":"GET","url":"https://h/a","extra":1}"#;
        assert!(serde_json::from_str::<HttpRequest>(extra).unwrap_err().to_string().contains("unknown field `extra`"));

        let head = HttpResponseHead { status: 201, headers: BTreeMap::from([("x-a".into(), "1".into())]) };
        assert_eq!(serde_json::to_string(&head).unwrap(), r#"{"status":201,"headers":{"x-a":"1"}}"#);
        let head = HttpResponseHead { status: 200, headers: BTreeMap::from([("set-cookie".into(), "SECRET_COOKIE".into())]) };
        assert_eq!(format!("{head:?}"), "HttpResponseHead { status: 200, headers_len: 1 }");
    }
}
