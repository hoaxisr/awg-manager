//! Асинхронный клиент `awgm-fetch request` (MODULES.md §8).
//!
//! Запускает `awgm-fetch` из задачи рантайма через `tokio::process` и `tokio::select!`
//! (без `spawn_blocking`, без опроса по таймеру и без `process_group(0)`), используя типы и коды
//! выхода `awgm_proto::fetch` и путь из `Env::fetch` (без поиска по `PATH`).

use std::collections::BTreeMap;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::fetch::{
    self, DEFAULT_MAX_RESPONSE, DEFAULT_TIMEOUT_SEC, HttpRequest, HttpResponseHead,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{Mutex, watch};

const PARENT_TIMEOUT_GRACE_SEC: u64 = 10;
const MAX_HEAD_BYTES: usize = 64 << 10;
const MAX_STDERR_BYTES: usize = 4096;
const MAX_REASON_CHARS: usize = 256;
const MAX_INTERFACE_BYTES: usize = 15;
pub const MAX_DNS_SERVERS: usize = 8;

/// Пара `(interface, dns)` для исходящих HTTPS-запросов через выделенный интерфейс (MODULES.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchRoute {
    pub ifname: String,
    pub dns: Vec<String>,
}

impl FetchRoute {
    pub fn new(ifname: &str, dns: &[String]) -> Result<Self, String> {
        let Some((valid_iface, valid_dns)) = validate_interface_route(ifname, dns)? else {
            return Err("интерфейс и список DNS должны быть заданы вместе".to_owned());
        };
        Ok(Self {
            ifname: valid_iface,
            dns: valid_dns,
        })
    }

    pub fn to_tuple(&self) -> (String, Vec<String>) {
        (self.ifname.clone(), self.dns.clone())
    }
}

impl<'de> Deserialize<'de> for FetchRoute {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Wire {
            #[serde(alias = "interface")]
            ifname: String,
            dns: Vec<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(&wire.ifname, &wire.dns).map_err(serde::de::Error::custom)
    }
}

/// Проверяет имя сетевого интерфейса Linux (до 15 байт, безопасный ASCII).
pub fn validate_interface_name(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    if bytes.is_empty()
        || bytes.len() > MAX_INTERFACE_BYTES
        || bytes == b"."
        || bytes == b".."
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err("некорректное имя интерфейса".to_owned());
    }
    Ok(raw.to_owned())
}

/// Проверяет список DNS-серверов интерфейса (1..=8 валидных unicast IPv4/IPv6).
pub fn validate_dns_servers(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        let ip: IpAddr = trimmed
            .parse()
            .map_err(|_| "некорректный IP-адрес DNS-сервера".to_owned())?;
        if ip.is_unspecified() || ip.is_multicast() {
            return Err("некорректный IP-адрес DNS-сервера".to_owned());
        }
        let canonical = ip.to_string();
        if !out.contains(&canonical) {
            out.push(canonical);
        }
        if out.len() > MAX_DNS_SERVERS {
            return Err("слишком много DNS-серверов (максимум 8)".to_owned());
        }
    }
    if out.is_empty() {
        return Err("для интерфейса нужно указать хотя бы один DNS-сервер".to_owned());
    }
    Ok(out)
}

/// Проверяет пару `(interface, dns)`: либо оба пусты, либо оба заданы и валидны.
pub fn validate_interface_route(
    raw_ifname: &str,
    raw_dns: &[String],
) -> Result<Option<(String, Vec<String>)>, String> {
    let iface = raw_ifname.trim();
    let has_dns = raw_dns.iter().any(|s| !s.trim().is_empty());
    if iface.is_empty() && !has_dns {
        return Ok(None);
    }
    if iface.is_empty() || !has_dns {
        return Err("интерфейс и список DNS-серверов должны задаваться вместе".to_owned());
    }
    let valid_iface = validate_interface_name(iface)?;
    let valid_dns = validate_dns_servers(raw_dns)?;
    Ok(Some((valid_iface, valid_dns)))
}

/// Ошибка выполнения HTTPS-запроса через `awgm-fetch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    Unavailable(String),
    Cancelled,
    InvalidRequest(String),
    Network(String),
    Tls(String),
    BadResponse(String),
}

impl FetchError {
    /// Допустим ли переход на запасной хост Cloudflare при этой ошибке.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Network(_) | Self::Tls(_))
    }

    /// Мог ли запрос уже дойти до удалённого сервера и примениться до ошибки.
    pub fn is_ambiguous(&self) -> bool {
        matches!(self, Self::Network(_) | Self::BadResponse(_) | Self::Cancelled)
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Unavailable(m)
            | Self::InvalidRequest(m)
            | Self::Network(m)
            | Self::Tls(m)
            | Self::BadResponse(m) => m,
            Self::Cancelled => "операция прервана при остановке модуля",
        }
    }
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Параметры одного HTTPS-запроса через `awgm-fetch request`.
#[derive(Clone, Copy)]
pub struct FetchRequest<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a str,
    pub route: Option<&'a (String, Vec<String>)>,
    pub timeout_sec: Option<u64>,
    pub max_bytes: Option<u64>,
}

/// Клиент `awgm-fetch request`: хранит путь из `AWGM_FETCH`, сериализует запуски
/// (не более одного дочернего процесса одновременно, MODULES.md §8) и отменяет
/// активный запрос при остановке модуля.
#[derive(Clone)]
pub struct FetchClient {
    program: Option<PathBuf>,
    serial: Arc<Mutex<()>>,
    stop: Option<watch::Receiver<bool>>,
}

impl FetchClient {
    pub fn new(program: Option<PathBuf>, stop: Option<watch::Receiver<bool>>) -> Self {
        Self {
            program,
            serial: Arc::new(Mutex::new(())),
            stop,
        }
    }

    /// Проверяет, задан ли валидный абсолютный исполняемый `AWGM_FETCH` (без поиска по `PATH`).
    pub fn is_available(&self) -> bool {
        self.program.as_deref().is_some_and(is_valid_program)
    }

    /// Выполняет один HTTPS-запрос через `awgm-fetch request`.
    pub async fn request(
        &self,
        req: FetchRequest<'_>,
    ) -> Result<(u16, BTreeMap<String, String>, String), FetchError> {
        self.request_with_stop_grace(req, None).await
    }

    /// Выполняет один HTTPS-запрос через `awgm-fetch request`, при `stop_grace = Some(d)` не
    /// обрывая уже отправленный запрос сразу по остановке модуля, а давая ему дойти в пределах `d`.
    pub async fn request_with_stop_grace(
        &self,
        req: FetchRequest<'_>,
        stop_grace: Option<Duration>,
    ) -> Result<(u16, BTreeMap<String, String>, String), FetchError> {
        if self.is_stopped() {
            return Err(FetchError::Cancelled);
        }
        let Some(program) = self.program.as_deref().filter(|p| is_valid_program(p)) else {
            return Err(FetchError::Unavailable(
                "сетевой загрузчик не настроен".to_owned(),
            ));
        };

        let (interface, dns) = match req.route {
            Some((ifname, servers)) => {
                let Some((iface, dns)) = validate_interface_route(ifname, servers)
                    .map_err(FetchError::InvalidRequest)?
                else {
                    return Err(FetchError::InvalidRequest(
                        "интерфейс и список DNS-серверов должны задаваться вместе".to_owned(),
                    ));
                };
                (Some(iface), Some(dns))
            }
            None => (None, None),
        };

        let mut hdr_map = BTreeMap::new();
        for &(k, v) in req.headers {
            hdr_map.insert(k.to_owned(), v.to_owned());
        }
        let max_limit = req.max_bytes.unwrap_or(DEFAULT_MAX_RESPONSE);
        let req_timeout = req.timeout_sec.unwrap_or(DEFAULT_TIMEOUT_SEC);
        let wire = HttpRequest {
            method: req.method.to_owned(),
            url: req.url.to_owned(),
            headers: hdr_map,
            body: req.body.to_owned(),
            max: Some(max_limit),
            timeout_sec: Some(req_timeout),
            redirects: None,
            interface,
            dns,
        };
        let mut payload = serde_json::to_vec(&wire)
            .map_err(|_| FetchError::InvalidRequest("не удалось сформировать запрос".to_owned()))?;
        payload.push(b'\n');

        let mut stop_rx = self.stop.clone();
        // Пока запрос ждёт очередь `awgm-fetch`, он ещё не отправлен — остановка отменяет его сразу,
        // не блокируя выключение сканера/модуля на 5 с grace другого запроса.
        let _guard = tokio::select! {
            biased;
            () = wait_stopped(&mut stop_rx) => return Err(FetchError::Cancelled),
            g = self.serial.lock() => g,
        };
        if self.is_stopped() {
            return Err(FetchError::Cancelled);
        }

        let mut cmd = Command::new(program);
        cmd.arg("request")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| FetchError::Unavailable(format!("не удалось запустить загрузчик: {e}")))?;

        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(FetchError::Network(
                "не удалось открыть каналы сетевого загрузчика".to_owned(),
            ));
        };

        let max_body = usize::try_from(max_limit).unwrap_or(DEFAULT_MAX_RESPONSE as usize);
        let max_stdout = max_body.saturating_add(MAX_HEAD_BYTES).saturating_add(1);
        let bound = Duration::from_secs(req_timeout.saturating_add(PARENT_TIMEOUT_GRACE_SEC));

        let work = async {
            let feed = async move {
                let res = stdin.write_all(&payload).await;
                let flush = if res.is_ok() {
                    stdin.flush().await
                } else {
                    Ok(())
                };
                drop(stdin);
                res.and(flush)
            };
            let out = read_bounded(stdout, max_stdout);
            let err = read_stderr(stderr, MAX_STDERR_BYTES);
            let (stdin_res, stdout_res, stderr_bytes) = tokio::join!(feed, out, err);
            let status = child.wait().await;
            (stdin_res, stdout_res, stderr_bytes, status)
        };

        let cut = tokio::select! {
            biased;
            () = wait_stopped_with_grace(&mut stop_rx, stop_grace) => FetchError::Cancelled,
            res = tokio::time::timeout(bound, work) => match res {
                Ok((stdin_res, stdout_res, stderr_bytes, status_res)) => {
                    let status = status_res.map_err(|e| {
                        FetchError::Network(format!("сбой ожидания сетевого запроса: {e}"))
                    })?;
                    if !status.success() {
                        return Err(classify_exit(status, &stderr_bytes));
                    }
                    if let Err(e) = stdin_res {
                        return Err(FetchError::Network(format!(
                            "не удалось передать запрос: {}",
                            e.kind()
                        )));
                    }
                    let bytes = stdout_res?;
                    return parse_response(bytes, max_body);
                }
                Err(_) => FetchError::Network(
                    "превышено время ожидания ответа сервера".to_owned(),
                ),
            },
        };
        let _ = child.start_kill();
        let _ = child.wait().await;
        Err(cut)
    }

    /// Ждёт остановки модуля.
    pub(crate) async fn stopped(&self) {
        wait_stopped(&mut self.stop.clone()).await;
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|rx| *rx.borrow())
    }
}

async fn wait_stopped(rx: &mut Option<watch::Receiver<bool>>) {
    match rx {
        Some(r) => {
            let _ = r.wait_for(|&v| v).await;
        }
        None => std::future::pending::<()>().await,
    }
}

async fn wait_stopped_with_grace(
    rx: &mut Option<watch::Receiver<bool>>,
    grace: Option<Duration>,
) {
    wait_stopped(rx).await;
    if let Some(d) = grace {
        tokio::time::sleep(d).await;
    }
}

async fn read_bounded<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> Result<Vec<u8>, FetchError> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut overflow = false;
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if !overflow {
                    if buf.len().saturating_add(n) > limit {
                        overflow = true;
                        buf.clear();
                    } else {
                        buf.extend_from_slice(&chunk[..n]);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                return Err(FetchError::Network(format!(
                    "ошибка чтения ответа сервера: {}",
                    e.kind()
                )));
            }
        }
    }
    if overflow {
        return Err(FetchError::BadResponse(
            "ответ сервера превышает допустимый размер".to_owned(),
        ));
    }
    Ok(buf)
}

async fn read_stderr<R: AsyncRead + Unpin>(mut reader: R, limit: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = (&mut reader).take(limit as u64).read_to_end(&mut buf).await;
    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
    buf
}

fn sanitize_stderr_reason(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let cleaned: String = first
        .chars()
        .filter(|&c| !c.is_control() || c == ' ')
        .take(MAX_REASON_CHARS)
        .collect();
    cleaned.trim().to_owned()
}

fn classify_exit(status: ExitStatus, stderr: &[u8]) -> FetchError {
    let reason = sanitize_stderr_reason(stderr);
    let code = status.code().and_then(|c| u8::try_from(c).ok());
    match code {
        Some(fetch::exit::USAGE) => FetchError::InvalidRequest(if reason.is_empty() {
            "некорректный запрос к серверу".to_owned()
        } else {
            format!("некорректный запрос: {reason}")
        }),
        Some(fetch::exit::DOWNLOAD) => FetchError::Network(if reason.is_empty() {
            "сетевая ошибка при обращении к серверу".to_owned()
        } else {
            reason
        }),
        Some(fetch::exit::TLS) => FetchError::Tls(if reason.is_empty() {
            "ошибка проверки сертификата TLS (проверьте часы роутера)".to_owned()
        } else {
            format!("ошибка сертификата TLS: {reason}")
        }),
        Some(other) => FetchError::Network(if reason.is_empty() {
            format!("ошибка сетевого запроса (код {other})")
        } else {
            reason
        }),
        None => FetchError::Network("сетевой запрос прерван сигналом".to_owned()),
    }
}

fn parse_response(
    mut bytes: Vec<u8>,
    max_body: usize,
) -> Result<(u16, BTreeMap<String, String>, String), FetchError> {
    let Some(nl) = bytes.iter().position(|&b| b == b'\n') else {
        return Err(FetchError::BadResponse(
            "некорректный ответ сетевого загрузчика: нет строки заголовка".to_owned(),
        ));
    };
    let head_bytes = &bytes[..nl];
    if head_bytes.is_empty() || head_bytes.len() > MAX_HEAD_BYTES {
        return Err(FetchError::BadResponse(
            "некорректный размер заголовка ответа".to_owned(),
        ));
    }
    let head: HttpResponseHead = serde_json::from_slice(head_bytes).map_err(|_| {
        FetchError::BadResponse("не удалось разобрать заголовок ответа сервера".to_owned())
    })?;
    if !(100..=599).contains(&head.status) {
        return Err(FetchError::BadResponse(
            "некорректный HTTP-статус ответа".to_owned(),
        ));
    }
    let body_len = bytes.len() - (nl + 1);
    if body_len > max_body {
        return Err(FetchError::BadResponse(
            "ответ сервера превышает допустимый размер".to_owned(),
        ));
    }
    bytes.drain(..=nl);
    let body = String::from_utf8(bytes)
        .map_err(|_| FetchError::BadResponse("ответ сервера не является UTF-8".to_owned()))?;
    Ok((head.status, head.headers, body))
}

fn is_valid_program(path: &Path) -> bool {
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return false;
    }
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
