//! Асинхронный клиент `awgm-fetch request` (MODULES.md §8).
//!
//! Запускает `awgm-fetch` из задачи рантайма ([`Launch`](super::spawn::Launch), без
//! `spawn_blocking` и своей группы процессов), используя типы и коды
//! выхода `awgm_proto::fetch` и путь из `Env::fetch` (без поиска по `PATH`).

use std::collections::BTreeMap;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Mutex, watch};

use super::spawn::{Cut, Launch};
use super::{self as fetch, DEFAULT_MAX_RESPONSE, DEFAULT_TIMEOUT_SEC, HttpRequest, HttpResponseHead};
pub use super::route::{
    FetchRoute, MAX_DNS_SERVERS, validate_dns_servers, validate_interface_name, validate_interface_route,
};

const PARENT_TIMEOUT_GRACE_SEC: u64 = 10;
const MAX_HEAD_BYTES: usize = 64 << 10;
const MAX_STDERR_BYTES: usize = 4096;
const MAX_REASON_CHARS: usize = 256;

/// Ошибка выполнения HTTPS-запроса через `awgm-fetch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    Unavailable(String),
    Cancelled,
    InvalidRequest(String),
    Network(String),
    Tls(String),
    /// Отказал вход SOCKS5, через который шёл запрос: об узле это не говорит ничего.
    Socks(String),
    BadResponse(String),
}

impl FetchError {
    /// Сбой связи: стоит ли пробовать запасной хост.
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
            | Self::Socks(m)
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

/// Куда подключаться вместо того, что решила бы система (MODULES.md §8).
#[derive(Clone, Copy, Default)]
pub struct Reach {
    /// IP узла вместо разрешения домена из `url`.
    pub address: Option<IpAddr>,
    /// Порт входа SOCKS5 на 127.0.0.1.
    pub socks_port: Option<u16>,
}

/// Клиент `awgm-fetch request`: хранит путь из `AWGM_FETCH`, сериализует запуски
/// (не более одного дочернего процесса одновременно, MODULES.md §8) и отменяет
/// активный запрос при остановке модуля.
#[derive(Clone)]
pub struct FetchClient {
    program: Option<PathBuf>,
    serial: Arc<Mutex<()>>,
    interface: Option<String>,
    stop: Option<watch::Receiver<bool>>,
}

impl FetchClient {
    pub fn new(program: Option<PathBuf>, stop: Option<watch::Receiver<bool>>) -> Self {
        Self {
            program,
            serial: Arc::new(Mutex::new(())),
            interface: None,
            stop,
        }
    }

    /// Тот же клиент, чьи запросы без своего `route` идут через `interface`; имя узла разрешает система.
    pub fn bound(&self, interface: Option<String>) -> Self {
        Self { interface, ..self.clone() }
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
        self.send(req, Reach::default(), None, None).await
    }

    /// [`request`](Self::request), который выполняет до `redirects` перенаправлений (`GET` и `HEAD`).
    pub async fn request_following(
        &self,
        req: FetchRequest<'_>,
        redirects: u8,
    ) -> Result<(u16, BTreeMap<String, String>, String), FetchError> {
        self.send(req, Reach::default(), None, Some(redirects)).await
    }

    /// [`request`](Self::request) к заданному адресу или через локальный вход SOCKS5.
    pub async fn request_to(
        &self,
        req: FetchRequest<'_>,
        reach: Reach,
    ) -> Result<(u16, BTreeMap<String, String>, String), FetchError> {
        self.send(req, reach, None, None).await
    }

    /// Выполняет один HTTPS-запрос через `awgm-fetch request`, при `stop_grace = Some(d)` не
    /// обрывая уже отправленный запрос сразу по остановке модуля, а давая ему дойти в пределах `d`.
    pub async fn request_with_stop_grace(
        &self,
        req: FetchRequest<'_>,
        stop_grace: Option<Duration>,
    ) -> Result<(u16, BTreeMap<String, String>, String), FetchError> {
        self.send(req, Reach::default(), stop_grace, None).await
    }

    async fn send(
        &self,
        req: FetchRequest<'_>,
        reach: Reach,
        stop_grace: Option<Duration>,
        redirects: Option<u8>,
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
            None => (self.interface.clone(), None),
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
            redirects,
            interface,
            dns,
            address: reach.address.map(|ip| ip.to_string()),
            socks_port: reach.socks_port,
        };
        let mut payload = serde_json::to_vec(&wire)
            .map_err(|_| FetchError::InvalidRequest("не удалось сформировать запрос".to_owned()))?;
        payload.push(b'\n');

        let mut stop_rx = self.stop.clone();
        // Пока запрос ждёт очередь `awgm-fetch`, он ещё не отправлен — остановка отменяет его сразу,
        // не блокируя выключение сканера/модуля на 4 с grace другого запроса.
        let _guard = tokio::select! {
            biased;
            () = wait_stopped(&mut stop_rx) => return Err(FetchError::Cancelled),
            g = self.serial.lock() => g,
        };
        if self.is_stopped() {
            return Err(FetchError::Cancelled);
        }

        let mut cmd = Command::new(program);
        cmd.arg("request");

        let max_body = usize::try_from(max_limit).unwrap_or(DEFAULT_MAX_RESPONSE as usize);
        let max_stdout = max_body.saturating_add(MAX_HEAD_BYTES).saturating_add(1);
        let bound = Duration::from_secs(req_timeout.saturating_add(PARENT_TIMEOUT_GRACE_SEC));
        // Без своей группы: SIGKILL группе модуля (MODULES.md §4) снимает и загрузчик.
        let launch = Launch { cmd, input: payload, bound, own_group: false, stderr_max: MAX_STDERR_BYTES };
        let mut stderr = Vec::new();
        let done = launch
            .run(wait_stopped_with_grace(&mut stop_rx, stop_grace), &mut stderr, |out| read_bounded(out, max_stdout))
            .await
            .map_err(|cut| match cut {
                Cut::Spawn(e) => FetchError::Unavailable(format!("не удалось запустить загрузчик: {e}")),
                Cut::Stopped => FetchError::Cancelled,
                Cut::Timeout => FetchError::Network("превышено время ожидания ответа сервера".to_owned()),
            })?;
        let status = done
            .status
            .map_err(|e| FetchError::Network(format!("сбой ожидания сетевого запроса: {e}")))?;
        if !status.success() {
            return Err(classify_exit(status, &stderr));
        }
        if let Err(e) = done.stdin {
            return Err(FetchError::Network(format!("не удалось передать запрос: {}", e.kind())));
        }
        parse_response(done.stdout?, max_body)
    }

    /// Ждёт остановки модуля.
    pub async fn stopped(&self) {
        wait_stopped(&mut self.stop.clone()).await;
    }

    pub fn is_stopped(&self) -> bool {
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
        Some(fetch::exit::SOCKS) => FetchError::Socks(if reason.is_empty() {
            "локальный вход SOCKS отказал".to_owned()
        } else {
            reason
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
