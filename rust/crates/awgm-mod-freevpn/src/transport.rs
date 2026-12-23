//! HTTPS-запросы через `awgm-fetch request` (`MODULES.md` §9): синхронный клиент для вызова из
//! `tokio::task::spawn_blocking`. Путь к бинарю берётся из `AWGM_FETCH` (либо из абсолютных
//! каталогов `PATH`, пока ядро не передаёт `AWGM_FETCH`). В каждый момент выполняется не более
//! одного дочернего `awgm-fetch`. Секреты (URL, заголовки, тело) уходят только одной строкой JSON
//! в stdin; ошибки не содержат ни запроса, ни stdout/stderr дочернего процесса.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const ENV_FETCH: &str = "AWGM_FETCH";
const FETCH_BINARY: &str = "awgm-fetch";
const SUBCOMMAND_REQUEST: &str = "request";
const DEFAULT_TIMEOUT_SEC: u32 = 30;
const MAX_TIMEOUT_SEC: u32 = 300;
const PARENT_TIMEOUT_GRACE_SEC: u64 = 10;
const DEFAULT_RESPONSE_BODY_BYTES: usize = 1 << 20;
const MAX_REQUEST_BODY_BYTES: usize = 1 << 20;
const MAX_HEAD_BYTES: usize = 64 << 10;
const MAX_REQUEST_LINE_BYTES: usize = MAX_REQUEST_BODY_BYTES + MAX_HEAD_BYTES;
pub const MAX_RESPONSE_BODY_BYTES: usize = 16 << 20;
const MAX_INTERFACE_BYTES: usize = 15;
const MAX_METHOD_BYTES: usize = 16;
pub const MAX_DNS_SERVERS: usize = 8;

/// Сериализация вызовов `awgm-fetch request`: `MODULES.md` §9 допускает не более одного
/// дочернего процесса `awgm-fetch` одновременно.
static FETCH_EXEC_LOCK: Mutex<()> = Mutex::new(());

/// Дополнительные опции официального контракта `awgm-fetch request` (`MODULES.md` §9).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RequestOptions<'a> {
    /// Имя исходящего сетевого интерфейса Linux; обязательно передаётся вместе с `dns`.
    pub interface: Option<&'a str>,
    /// Список IP-адресов DNS-серверов этого интерфейса; обязательно передаётся вместе с `interface`.
    pub dns: &'a [String],
    /// Предел размера тела ответа (`max`, 1..=16 МиБ; по умолчанию 1 МиБ).
    pub max_response_bytes: Option<usize>,
    /// Таймаут запроса (`timeoutSec`, 1..=300; по умолчанию 30 с).
    pub timeout_sec: Option<u32>,
}

/// Сохранённый явный маршрут исходящих HTTPS-запросов `awgm-fetch request` (`MODULES.md` §9):
/// интерфейс и его DNS-серверы всегда задаются парой и проверяются fail-closed при разборе.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchRoute {
    pub ifname: String,
    pub dns: Vec<String>,
}

impl FetchRoute {
    pub fn new(ifname: &str, dns: &[String]) -> Result<Self, String> {
        let Some((valid_iface, valid_dns)) = validate_interface_route(ifname, dns)? else {
            return Err("interface and dns must be specified together".to_owned());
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
        struct FetchRouteWire {
            #[serde(alias = "interface")]
            ifname: String,
            dns: Vec<String>,
        }
        let wire = FetchRouteWire::deserialize(deserializer)?;
        Self::new(&wire.ifname, &wire.dns).map_err(serde::de::Error::custom)
    }
}

/// Лимиты одного запроса; вынесены в структуру, чтобы тесты проверяли те же ветки на малых размерах.
#[derive(Clone, Copy)]
struct Limits {
    request_body: usize,
    request_line: usize,
    response_head: usize,
    response_body: usize,
    stdout: usize,
}

fn default_limits(max_response_bytes: Option<usize>) -> Limits {
    let response_body = max_response_bytes.unwrap_or(DEFAULT_RESPONSE_BODY_BYTES);
    Limits {
        request_body: MAX_REQUEST_BODY_BYTES,
        request_line: MAX_REQUEST_LINE_BYTES,
        response_head: MAX_HEAD_BYTES,
        response_body,
        stdout: response_body.saturating_add(MAX_HEAD_BYTES).saturating_add(1),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FetchRequest<'a> {
    method: &'a str,
    url: &'a str,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    headers: BTreeMap<&'a str, &'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    body: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_sec: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dns: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchResponseHead {
    status: u16,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

enum Event {
    Stdin(std::io::Result<()>),
    Stdout(Result<Vec<u8>, String>),
    Stderr,
}

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(target_os = "linux")]
const PR_SET_PDEATHSIG: i32 = 1;
#[cfg(target_os = "linux")]
const SIGKILL_NUM: std::ffi::c_ulong = 9;
#[cfg(target_os = "linux")]
const PRCTL_ZERO: std::ffi::c_ulong = 0;
#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn prctl(option: i32, ...) -> i32;
    fn getppid() -> i32;
    fn _exit(status: i32) -> !;
}

/// Проверяет имя сетевого интерфейса Linux (IFNAMSIZ - 1, безопасный набор ASCII).
pub fn validate_interface_name(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_INTERFACE_BYTES {
        return Err("invalid interface name".to_owned());
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err("invalid interface name".to_owned());
    }
    if bytes == b"." || bytes == b".." {
        return Err("invalid interface name".to_owned());
    }
    Ok(raw.to_owned())
}

/// Проверяет список IP-адресов DNS-серверов интерфейса (`MODULES.md` §9): 1..=8 валидных IPv4/IPv6.
pub fn validate_dns_servers(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            return Err("invalid dns server ip".to_owned());
        }
        let ip: IpAddr = trimmed
            .parse()
            .map_err(|_| "invalid dns server ip".to_owned())?;
        if ip.is_unspecified() || ip.is_multicast() {
            return Err("invalid dns server ip".to_owned());
        }
        let canonical = ip.to_string();
        if !out.contains(&canonical) {
            out.push(canonical);
        }
        if out.len() > MAX_DNS_SERVERS {
            return Err("too many dns servers".to_owned());
        }
    }
    if out.is_empty() {
        return Err("dns servers required with interface".to_owned());
    }
    Ok(out)
}

/// Проверяет пару `(interface, dns)` по правилу `MODULES.md` §9: либо оба не заданы,
/// либо заданы оба вместе и валидны. Частичная пара отклоняется fail-closed.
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
        return Err("interface and dns must be specified together".to_owned());
    }
    let valid_iface = validate_interface_name(iface)?;
    let valid_dns = validate_dns_servers(raw_dns)?;
    Ok(Some((valid_iface, valid_dns)))
}

/// Проверяет наличие исполняемого `awgm-fetch` (сначала `AWGM_FETCH`, иначе абсолютные каталоги `PATH`).
/// Если `AWGM_FETCH` задана, но указывает на несуществующий/неисполняемый/относительный путь —
/// отказ (без скрытого отката на `PATH`).
pub fn fetch_available() -> bool {
    find_fetch_program().is_some()
}

fn find_fetch_program() -> Option<PathBuf> {
    let env_fetch = std::env::var_os(ENV_FETCH);
    let path = std::env::var_os("PATH");
    find_fetch_program_from(env_fetch.as_deref(), path.as_deref())
}

fn find_fetch_program_from(env_fetch: Option<&OsStr>, path: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(raw) = env_fetch {
        if raw.is_empty() {
            return None;
        }
        let candidate = PathBuf::from(raw);
        if candidate.is_absolute() && is_executable_file(&candidate) {
            return Some(candidate);
        }
        return None;
    }
    find_fetch_in_path(path?)
}

fn find_fetch_in_path(path: &OsStr) -> Option<PathBuf> {
    for dir in std::env::split_paths(path) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(FETCH_BINARY);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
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
        let _ = meta;
        true
    }
}

/// Выполняет запрос через штатный `awgm-fetch request`.
/// Вызывать внутри `spawn_blocking`.
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    request_with_options(method, url, headers, body, RequestOptions::default())
}

/// Выполняет запрос через штатный `awgm-fetch request` с явными опциями контракта §9.
/// Вызывать внутри `spawn_blocking`.
pub fn request_with_options(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    options: RequestOptions<'_>,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    request_with_options_cancel(method, url, headers, body, options, None)
}

/// То же с флагом отмены при остановке модуля (`SIGTERM`/`SIGINT`, B64).
pub(crate) fn request_with_options_cancel(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    options: RequestOptions<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err("awgm-fetch cancelled".to_owned());
    }
    let program = find_fetch_program()
        .ok_or_else(|| "awgm-fetch not found in AWGM_FETCH or PATH".to_owned())?;
    request_with_program_options_cancel(&program, method, url, headers, body, options, cancel)
}

/// То же с явным путём к программе; отдельная точка входа для тестов транспорта.
pub fn request_with_program(
    program: &Path,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    request_with_program_options(program, method, url, headers, body, RequestOptions::default())
}

/// То же с явным путём к программе и опциями `request` (§9).
pub fn request_with_program_options(
    program: &Path,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    options: RequestOptions<'_>,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    request_with_program_options_cancel(program, method, url, headers, body, options, None)
}

pub(crate) fn request_with_program_options_cancel(
    program: &Path,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    options: RequestOptions<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    let limits = default_limits(options.max_response_bytes);
    let timeout_sec = u64::from(options.timeout_sec.unwrap_or(DEFAULT_TIMEOUT_SEC));
    request_with_cancel(
        program,
        method,
        url,
        headers,
        body,
        ExecCfg {
            options,
            timeout: Duration::from_secs(timeout_sec.saturating_add(PARENT_TIMEOUT_GRACE_SEC)),
            limits,
        },
        cancel,
    )
}

#[derive(Clone)]
struct ExecCfg<'a> {
    options: RequestOptions<'a>,
    timeout: Duration,
    limits: Limits,
}

#[cfg(all(test, unix))]
fn request_with(
    program: &Path,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    cfg: ExecCfg<'_>,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    request_with_cancel(program, method, url, headers, body, cfg, None)
}

fn request_with_cancel(
    program: &Path,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    cfg: ExecCfg<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    let ExecCfg {
        options,
        timeout,
        limits,
    } = cfg;
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err("awgm-fetch cancelled".to_owned());
    }
    let payload = encode_request(method, url, headers, body, &options, limits)?;

    // `MODULES.md` §9: модуль запускает не более одного дочернего `awgm-fetch` одновременно.
    let _serial = FETCH_EXEC_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err("awgm-fetch cancelled".to_owned());
    }
    let deadline = Instant::now() + timeout;

    let mut command = Command::new(program);
    command
        .arg(SUBCOMMAND_REQUEST)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent_pid = std::process::id() as i32;
        // SAFETY: pre_exec вызывает только async-signal-safe системные вызовы prctl/getppid/_exit.
        // PR_SET_PDEATHSIG гарантирует SIGKILL для дочернего awgm-fetch при аварийной гибели
        // родительского процесса (включая SIGKILL при отдельной группе процессов), а повторная
        // проверка getppid закрывает гонку между fork() и prctl().
        unsafe {
            command.pre_exec(move || {
                let _ = prctl(PR_SET_PDEATHSIG, SIGKILL_NUM, PRCTL_ZERO, PRCTL_ZERO, PRCTL_ZERO);
                if getppid() != parent_pid {
                    _exit(1);
                }
                Ok(())
            });
        }
    }
    let mut child = command.spawn().map_err(|e| format!("awgm-fetch spawn: {e}"))?;

    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        terminate(&mut child);
        let _ = child.wait();
        return Err("awgm-fetch pipes unavailable".to_owned());
    };

    let (tx, rx) = mpsc::channel();
    let writer = {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut stdin = stdin;
            let result = stdin.write_all(&payload).and_then(|()| stdin.flush());
            drop(stdin);
            let _ = tx.send(Event::Stdin(result));
        })
    };
    let max_stdout = limits.stdout;
    let reader = {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut stdout = stdout;
            let mut out = Vec::new();
            let mut buf = [0u8; 8192];
            let result = loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break Ok(out),
                    Ok(n) => {
                        if out.len() + n > max_stdout {
                            break Err("awgm-fetch stdout too large".to_owned());
                        }
                        out.extend_from_slice(&buf[..n]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => break Err(format!("awgm-fetch stdout read: {}", e.kind())),
                }
            };
            let _ = tx.send(Event::Stdout(result));
        })
    };
    let errors = thread::spawn(move || {
        let mut stderr = stderr;
        let mut buf = [0u8; 4096];
        loop {
            match stderr.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = tx.send(Event::Stderr);
    });

    let mut stdin_done = false;
    let mut stdin_broken_pipe = false;
    let mut stderr_done = false;
    let mut stdout_bytes: Option<Vec<u8>> = None;
    let mut rejection: Option<String> = None;
    let mut exit: Option<ExitStatus> = None;
    let mut timed_out = false;
    let mut cancelled = false;

    loop {
        while let Ok(ev) = rx.try_recv() {
            handle_event(
                ev,
                &mut stdin_done,
                &mut stdin_broken_pipe,
                &mut stderr_done,
                &mut stdout_bytes,
                &mut rejection,
            );
        }
        if rejection.is_some() {
            break;
        }
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            cancelled = true;
            break;
        }
        if exit.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => exit = Some(status),
                Ok(None) => {}
                Err(e) => {
                    rejection = Some(format!("awgm-fetch wait: {}", e.kind()));
                    break;
                }
            }
        }
        if exit.is_some() && stdin_done && stderr_done && stdout_bytes.is_some() {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        let wait = (deadline - now).min(Duration::from_millis(10));
        match rx.recv_timeout(wait) {
            Ok(ev) => handle_event(
                ev,
                &mut stdin_done,
                &mut stdin_broken_pipe,
                &mut stderr_done,
                &mut stdout_bytes,
                &mut rejection,
            ),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    let mut final_status = exit;
    if final_status.is_none() {
        terminate(&mut child);
        match child.wait() {
            Ok(status) => final_status = Some(status),
            Err(e) => {
                if rejection.is_none() {
                    rejection = Some(format!("awgm-fetch wait: {}", e.kind()));
                }
            }
        }
    } else if timed_out || cancelled || rejection.is_some() {
        #[cfg(unix)]
        kill_group(child.id());
    }
    let _ = writer.join();
    let _ = reader.join();
    let _ = errors.join();

    if cancelled {
        return Err("awgm-fetch cancelled".to_owned());
    }
    if timed_out {
        return Err("awgm-fetch timed out".to_owned());
    }
    if let Some(err) = rejection {
        return Err(err);
    }
    let Some(status) = final_status else {
        return Err("awgm-fetch wait failed".to_owned());
    };
    if !status.success() {
        return Err(format_exit_error(status));
    }
    if stdin_broken_pipe {
        return Err("awgm-fetch stdin: broken pipe".to_owned());
    }
    let Some(bytes) = stdout_bytes else {
        return Err("awgm-fetch produced no response".to_owned());
    };
    parse_response(bytes, limits.response_head, limits.response_body)
}

fn format_exit_error(status: ExitStatus) -> String {
    match status.code() {
        Some(2) => "awgm-fetch rejected invalid request (code 2)".to_owned(),
        Some(10) => "awgm-fetch network error (code 10)".to_owned(),
        Some(14) => "awgm-fetch tls certificate verification failed (code 14)".to_owned(),
        Some(code) => format!("awgm-fetch exited with code {code}"),
        None => "awgm-fetch terminated by signal".to_owned(),
    }
}

fn handle_event(
    ev: Event,
    stdin_done: &mut bool,
    stdin_broken_pipe: &mut bool,
    stderr_done: &mut bool,
    stdout_bytes: &mut Option<Vec<u8>>,
    rejection: &mut Option<String>,
) {
    match ev {
        Event::Stdin(Ok(())) => *stdin_done = true,
        Event::Stdin(Err(e)) => {
            *stdin_done = true;
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                *stdin_broken_pipe = true;
            } else {
                *rejection = Some(format!("awgm-fetch stdin: {}", e.kind()));
            }
        }
        Event::Stdout(Ok(bytes)) => *stdout_bytes = Some(bytes),
        Event::Stdout(Err(err)) => *rejection = Some(err),
        Event::Stderr => *stderr_done = true,
    }
}

fn encode_request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    options: &RequestOptions<'_>,
    limits: Limits,
) -> Result<Vec<u8>, String> {
    if method.is_empty()
        || method.len() > MAX_METHOD_BYTES
        || !method.bytes().all(is_token_byte)
        || method.eq_ignore_ascii_case("CONNECT")
    {
        return Err("invalid request method".to_owned());
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err("invalid request url".to_owned());
    };
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || url.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'#')
    {
        return Err("invalid request url".to_owned());
    }
    if body.len() > limits.request_body {
        return Err("awgm-fetch request body too large".to_owned());
    }
    if let Some(max) = options.max_response_bytes
        && !(1..=MAX_RESPONSE_BODY_BYTES).contains(&max)
    {
        return Err("invalid awgm-fetch max response limit".to_owned());
    }
    if let Some(timeout_sec) = options.timeout_sec
        && !(1..=MAX_TIMEOUT_SEC).contains(&timeout_sec)
    {
        return Err("invalid awgm-fetch timeoutSec".to_owned());
    }
    let (interface, dns) = match (options.interface, options.dns.is_empty()) {
        (None, true) => (None, None),
        (Some(_), true) => return Err("interface requires dns".to_owned()),
        (None, false) => return Err("dns requires interface".to_owned()),
        (Some(raw_iface), false) => {
            validate_interface_name(raw_iface)?;
            let valid_dns = validate_dns_servers(options.dns)?;
            (Some(raw_iface), Some(valid_dns))
        }
    };
    let mut map = BTreeMap::new();
    let mut seen_lower = std::collections::BTreeSet::new();
    for &(name, value) in headers {
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return Err("invalid request header name".to_owned());
        }
        let lower = name.to_ascii_lowercase();
        if is_reserved_header(&lower) {
            return Err("reserved request header".to_owned());
        }
        if !seen_lower.insert(lower) {
            return Err("duplicate request header".to_owned());
        }
        if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err("invalid request header value".to_owned());
        }
        map.insert(name, value);
    }
    let mut payload = serde_json::to_vec(&FetchRequest {
        method,
        url,
        headers: map,
        body,
        max: options.max_response_bytes,
        timeout_sec: options.timeout_sec,
        interface,
        dns,
    })
    .map_err(|_| "cannot encode awgm-fetch request".to_owned())?;
    if payload.contains(&b'\n') || payload.contains(&b'\r') {
        return Err("awgm-fetch request must be single line".to_owned());
    }
    payload.push(b'\n');
    if payload.len() > limits.request_line {
        return Err("awgm-fetch request too large".to_owned());
    }
    Ok(payload)
}

fn is_reserved_header(lower: &str) -> bool {
    matches!(
        lower,
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "trailer"
            | "te"
            | "keep-alive"
            | "expect"
    ) || lower.starts_with("proxy-")
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn parse_response(
    mut bytes: Vec<u8>,
    max_head: usize,
    max_body: usize,
) -> Result<(u16, BTreeMap<String, String>, String), String> {
    let Some(nl) = bytes.iter().position(|&b| b == b'\n') else {
        return Err("invalid awgm-fetch response: missing header line".to_owned());
    };
    let head_bytes = &bytes[..nl];
    if head_bytes.is_empty() || head_bytes.len() > max_head {
        return Err("invalid awgm-fetch response header size".to_owned());
    }
    let head: FetchResponseHead = serde_json::from_slice(head_bytes).map_err(|e| {
        format!(
            "invalid awgm-fetch response header at line {} column {}",
            e.line(),
            e.column()
        )
    })?;
    if !(100..=599).contains(&head.status) {
        return Err("invalid awgm-fetch response status".to_owned());
    }
    let body_len = bytes.len() - (nl + 1);
    if body_len > max_body {
        return Err("awgm-fetch response body too large".to_owned());
    }
    bytes.drain(..=nl);
    let body = String::from_utf8(bytes)
        .map_err(|_| "invalid awgm-fetch response body encoding".to_owned())?;
    let headers = head
        .headers
        .into_iter()
        .map(|(name, value)| (name.to_ascii_lowercase(), value))
        .collect();
    Ok((head.status, headers, body))
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    kill_group(child.id());
    let _ = child.kill();
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    let Ok(pid) = i32::try_from(pid) else {
        return;
    };
    // SAFETY: kill(2) — системный вызов без требований к памяти; отрицательный pid адресует
    // только группу процессов, созданную для дочернего awgm-fetch через `process_group(0)`.
    unsafe {
        let _ = kill(-pid, 9);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use awgm_devkit::TmpDir;

    fn side(program: &Path, suffix: &str) -> PathBuf {
        let mut name = program.as_os_str().to_os_string();
        name.push(suffix);
        PathBuf::from(name)
    }

    fn script(tmp: &TmpDir, name: &str, body: &str) -> PathBuf {
        let path = tmp.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn responder(tmp: &TmpDir, name: &str, response: &[u8]) -> PathBuf {
        let path = script(
            tmp,
            name,
            "cat > \"$0.stdin\"\nprintf '%s\\n' \"$@\" > \"$0.argv\"\ncat \"$0.response\"",
        );
        fs::write(side(&path, ".response"), response).unwrap();
        path
    }

    #[test]
    fn contract_limits_match_modules_section_9() {
        assert_eq!(MAX_REQUEST_BODY_BYTES, 1_048_576);
        assert_eq!(DEFAULT_RESPONSE_BODY_BYTES, 1_048_576);
        assert_eq!(MAX_RESPONSE_BODY_BYTES, 16_777_216);
        assert_eq!(DEFAULT_TIMEOUT_SEC, 30);
        assert_eq!(MAX_TIMEOUT_SEC, 300);
    }

    #[test]
    fn protocol_roundtrip_uses_request_subcommand_single_line_stdin_and_two_part_stdout() {
        let tmp = TmpDir::new("transport-roundtrip");
        let program = responder(
            &tmp,
            "fake",
            b"{\"status\":201,\"headers\":{\"Content-Type\":\"application/json\",\"X-Test\":\"v\"}}\npong\nline2",
        );
        let secret = "Bearer top-secret-token";
        let body = "{\"hello\":\"мир\"}";
        let (status, headers, response_body) = request_with_program(
            &program,
            "POST",
            "https://api.example.test/v1/x?q=1",
            &[("Authorization", secret), ("Content-Type", "application/json")],
            body,
        )
        .unwrap();
        assert_eq!(status, 201);
        assert_eq!(
            headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(headers.get("x-test").map(String::as_str), Some("v"));
        assert_eq!(response_body, "pong\nline2");

        let argv = fs::read_to_string(side(&program, ".argv")).unwrap();
        assert_eq!(argv.trim(), "request");
        assert!(!argv.contains(secret));
        let stdin = fs::read_to_string(side(&program, ".stdin")).unwrap();
        assert!(stdin.ends_with('\n'));
        assert_eq!(stdin.lines().count(), 1);
        let request: serde_json::Value = serde_json::from_str(stdin.trim_end()).unwrap();
        assert_eq!(request["method"], "POST");
        assert_eq!(request["url"], "https://api.example.test/v1/x?q=1");
        assert_eq!(request["headers"]["Authorization"], secret);
        assert_eq!(request["headers"]["Content-Type"], "application/json");
        assert_eq!(request["body"], body);
        assert!(request.get("interface").is_none());
        assert!(request.get("dns").is_none());
        assert!(request.get("rejectPrivateIps").is_none());
        assert!(request.get("redirects").is_none());
    }

    #[test]
    fn request_options_encode_interface_and_dns_pair_without_reject_private_ips() {
        let tmp = TmpDir::new("transport-options");
        let program = responder(&tmp, "fake", b"{\"status\":200,\"headers\":{}}\nok");
        let dns = vec!["1.1.1.1".to_owned(), "2606:4700:4700::1111".to_owned()];
        let (status, _, body) = request_with_program_options(
            &program,
            "GET",
            "https://vpn-api.proton.me/vpn/v2/logicals",
            &[],
            "",
            RequestOptions {
                interface: Some("opkgtun10"),
                dns: &dns,
                max_response_bytes: Some(4 << 20),
                timeout_sec: Some(45),
            },
        )
        .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "ok");

        let stdin = fs::read_to_string(side(&program, ".stdin")).unwrap();
        let request: serde_json::Value = serde_json::from_str(stdin.trim_end()).unwrap();
        assert_eq!(request["interface"], "opkgtun10");
        assert_eq!(
            request["dns"],
            serde_json::json!(["1.1.1.1", "2606:4700:4700::1111"])
        );
        assert_eq!(request["max"], 4 << 20);
        assert_eq!(request["timeoutSec"], 45);
        assert!(request.get("rejectPrivateIps").is_none());
    }

    #[test]
    fn partial_or_invalid_interface_dns_route_rejected_before_spawn() {
        let tmp = TmpDir::new("transport-bad-route");
        let program = script(&tmp, "mark", "touch \"$0.marker\"");
        let marker = side(&program, ".marker");

        let dns_ok = vec!["1.1.1.1".to_owned()];
        let err_iface_only = request_with_program_options(
            &program,
            "GET",
            "https://vpn-api.proton.me/",
            &[],
            "",
            RequestOptions {
                interface: Some("opkgtun10"),
                dns: &[],
                ..RequestOptions::default()
            },
        )
        .unwrap_err();
        assert!(err_iface_only.contains("dns"), "{err_iface_only}");

        let err_dns_only = request_with_program_options(
            &program,
            "GET",
            "https://vpn-api.proton.me/",
            &[],
            "",
            RequestOptions {
                interface: None,
                dns: &dns_ok,
                ..RequestOptions::default()
            },
        )
        .unwrap_err();
        assert!(err_dns_only.contains("interface"), "{err_dns_only}");

        for bad in ["", ".", "..", "eth 0", "eth/0", "eth\n0", "0123456789abcdef"] {
            let err = request_with_program_options(
                &program,
                "GET",
                "https://example.test/",
                &[],
                "",
                RequestOptions {
                    interface: Some(bad),
                    dns: &dns_ok,
                    ..RequestOptions::default()
                },
            )
            .unwrap_err();
            assert!(err.contains("invalid interface"), "{bad:?}: {err}");
        }

        for bad_dns in [
            "",
            "dns.google",
            "1.1.1.1:53",
            "999.1.1.1",
            "fe80::1%eth0",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "ff02::1",
        ] {
            let dns_bad = vec![bad_dns.to_owned()];
            let err = request_with_program_options(
                &program,
                "GET",
                "https://example.test/",
                &[],
                "",
                RequestOptions {
                    interface: Some("eth0"),
                    dns: &dns_bad,
                    ..RequestOptions::default()
                },
            )
            .unwrap_err();
            assert!(err.contains("dns"), "{bad_dns:?}: {err}");
        }

        assert!(!marker.exists());
    }

    #[test]
    fn http_error_status_is_returned_as_success() {
        let tmp = TmpDir::new("transport-http-error");
        let program = responder(
            &tmp,
            "fake",
            b"{\"status\":429,\"headers\":{\"Retry-After\":\"5\"}}\nslow down",
        );
        let (status, headers, body) =
            request_with_program(&program, "GET", "https://example.test/", &[], "").unwrap();
        assert_eq!(status, 429);
        assert_eq!(headers.get("retry-after").map(String::as_str), Some("5"));
        assert_eq!(body, "slow down");
    }

    #[test]
    fn exit_codes_2_10_14_are_mapped_without_echoing_child_output() {
        let tmp = TmpDir::new("transport-exit-codes");
        for (code, expected) in [
            (2, "code 2"),
            (10, "code 10"),
            (14, "code 14"),
            (7, "code 7"),
        ] {
            let program = script(
                &tmp,
                &format!("fail_{code}"),
                &format!(
                    "cat > \"$0.stdin\"\n\
                     printf '%s\\n%s' '{{\"status\":200,\"headers\":{{}}}}' 'response-secret'\n\
                     printf '%s' 'stderr-secret header-secret body-secret' >&2\n\
                     exit {code}"
                ),
            );
            let err = request_with_program(
                &program,
                "POST",
                "https://example.test/",
                &[("Authorization", "header-secret")],
                "body-secret",
            )
            .unwrap_err();
            assert!(err.contains(expected), "{code}: {err}");
            for secret in [
                "header-secret",
                "body-secret",
                "response-secret",
                "stderr-secret",
            ] {
                assert!(!err.contains(secret), "{code}: {err}");
            }
        }
    }

    #[test]
    fn malformed_or_invalid_responses_are_rejected() {
        let tmp = TmpDir::new("transport-malformed");
        let program = responder(&tmp, "fake", b"placeholder");
        let cases: &[&[u8]] = &[
            b"not json",
            b"{\"status\":200,\"headers\":{}}",
            b"{\"status\":0,\"headers\":{}}\n",
            b"{\"status\":99,\"headers\":{}}\n",
            b"{\"status\":600,\"headers\":{}}\n",
            b"{\"status\":\"200\",\"headers\":{}}\n",
            b"{\"status\":200,\"headers\":{},\"extra\":1}\nok",
            b"{\"status\":200,\"headers\":{}}\n\xff\xfe",
            b"{\"status\":200,\"headers\":{},\"body\":\"response-secret\"}\n",
        ];
        for bad in cases {
            fs::write(side(&program, ".response"), bad).unwrap();
            let err = request_with_program(&program, "GET", "https://example.test/", &[], "")
                .unwrap_err();
            assert!(!err.is_empty(), "{bad:?}");
            assert!(!err.contains("response-secret"), "{err}");
        }
    }

    #[test]
    fn invalid_requests_are_rejected_before_spawn() {
        let tmp = TmpDir::new("transport-invalid-request");
        let program = script(&tmp, "mark", "touch \"$0.marker\"");
        let marker = side(&program, ".marker");
        let secret = "secret-value";

        let checks = [
            request_with_program(&program, "", "https://example.test/", &[], secret),
            request_with_program(&program, "CONNECT", "https://example.test/", &[], secret),
            request_with_program(&program, "GET", "http://example.test/", &[], secret),
            request_with_program(&program, "GET", "https://example.test/#frag", &[], secret),
            request_with_program(&program, "GET", "https://user:pass@example.test/", &[], secret),
            request_with_program(
                &program,
                "GET",
                "https://example.test/",
                &[("Host", "evil.test")],
                secret,
            ),
            request_with_program(
                &program,
                "GET",
                "https://example.test/",
                &[("Proxy-Authorization", secret)],
                secret,
            ),
            request_with_program(
                &program,
                "GET",
                "https://example.test/",
                &[("X-Test", "a\r\nb")],
                secret,
            ),
            request_with_program(
                &program,
                "GET",
                "https://example.test/",
                &[("X-Test", secret), ("x-test", "other")],
                secret,
            ),
            request_with_program(&program, "GET", "https://example.test/", &[("", secret)], secret),
            request_with_program_options(
                &program,
                "GET",
                "https://example.test/",
                &[],
                "",
                RequestOptions {
                    max_response_bytes: Some(0),
                    ..RequestOptions::default()
                },
            ),
            request_with_program_options(
                &program,
                "GET",
                "https://example.test/",
                &[],
                "",
                RequestOptions {
                    max_response_bytes: Some(MAX_RESPONSE_BODY_BYTES + 1),
                    ..RequestOptions::default()
                },
            ),
            request_with_program_options(
                &program,
                "GET",
                "https://example.test/",
                &[],
                "",
                RequestOptions {
                    timeout_sec: Some(0),
                    ..RequestOptions::default()
                },
            ),
            request_with_program_options(
                &program,
                "GET",
                "https://example.test/",
                &[],
                "",
                RequestOptions {
                    timeout_sec: Some(301),
                    ..RequestOptions::default()
                },
            ),
        ];
        for result in checks {
            let err = result.unwrap_err();
            assert!(!err.is_empty());
            assert!(!err.contains(secret), "{err}");
        }
        assert!(
            !marker.exists(),
            "программа не должна запускаться на неверном запросе"
        );
    }

    #[test]
    fn request_limit_allows_exact_and_rejects_one_byte_over() {
        let tmp = TmpDir::new("transport-request-limit");
        let program = responder(&tmp, "fake", b"{\"status\":204,\"headers\":{}}\n");
        let headers = BTreeMap::from([("Authorization", "Bearer x")]);
        let exact = serde_json::to_vec(&FetchRequest {
            method: "POST",
            url: "https://example.test/x",
            headers,
            body: "тело",
            max: None,
            timeout_sec: None,
            interface: None,
            dns: None,
        })
        .unwrap()
        .len()
            + 1;
        let limits = Limits {
            request_body: 1024,
            request_line: exact,
            response_head: 1024,
            response_body: 1024,
            stdout: 2048,
        };
        let response = request_with(
            &program,
            "POST",
            "https://example.test/x",
            &[("Authorization", "Bearer x")],
            "тело",
            ExecCfg {
                options: RequestOptions::default(),
                timeout: Duration::from_secs(5),
                limits,
            },
        )
        .unwrap();
        assert_eq!(response.0, 204);

        let err = request_with(
            &program,
            "POST",
            "https://example.test/x",
            &[("Authorization", "Bearer x")],
            "тело",
            ExecCfg {
                options: RequestOptions::default(),
                timeout: Duration::from_secs(5),
                limits: Limits {
                    request_line: exact - 1,
                    ..limits
                },
            },
        )
        .unwrap_err();
        assert!(err.contains("request too large"), "{err}");
    }

    #[test]
    fn response_body_and_stdout_limits_are_enforced() {
        let tmp = TmpDir::new("transport-response-limit");
        let response = b"{\"status\":200,\"headers\":{}}\n0123456789";
        let program = responder(&tmp, "fake", response);
        let limits = Limits {
            request_body: 1024,
            request_line: 2048,
            response_head: 1024,
            response_body: 10,
            stdout: response.len(),
        };
        let got = request_with(
            &program,
            "GET",
            "https://example.test/",
            &[],
            "",
            ExecCfg {
                options: RequestOptions::default(),
                timeout: Duration::from_secs(5),
                limits,
            },
        )
        .unwrap();
        assert_eq!(got.2, "0123456789");

        let err = request_with(
            &program,
            "GET",
            "https://example.test/",
            &[],
            "",
            ExecCfg {
                options: RequestOptions::default(),
                timeout: Duration::from_secs(5),
                limits: Limits {
                    response_body: 9,
                    ..limits
                },
            },
        )
        .unwrap_err();
        assert!(err.contains("body too large"), "{err}");

        let err = request_with(
            &program,
            "GET",
            "https://example.test/",
            &[],
            "",
            ExecCfg {
                options: RequestOptions::default(),
                timeout: Duration::from_secs(5),
                limits: Limits {
                    stdout: response.len() - 1,
                    ..limits
                },
            },
        )
        .unwrap_err();
        assert!(err.contains("stdout too large"), "{err}");
    }

    #[test]
    fn deadline_kills_and_reaps_process_group() {
        let tmp = TmpDir::new("transport-timeout");
        let program = script(
            &tmp,
            "hang",
            "echo $$ > \"$0.pid\"\nsleep 10 &\necho $! > \"$0.child\"\nwait",
        );
        let err = request_with(
            &program,
            "GET",
            "https://example.test/",
            &[],
            "",
            ExecCfg {
                options: RequestOptions::default(),
                timeout: Duration::from_millis(150),
                limits: default_limits(None),
            },
        )
        .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        let pid: u32 = fs::read_to_string(side(&program, ".pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            !Path::new("/proc").join(pid.to_string()).exists(),
            "процесс не очищен"
        );
    }

    #[test]
    fn awgm_fetch_env_takes_precedence_and_fails_closed_without_path_fallback() {
        let tmp = TmpDir::new("transport-fetch-env");
        let bin = tmp.join("bin");
        fs::create_dir(&bin).unwrap();
        let path_exe = bin.join(FETCH_BINARY);
        fs::write(&path_exe, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path_exe, fs::Permissions::from_mode(0o755)).unwrap();

        let custom = tmp.join("custom-fetch");
        fs::write(&custom, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&custom, fs::Permissions::from_mode(0o755)).unwrap();

        // Валидная AWGM_FETCH выбирается приоритетно.
        assert_eq!(
            find_fetch_program_from(Some(custom.as_os_str()), Some(bin.as_os_str())),
            Some(custom.clone())
        );
        // Пустая/несуществующая/неисполняемая/относительная AWGM_FETCH — отказ без отката на PATH.
        assert_eq!(
            find_fetch_program_from(Some(OsStr::new("")), Some(bin.as_os_str())),
            None
        );
        let missing = tmp.join("missing-fetch");
        assert_eq!(
            find_fetch_program_from(Some(missing.as_os_str()), Some(bin.as_os_str())),
            None
        );
        assert_eq!(
            find_fetch_program_from(Some(OsStr::new("relative/awgm-fetch")), Some(bin.as_os_str())),
            None
        );
        // Без AWGM_FETCH используется абсолютный каталог PATH.
        assert_eq!(
            find_fetch_program_from(None, Some(bin.as_os_str())),
            Some(path_exe.clone())
        );

        let no_exec = tmp.join("noexec");
        fs::create_dir(&no_exec).unwrap();
        let plain = no_exec.join(FETCH_BINARY);
        fs::write(&plain, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find_fetch_program_from(None, Some(no_exec.as_os_str())), None);
        assert_eq!(
            find_fetch_program_from(None, Some(Path::new("relative/bin").as_os_str())),
            None
        );
    }

    #[test]
    fn large_stdin_and_stdout_do_not_deadlock() {
        let tmp = TmpDir::new("transport-duplex");
        let request_body = "x".repeat(200_000);
        let mut response = b"{\"status\":200,\"headers\":{\"X-Test\":\"v\"}}\n".to_vec();
        response.extend_from_slice("z".repeat(200_000).as_bytes());
        let program = script(
            &tmp,
            "duplex",
            "cat \"$0.response\"\ncat > \"$0.stdin\"\nprintf '%s\\n' \"$@\" > \"$0.argv\"",
        );
        fs::write(side(&program, ".response"), response).unwrap();
        let (status, _, response_body) =
            request_with_program(&program, "POST", "https://example.test/", &[], &request_body)
                .unwrap();
        assert_eq!(status, 200);
        assert_eq!(response_body.len(), 200_000);
        let captured = fs::read_to_string(side(&program, ".stdin")).unwrap();
        let request: serde_json::Value = serde_json::from_str(captured.trim_end()).unwrap();
        assert_eq!(request["body"].as_str().unwrap().len(), 200_000);
    }

    #[test]
    fn early_exit_code_2_wins_over_broken_pipe_on_large_stdin() {
        let tmp = TmpDir::new("transport-early-exit");
        let program = script(&tmp, "reject_fast", "exit 2");
        let large_body = "x".repeat(256_000);
        let err = request_with_program(
            &program,
            "POST",
            "https://example.test/",
            &[("Authorization", "Bearer top-secret")],
            &large_body,
        )
        .unwrap_err();
        assert!(err.contains("code 2"), "{err}");
        assert!(!err.contains("top-secret"), "{err}");
    }

    #[test]
    fn concurrent_requests_are_serialized_to_single_child_process() {
        let tmp = TmpDir::new("transport-serial");
        let lock_dir = tmp.join("active.lock");
        let overlap_marker = tmp.join("overlap");
        let program = script(
            &tmp,
            "serial",
            &format!(
                "cat > /dev/null\n\
                 if ! mkdir '{}' 2>/dev/null; then touch '{}'; fi\n\
                 sleep 0.05\n\
                 rmdir '{}' 2>/dev/null || true\n\
                 printf '{{\"status\":200,\"headers\":{{}}}}\\nok'",
                lock_dir.display(),
                overlap_marker.display(),
                lock_dir.display(),
            ),
        );
        let p1 = program.clone();
        let p2 = program.clone();
        let t1 = thread::spawn(move || request_with_program(&p1, "GET", "https://example.test/1", &[], ""));
        let t2 = thread::spawn(move || request_with_program(&p2, "GET", "https://example.test/2", &[], ""));
        assert_eq!(t1.join().unwrap().unwrap().0, 200);
        assert_eq!(t2.join().unwrap().unwrap().0, 200);
        assert!(!overlap_marker.exists(), "одновременно работало более одного процесса awgm-fetch");
    }

    #[test]
    fn regression_fetch_route_deserialize_is_fail_closed() {
        let valid: FetchRoute =
            serde_json::from_str(r#"{"ifname":"opkgtun10","dns":["1.1.1.1","2606:4700:4700::1111"]}"#)
                .expect("валидный маршрут");
        assert_eq!(valid.ifname, "opkgtun10");
        assert_eq!(valid.dns, vec!["1.1.1.1", "2606:4700:4700::1111"]);

        let alias: FetchRoute =
            serde_json::from_str(r#"{"interface":"wg0","dns":["9.9.9.9"]}"#)
                .expect("алиас interface");
        assert_eq!(alias.ifname, "wg0");

        for bad in [
            r#"{"ifname":"opkgtun10","dns":[]}"#,
            r#"{"ifname":"","dns":["1.1.1.1"]}"#,
            r#"{"ifname":"..","dns":["1.1.1.1"]}"#,
            r#"{"ifname":"opkgtun10","dns":["0.0.0.0"]}"#,
            r#"{"ifname":"opkgtun10","dns":["::"]}"#,
            r#"{"ifname":"opkgtun10","dns":["224.0.0.1"]}"#,
            r#"{"ifname":"opkgtun10","dns":["ff02::1"]}"#,
            r#"{"ifname":"opkgtun10","dns":["1.1.1.1"],"unknown":true}"#,
        ] {
            assert!(
                serde_json::from_str::<FetchRoute>(bad).is_err(),
                "невалидный маршрут обязан отклоняться fail-closed: {bad}"
            );
        }
    }

    #[test]
    fn regression_cancel_flag_terminates_and_reaps_inflight_child_promptly() {
        let tmp = TmpDir::new("transport-cancel");
        let program = script(
            &tmp,
            "hang-cancel",
            "echo $$ > \"$0.pid\"\nsleep 15 &\nwait",
        );
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let cancel_trigger = cancel.clone();
        let pid_file = side(&program, ".pid");
        let flipper = thread::spawn(move || {
            for _ in 0..100 {
                if pid_file.exists() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            cancel_trigger.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let err = request_with_program_options_cancel(
            &program,
            "GET",
            "https://example.test/",
            &[],
            "",
            RequestOptions::default(),
            Some(cancel.as_ref()),
        )
        .unwrap_err();
        flipper.join().unwrap();
        assert!(err.contains("cancelled"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "отмена заняла слишком много времени: {:?}",
            started.elapsed()
        );
        let pid: u32 = fs::read_to_string(side(&program, ".pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            !Path::new("/proc").join(pid.to_string()).exists(),
            "дочерний процесс не очищен после отмены"
        );
    }

    #[test]
    fn regression_large_response_over_4_mib_roundtrips_zero_copy() {
        let tmp = TmpDir::new("transport-large-4mib");
        let body_len = (4 << 20) + 512 * 1024;
        let payload_path = tmp.join("resp.bin");
        let mut raw = Vec::with_capacity(body_len + 64);
        raw.extend_from_slice(b"{\"status\":200,\"headers\":{\"X-Size\":\"large\"}}\n");
        raw.resize(raw.len() + body_len, b'a');
        fs::write(&payload_path, &raw).unwrap();
        let program = script(
            &tmp,
            "large",
            &format!("cat > /dev/null\ncat '{}'", payload_path.display()),
        );
        let (status, headers, body) = request_with_program_options(
            &program,
            "GET",
            "https://example.test/logicals",
            &[],
            "",
            RequestOptions {
                max_response_bytes: Some(MAX_RESPONSE_BODY_BYTES),
                timeout_sec: Some(60),
                ..RequestOptions::default()
            },
        )
        .expect("ответ > 4 МиБ должен успешно приниматься при лимите 16 МиБ");
        assert_eq!(status, 200);
        assert_eq!(headers.get("x-size").map(String::as_str), Some("large"));
        assert_eq!(body.len(), body_len);
    }
}
