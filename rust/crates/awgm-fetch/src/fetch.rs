use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use crate::request::{RequestError, classify_tls_error};

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("invalid url")]
    InvalidUrl,
    #[error("only https:// is allowed")]
    Scheme,
    #[error("tls: {0}")]
    Tls(String),
    /// Сертификат узла не прошёл проверку: свой код выхода, текст — как у `Tls`.
    #[error("tls: {0}")]
    Cert(String),
    #[error("http status {0}")]
    Http(u16),
    #[error("timeout")]
    Timeout,
    #[error("body larger than limit")]
    TooLarge,
    #[error("too many redirects")]
    TooManyRedirects,
    /// Сеть: соединение, рукопожатие, чтение ответа.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// Файловые операции: create, write, sync, rename, fsync каталога.
    #[error("fs: {0}")]
    Fs(std::io::Error),
    /// Отказал получатель хода (`on`), не файл и не сеть.
    #[error("sink: {0}")]
    Sink(std::io::Error),
}

/// TCP + TLS-рукопожатие + заголовки ответа.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Тишина между кусками тела.
pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct Opts {
    pub roots: rustls::RootCertStore,
    pub connect_timeout: Duration,
    pub idle_timeout: Duration,
    pub max_redirects: u8,
}

impl Opts {
    /// Корни — webpki-roots.
    pub fn web() -> Self {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Opts::new(roots)
    }

    pub fn new(roots: rustls::RootCertStore) -> Self {
        Opts {
            roots,
            connect_timeout: CONNECT_TIMEOUT,
            idle_timeout: IDLE_TIMEOUT,
            max_redirects: 5,
        }
    }
}

/// `<out>.part`: суффикс дописывается, а не заменяет расширение (иначе
/// `m.tar.zst` и `m.tar.gz` делили бы один временный файл).
pub(crate) fn part_path(out: &Path) -> PathBuf {
    let mut s = OsString::from(out.as_os_str());
    s.push(".part");
    PathBuf::from(s)
}

/// Итог загрузки: сколько байт записано и их sha256 (строчный hex).
pub(crate) struct Got {
    pub bytes: u64,
    pub sha256: String,
}

/// Счёт байт и sha256 по ходу записи.
#[derive(Default)]
pub(crate) struct Sum {
    sha: Sha256,
    pub bytes: u64,
}

impl Sum {
    pub fn add(&mut self, b: &[u8]) {
        self.sha.update(b);
        self.bytes += b.len() as u64;
    }

    pub fn got(self) -> Got {
        Got { bytes: self.bytes, sha256: self.sha.finalize().iter().map(|x| format!("{x:02x}")).collect() }
    }
}

/// Скачивает `url` (только https) в `out` атомарно: sha256 считается по ходу записи, предел тела —
/// `max`, `on(сделано, Content-Length или 0)` вызывается на каждом куске; ошибка `on` прекращает
/// загрузку. В `host` — узел, с которым говорили последним (после перенаправлений).
pub(crate) async fn download_from(
    url: &str,
    out: &Path,
    opts: &Opts,
    max: u64,
    on: &mut dyn FnMut(u64, u64) -> std::io::Result<()>,
    host: &mut String,
) -> Result<Got, FetchError> {
    let mut uri = parse(url)?;
    let mut redirects = 0u8;
    let resp = loop {
        host.clear();
        host.push_str(uri.host().unwrap_or_default());
        let resp = timeout(opts.connect_timeout, request(&uri, opts))
            .await
            .map_err(|_| FetchError::Timeout)??;
        if !resp.status().is_redirection() {
            break resp;
        }
        if redirects == opts.max_redirects {
            return Err(FetchError::TooManyRedirects);
        }
        redirects += 1;
        let loc = resp
            .headers()
            .get(hyper::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(FetchError::Http(resp.status().as_u16()))?;
        uri = resolve(&uri, loc)?;
    };
    if !resp.status().is_success() {
        return Err(FetchError::Http(resp.status().as_u16()));
    }
    // Файл создаём только когда есть что писать: чужой `.part` при ранней
    // ошибке не трогаем.
    let part = part_path(out);
    let total = resp
        .headers()
        .get(hyper::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    // До создания файла: заведомо большое тело на диск не идёт.
    if total > max {
        return Err(FetchError::TooLarge);
    }
    let r = save(resp.into_body(), &part, opts, max, total, on).await;
    let r = match r {
        Ok(got) => rename_durable(&part, out).await.map(|()| got),
        Err(e) => Err(e),
    };
    if r.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    r
}

/// `Location` относительно текущего адреса по RFC 3986 §5: абсолютный, `//узел/…`, `/путь`,
/// `?запрос`, `#фрагмент`, путь от каталога текущего (с `.` и `..`). Схема только https:
/// любая другая — `Scheme`; фрагмент отбрасывается.
pub(crate) fn resolve(base: &hyper::Uri, loc: &str) -> Result<hyper::Uri, FetchError> {
    let Some(auth) = base.authority() else { return Err(FetchError::InvalidUrl) };
    if loc.is_empty() {
        return Err(FetchError::InvalidUrl);
    }
    let loc = loc.split('#').next().unwrap_or_default();
    // Схема — до первого `/`, `?`, `#`: в `y?u=https://z/` двоеточие уже в запросе.
    if let Some(c) = loc[..loc.find(['/', '?']).unwrap_or(loc.len())].find(':') {
        return if loc[..c].eq_ignore_ascii_case("https") { parse(loc) } else { Err(FetchError::Scheme) };
    }
    if loc.starts_with("//") {
        return parse(&format!("https:{loc}"));
    }
    let (path, query) = match loc.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (loc, None),
    };
    let merged = if path.is_empty() {
        // `?k` — тот же путь с новым запросом; `#f` — тот же адрес целиком.
        let q = if loc.is_empty() { base.query() } else { query };
        return parse(&format!("https://{auth}{}{}", base.path(), q.map_or(String::new(), |q| format!("?{q}"))));
    } else if path.starts_with('/') {
        path.to_owned()
    } else {
        let bp = base.path();
        format!("{}{path}", &bp[..bp.rfind('/').map_or(0, |i| i + 1)])
    };
    parse(&format!("https://{auth}{}{}", remove_dot_segments(&merged), query.map_or(String::new(), |q| format!("?{q}"))))
}

/// RFC 3986 §5.2.4 для пути, начинающегося с `/` (или пустого).
fn remove_dot_segments(path: &str) -> String {
    let segs: Vec<&str> = path.split('/').collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, s) in segs.iter().enumerate().skip(1) {
        let last = i == segs.len() - 1;
        match *s {
            "." => {
                if last {
                    out.push("");
                }
            }
            ".." => {
                out.pop();
                if last {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    format!("/{}", out.join("/"))
}

/// Разбор адреса со схемой: только https. Узел и порт проверяет вызвавший.
pub(crate) fn https_uri(url: &str) -> Result<hyper::Uri, FetchError> {
    let uri: hyper::Uri = url.parse().map_err(|_| FetchError::InvalidUrl)?;
    match uri.scheme_str() {
        Some("https") => Ok(uri),
        Some(_) => Err(FetchError::Scheme),
        None => Err(FetchError::InvalidUrl),
    }
}

fn parse(url: &str) -> Result<hyper::Uri, FetchError> {
    let uri = https_uri(url)?;
    match uri.authority() {
        Some(a) if !a.host().is_empty() && port_ok(a) => Ok(uri),
        _ => Err(FetchError::InvalidUrl),
    }
}

/// Порт, если указан, — от 0 до 65535: на негодном `port_u16` молча даёт `None`. Учётные данные
/// в адресе тоже отказ.
pub(crate) fn port_ok(a: &hyper::http::uri::Authority) -> bool {
    a.as_str() == a.host() || (a.port_u16().is_some() && !a.as_str().contains('@'))
}

pub(crate) fn build_tls_config(roots: &rustls::RootCertStore) -> Result<rustls::ClientConfig, FetchError> {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| FetchError::Tls(e.to_string()))
        .map(|b| b.with_root_certificates(roots.clone()).with_no_client_auth())
}

async fn request(uri: &hyper::Uri, opts: &Opts) -> Result<hyper::Response<hyper::body::Incoming>, FetchError> {
    let host = uri.host().ok_or(FetchError::InvalidUrl)?;
    let port = uri.port_u16().unwrap_or(443);
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    // RFC 9110 §7.2: порт в Host, если он не порт схемы по умолчанию.
    let host_hdr = if port == 443 { host.to_owned() } else { format!("{host}:{port}") };

    let cfg = build_tls_config(&opts.roots)?;
    let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| FetchError::InvalidUrl)?;
    let tcp = tokio::net::TcpStream::connect((host, port)).await?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg))
        .connect(name, tcp)
        .await
        .map_err(|e| match (e.to_string(), classify_tls_error(e)) {
            (m, RequestError::Cert(_)) => FetchError::Cert(m),
            (m, _) => FetchError::Tls(m),
        })?;

    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
        .await
        .map_err(io_err)?;
    tokio::spawn(conn);
    let req = hyper::Request::get(path)
        .header(hyper::header::HOST, host_hdr)
        .header(hyper::header::USER_AGENT, "awgm-fetch")
        .body(http_body_util::Empty::<hyper::body::Bytes>::new())
        .map_err(io_err)?;
    Ok(sender.send_request(req).await.map_err(io_err)?)
}

async fn save(
    body: hyper::body::Incoming,
    part: &Path,
    opts: &Opts,
    max: u64,
    total: u64,
    on: &mut dyn FnMut(u64, u64) -> std::io::Result<()>,
) -> Result<Got, FetchError> {
    let mut file = tokio::fs::File::create(part).await.map_err(FetchError::Fs)?;
    write_body(body, &mut file, opts.idle_timeout, max, total, Sum::default(), on).await
}

/// Тело в открытый файл; `sum` — уже лежащее в нём, `max` — предел вместе с ним. Обрыв до
/// Content-Length hyper отдаёт ошибкой кадра — файл не доходит до rename. `flush` обязателен:
/// `write_all` у tokio возвращается, пока запись ещё в фоне, а её ошибка (нет места) иначе всплывает
/// не на этом файле, и обрезанный архив проходит сверку.
pub(crate) async fn write_body<B>(
    mut body: B,
    file: &mut tokio::fs::File,
    idle: Duration,
    max: u64,
    total: u64,
    mut sum: Sum,
    on: &mut dyn FnMut(u64, u64) -> std::io::Result<()>,
) -> Result<Got, FetchError>
where
    B: hyper::body::Body<Data = hyper::body::Bytes> + Unpin,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    while let Some(frame) = timeout(idle, body.frame()).await.map_err(|_| FetchError::Timeout)? {
        if let Ok(data) = frame.map_err(io_err)?.into_data() {
            if data.len() as u64 > max.saturating_sub(sum.bytes) {
                return Err(FetchError::TooLarge);
            }
            sum.add(&data);
            file.write_all(&data).await.map_err(FetchError::Fs)?;
            on(sum.bytes, total).map_err(FetchError::Sink)?;
        }
    }
    file.flush().await.map_err(FetchError::Fs)?;
    file.sync_all().await.map_err(FetchError::Fs)?;
    Ok(sum.got())
}

/// rename + fsync каталога: на флеше переименование иначе может не пережить
/// отключение питания.
pub(crate) async fn rename_durable(from: &Path, to: &Path) -> Result<(), FetchError> {
    tokio::fs::rename(from, to).await.map_err(FetchError::Fs)?;
    sync_dir(to).await.map_err(FetchError::Fs)
}

/// fsync каталога, где лежит `file`.
pub(crate) async fn sync_dir(file: &Path) -> std::io::Result<()> {
    tokio::fs::File::open(dir_of(file)).await?.sync_all().await
}

pub(crate) fn dir_of(file: &Path) -> &Path {
    file.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

fn io_err(e: impl std::error::Error + Send + Sync + 'static) -> std::io::Error {
    std::io::Error::other(e)
}

#[cfg(test)]
mod tests;
