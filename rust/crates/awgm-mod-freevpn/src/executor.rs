//! Внешний долгоживущий исполнитель модуля `freevpn` (`AWGM_MODULE_DIR/bin/awgm-firefox`).
//!
//! Контракт `MODULES.md` §3/§4/§8:
//! - аргументы запуска строго `["--ready-fd", "3"]`, без конфигурации и секретов;
//! - окружение очищено (`AWGM_MODULE_DIR`, `AWGM_RUN_DIR`, `TMPDIR`);
//! - корень модуля фиксируется по открытому `dirfd` и `(dev, ino)` (поддерживается прямой
//!   каталог и доверенная ссылка ядра `<modules>/freevpn/current -> <version>`);
//! - конфигурация передаётся одной строкой JSON (≤ 256 КиБ) в `stdin` с немедленным
//!   затиранием буфера;
//! - готовность определяется строго по одному байту `'1'` + EOF на `--ready-fd 3`
//!   и живому процессу (без опроса порта/сокета/лога);
//! - `stderr` потоково санитизируется (удаление ANSI/управляющих, редактирование
//!   секретов конфига, `Bearer`/`Basic`/`Hawk`/`Cookie`, userinfo и 44-символьных
//!   base64-ключей) и пересылается в журнал ядра (`I firefox: ...`);
//! - остановка закрывает `stdin`, отправляет `SIGTERM` (до `2.8 с`, при остановке модуля
//!   до `1.5 с`), затем `SIGKILL` + reap; группа процесса модуля сохраняется.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use awgm_store::StoreHandle;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::pipe;
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use zeroize::Zeroize;

use crate::error::FreeVpnError;
use crate::ffvpn::error_message_ru;

#[cfg(unix)]
const READY_FD: i32 = 3;

#[cfg(unix)]
const SIGTERM: i32 = 15;

/// Предел длины одной пересылаемой строки stderr исполнителя (MODULES.md §1, предел ядра 4096 Б).
const MAX_STDERR_LINE_BYTES: usize = 512;

/// Предел ожидания короткого чтения `{"error":"..."}` из stdout после отказа по `--ready-fd`.
const ERROR_STDOUT_READ_TIMEOUT: Duration = Duration::from_millis(250);

/// Предел старта исполнителя (покрывает общий 18-секундный бюджет авторизации FxA/Guardian
/// в исполнителе внутри 60-секундного лимита ядра, `MODULES.md` §4).
const START_TIMEOUT: Duration = Duration::from_secs(25);

/// Предел ожидания мягкого завершения дочернего процесса после `SIGTERM` перед `SIGKILL`
/// (укладывается в 5-секундный бюджет остановки модуля в ядре, `MODULES.md` §4).
const CHILD_TERM_GRACE: Duration = Duration::from_millis(2800);

/// Ускоренный предел завершения дочернего процесса при остановке самого модуля,
/// чтобы прерывание фонового `restore` всегда укладывалось в 5-секундный лимит ядра.
const SHUTDOWN_TERM_GRACE: Duration = Duration::from_millis(1500);

// SAFETY: объявления стандартных POSIX/Linux системных вызовов из libc с точными сигнатурами ABI.
#[cfg(unix)]
unsafe extern "C" {
    fn dup(oldfd: i32) -> i32;
    fn dup2(oldfd: i32, newfd: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn geteuid() -> u32;
    #[cfg(target_os = "linux")]
    fn openat(dirfd: i32, pathname: *const std::ffi::c_char, flags: i32, ...) -> i32;
    #[cfg(target_os = "linux")]
    fn readlinkat(
        dirfd: i32,
        pathname: *const std::ffi::c_char,
        buf: *mut u8,
        bufsiz: usize,
    ) -> isize;
}

#[cfg(target_os = "linux")]
const AT_FDCWD: i32 = -100;
#[cfg(target_os = "linux")]
const O_RDONLY: i32 = 0;
#[cfg(target_os = "linux")]
const O_CLOEXEC: i32 = 0x80000;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const O_DIRECTORY: i32 = 0x4000;
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const O_DIRECTORY: i32 = 0x10000;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const O_NOFOLLOW: i32 = 0x8000;
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const O_NOFOLLOW: i32 = 0x20000;
#[cfg(all(target_os = "linux", any(target_arch = "mips", target_arch = "mips64")))]
const O_NONBLOCK: i32 = 0x80;
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "mips", target_arch = "mips64"))
))]
const O_NONBLOCK: i32 = 0x800;

fn zeroize_json_value(value: &mut Value) {
    match value {
        Value::String(s) => s.zeroize(),
        Value::Array(items) => {
            for item in items {
                zeroize_json_value(item);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                zeroize_json_value(v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[cfg(unix)]
fn current_euid() -> u32 {
    // SAFETY: geteuid(2) не принимает указателей и всегда возвращает корректный uid_t.
    unsafe { geteuid() }
}

#[cfg(unix)]
fn ensure_fd_above_ready(mut file: std::fs::File) -> std::io::Result<std::fs::File> {
    let mut held = Vec::new();
    while file.as_raw_fd() <= READY_FD {
        let next = file.try_clone()?;
        held.push(file);
        file = next;
    }
    drop(held);
    Ok(file)
}

#[cfg(unix)]
fn create_ready_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let (read, write) = std::io::pipe()?;
    let read: OwnedFd = read.into();
    let mut write: OwnedFd = write.into();
    // Гарантируем write_fd >= READY_FD даже при закрытых 0/1/2, удерживая промежуточные
    // дескрипторы до получения номера >= 3, чтобы настройка stdio до pre_exec не затёрла канал.
    let mut held = Vec::new();
    while write.as_raw_fd() < READY_FD {
        let next = write.try_clone()?;
        held.push(write);
        write = next;
    }
    drop(held);
    Ok((read, write))
}

#[cfg(unix)]
async fn read_ready_signal(ready_rx: &mut pipe::Receiver) -> std::io::Result<bool> {
    let mut got = [0u8; 2];
    let mut len = 0usize;
    loop {
        let n = ready_rx.read(&mut got[len..]).await?;
        if n == 0 {
            return Ok(len == 1 && got[0] == b'1');
        }
        len += n;
        if len >= 2 {
            // Контракт MODULES.md §3: ровно один байт '1' до EOF; лишние байты — нарушение протокола.
            return Ok(false);
        }
    }
}

#[cfg(unix)]
fn drain_stdout_line_nonblocking(stdout: &mut pipe::Receiver) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 512];
    loop {
        if buf.len() >= 8192 {
            break;
        }
        let room = (8192 - buf.len()).min(tmp.len());
        match stdout.try_read(&mut tmp[..room]) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.contains(&b'\n') {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => return None,
        }
    }
    if buf.is_empty() {
        return None;
    }
    if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
        buf.truncate(pos);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Some(buf)
}

fn is_valid_static_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(unix)]
async fn read_error_code_from_stdout(stdout: &mut pipe::Receiver) -> Option<String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 512];
    let read_fut = async {
        loop {
            if buf.len() >= 8192 {
                break;
            }
            let room = (8192 - buf.len()).min(tmp.len());
            match stdout.read(&mut tmp[..room]).await {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.contains(&b'\n') {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    };
    let _ = timeout(ERROR_STDOUT_READ_TIMEOUT, read_fut).await;
    if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
        buf.truncate(pos);
    }
    let msg: Value = serde_json::from_slice(&buf).ok()?;
    let code = msg["error"].as_str()?;
    is_valid_static_code(code).then(|| code.to_owned())
}

fn filter_ready_info(line: &[u8]) -> Option<Value> {
    let msg: Value = serde_json::from_slice(line).ok()?;
    if msg.get("ready").is_some_and(|v| v != true) {
        return None;
    }
    let mut info = msg.get("info")?.clone();
    // Никогда не возвращаем пути, аргументы командной строки или секреты.
    info.as_object_mut()?.retain(|key, _| {
        matches!(
            key.as_str(),
            "listen"
                | "socks5_host"
                | "socks5_port"
                | "http_connect_host"
                | "http_connect_port"
                | "transport"
        )
    });
    Some(info)
}

fn is_secret_key_name(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "pass",
        "private",
        "preshared",
        "seed",
        "key",
        "auth",
        "cookie",
        "credential",
        "conf",
        "bearer",
        "oauth",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn collect_config_secrets_inner(value: &Value, inside_secret: bool, out: &mut Vec<String>) {
    const MAX_SECRET_PATTERNS: usize = 64;
    if out.len() >= MAX_SECRET_PATTERNS {
        return;
    }
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                collect_config_secrets_inner(v, inside_secret || is_secret_key_name(k), out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_config_secrets_inner(item, inside_secret, out);
            }
        }
        Value::String(s) if inside_secret => {
            let trimmed = s.trim();
            if trimmed.len() >= 4 && !trimmed.contains('\n') && !trimmed.contains('\r') {
                if !out.iter().any(|existing| existing == trimmed)
                    && out.len() < MAX_SECRET_PATTERNS
                {
                    out.push(trimmed.to_owned());
                }
            } else {
                for line in s.lines() {
                    let line = line.trim();
                    if let Some((lhs, rhs)) = line.split_once('=')
                        && is_secret_key_name(lhs.trim())
                    {
                        let rhs = rhs.trim();
                        if rhs.len() >= 4
                            && !out.iter().any(|existing| existing == rhs)
                            && out.len() < MAX_SECRET_PATTERNS
                        {
                            out.push(rhs.to_owned());
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn collect_config_secrets(config: &Value) -> Vec<String> {
    let mut secrets = Vec::new();
    collect_config_secrets_inner(config, false, &mut secrets);
    // Сначала более длинные подстроки, чтобы частичная замена не оставила хвост секрета.
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets
}

fn strip_ansi_and_controls(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len().min(MAX_STDERR_LINE_BYTES));
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i < bytes.len() && bytes[i] == b'[' {
                i += 1;
                while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            } else if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap_or(' ');
        i += ch.len_utf8();
        if ch.is_control() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

fn is_value_delim(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(b, b',' | b';' | b'&' | b'"' | b'\'' | b'}' | b']' | b')')
}

fn redact_labeled_secrets(mut text: String) -> String {
    const LABELS: &[&str] = &[
        "authorization:",
        "proxy-authorization:",
        "set-cookie:",
        "cookie:",
        "bearer ",
        "basic ",
        "hawk ",
        "privatekey",
        "private_key",
        "presharedkey",
        "preshared_key",
        "access_token",
        "refresh_token",
        "session_token",
        "proxypass",
        "api_key",
        "apikey",
        "password",
        "passwd",
        "secret",
        "token",
        "mac",
    ];
    let mut lower = text.to_ascii_lowercase();
    let mut offset = 0usize;
    while offset < lower.len() {
        let mut best: Option<(usize, usize, bool)> = None;
        for &label in LABELS {
            if let Some(rel) = lower[offset..].find(label) {
                let pos = offset + rel;
                let has_sep = label.ends_with(':') || label.ends_with(' ');
                if best.is_none_or(|(bpos, _, _)| pos < bpos) {
                    best = Some((pos, label.len(), has_sep));
                }
            }
        }
        let Some((pos, len, has_sep)) = best else {
            break;
        };
        let bytes = text.as_bytes();
        let mut val_start = pos + len;
        if !has_sep {
            while val_start < bytes.len() && matches!(bytes[val_start], b'"' | b'\'' | b' ') {
                val_start += 1;
            }
            if val_start >= bytes.len() || !matches!(bytes[val_start], b'=' | b':') {
                offset = pos + len;
                continue;
            }
            val_start += 1;
        }
        while val_start < bytes.len() && matches!(bytes[val_start], b' ' | b'"' | b'\'') {
            val_start += 1;
        }
        if lower[val_start..].starts_with("bearer ") {
            val_start += "bearer ".len();
        } else if lower[val_start..].starts_with("basic ") {
            val_start += "basic ".len();
        } else if lower[val_start..].starts_with("hawk ") {
            val_start += "hawk ".len();
        }
        if text[val_start..].starts_with("[redacted]") {
            offset = val_start + "[redacted]".len();
            continue;
        }
        let mut val_end = val_start;
        while val_end < bytes.len() && !is_value_delim(bytes[val_end]) {
            val_end += 1;
        }
        if val_end > val_start && &text[val_start..val_end] != "[redacted]" {
            text.replace_range(val_start..val_end, "[redacted]");
            lower = text.to_ascii_lowercase();
            offset = val_start + "[redacted]".len();
        } else {
            offset = val_end.max(pos + len);
        }
    }
    text
}

fn redact_url_userinfo(mut text: String) -> String {
    let mut search_from = 0usize;
    while let Some(rel) = text[search_from..].find("://") {
        let auth_start = search_from + rel + 3;
        let rest = &text[auth_start..];
        let auth_end = rest
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\''))
            .unwrap_or(rest.len());
        if let Some(at_rel) = rest[..auth_end].rfind('@') {
            let at_abs = auth_start + at_rel;
            if &text[auth_start..at_abs] != "[redacted]" {
                text.replace_range(auth_start..at_abs, "[redacted]");
                search_from = auth_start + "[redacted]".len() + 1;
                continue;
            }
        }
        search_from = auth_start + auth_end;
    }
    text
}

fn is_base64_32byte_key_token(token: &str) -> bool {
    token.len() == 44
        && token.ends_with('=')
        && token.as_bytes()[..43]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_'))
}

fn redact_base64_keys(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = None;
    for (idx, ch) in text.char_indices() {
        let is_tok = ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '=' | '-' | '_');
        match (start, is_tok) {
            (None, true) => start = Some(idx),
            (Some(s), false) => {
                let tok = &text[s..idx];
                if is_base64_32byte_key_token(tok) {
                    out.push_str("[redacted]");
                } else {
                    out.push_str(tok);
                }
                out.push(ch);
                start = None;
            }
            (None, false) => out.push(ch),
            (Some(_), true) => {}
        }
    }
    if let Some(s) = start {
        let tok = &text[s..];
        if is_base64_32byte_key_token(tok) {
            out.push_str("[redacted]");
        } else {
            out.push_str(tok);
        }
    }
    out
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn sanitize_stderr_line(raw: &[u8], config_secrets: &[String]) -> Option<String> {
    let lossy = String::from_utf8_lossy(raw);
    let mut clean = strip_ansi_and_controls(&lossy);
    if clean.is_empty() {
        return None;
    }
    for secret in config_secrets {
        if !secret.is_empty() && clean.contains(secret.as_str()) {
            clean = clean.replace(secret.as_str(), "[redacted]");
        }
    }
    clean = redact_url_userinfo(clean);
    clean = redact_labeled_secrets(clean);
    clean = redact_base64_keys(&clean);
    let clean = truncate_utf8(clean.trim(), MAX_STDERR_LINE_BYTES).trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

async fn forward_stderr_stream<R, F>(
    kind: String,
    mut reader: R,
    mut secrets: Vec<String>,
    mut emit: F,
) where
    R: AsyncRead + Unpin,
    F: FnMut(&str, &str),
{
    let mut chunk = [0u8; 1024];
    let mut line = Vec::with_capacity(MAX_STDERR_LINE_BYTES);
    let mut overflow = false;
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                for &b in &chunk[..n] {
                    if b == b'\n' {
                        if let Some(sanitized) = sanitize_stderr_line(&line, &secrets) {
                            emit(&kind, &sanitized);
                        }
                        line.clear();
                        overflow = false;
                    } else if !overflow {
                        if line.len() < MAX_STDERR_LINE_BYTES * 2 {
                            line.push(b);
                        } else {
                            overflow = true;
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    if !line.is_empty()
        && let Some(sanitized) = sanitize_stderr_line(&line, &secrets)
    {
        emit(&kind, &sanitized);
    }
    for s in &mut secrets {
        s.zeroize();
    }
}

struct StderrTask(Option<JoinHandle<()>>);

impl StderrTask {
    fn into_inner(mut self) -> Option<JoinHandle<()>> {
        self.0.take()
    }
}

impl Drop for StderrTask {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

fn spawn_stderr_forwarder(
    kind: String,
    stderr: tokio::process::ChildStderr,
    secrets: Vec<String>,
    post_ready_error: Arc<StdMutex<Option<String>>>,
) -> StderrTask {
    StderrTask(Some(tokio::spawn(async move {
        forward_stderr_stream(kind, stderr, secrets, |k, line| {
            if let Some(rest) = line.strip_prefix("post_ready_error:") {
                let code = rest.trim();
                if is_valid_static_code(code) {
                    *post_ready_error.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(code.to_owned());
                }
            }
            crate::log::info(format_args!("{k}: {line}"));
        })
        .await;
    })))
}

#[cfg(test)]
static TEST_SPAWN_LOCK: StdMutex<()> = StdMutex::new(());
#[cfg(test)]
fn spawn_child(cmd: &mut Command) -> std::io::Result<Child> {
    let _guard = TEST_SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    cmd.spawn()
}
#[cfg(not(test))]
fn spawn_child(cmd: &mut Command) -> std::io::Result<Child> {
    cmd.spawn()
}

/// Сохранённый профиль исполнителя. Конфигурация скрыта в `Debug`, затирается в `Drop`
/// и никогда не возвращается в ответах API.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
}

impl Eq for Profile {}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile")
            .field("enabled", &self.enabled)
            .field("config", &self.config.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        if let Some(cfg) = &mut self.config {
            zeroize_json_value(cfg);
        }
    }
}

pub type Profiles = BTreeMap<String, Profile>;

/// Данные модуля, в которых хранятся профили исполнителей.
pub trait ProfileData {
    fn profiles(&self) -> &Profiles;
    fn profiles_mut(&mut self) -> &mut Profiles;
}

/// Тип доменной проверки конфигурации профиля исполнителя.
pub type ConfigValidator = fn(&Value) -> Result<(), &'static str>;

/// Описание одного исполнителя относительно `AWGM_MODULE_DIR` (согласуется с `manifest.json`).
#[derive(Clone, Copy)]
pub struct ExecutorSpec {
    pub kind: &'static str,
    pub path: &'static str,
    pub validator: Option<ConfigValidator>,
}

impl fmt::Debug for ExecutorSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecutorSpec")
            .field("kind", &self.kind)
            .field("path", &self.path)
            .field("has_validator", &self.validator.is_some())
            .finish()
    }
}

type ChangeHook =
    Arc<dyn Fn(&'static str) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Clone)]
pub struct Fleet(Arc<Inner>);

struct Inner {
    module_dir: PathBuf,
    #[cfg(target_os = "linux")]
    pinned_root: StdMutex<PinState>,
    run: PathBuf,
    closing: AtomicBool,
    next_id: AtomicUsize,
    on_change: Option<ChangeHook>,
    slots: BTreeMap<&'static str, Slot>,
    store: Option<ProfilesStore>,
}

struct Slot {
    spec: ExecutorSpec,
    cancel: watch::Sender<()>,
    live: Mutex<Option<Live>>,
    error: StdMutex<Option<String>>,
    post_ready_error: Arc<StdMutex<Option<String>>>,
    writers: AtomicUsize,
    pending: StdMutex<Option<Value>>,
}

struct WriterGuard<'a>(&'a AtomicUsize);

impl Drop for WriterGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct SecretJson(Value);

impl Drop for SecretJson {
    fn drop(&mut self) {
        zeroize_json_value(&mut self.0);
    }
}

struct Live {
    id: usize,
    info: Value,
    config: SecretJson,
    exited: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    stop_tx: Option<oneshot::Sender<Duration>>,
    reaped_rx: Option<oneshot::Receiver<()>>,
}

impl Live {
    async fn terminate(mut self, grace: Duration) {
        self.stopping.store(true, Ordering::Release);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(grace);
        }
        if let Some(rx) = self.reaped_rx.take() {
            let _ = rx.await;
        }
    }
}

struct ProfilesStore {
    snapshot: SnapshotFn,
    save: SaveFn,
}

type SnapshotFn = Arc<dyn Fn() -> Profiles + Send + Sync>;
type SaveFn = Arc<
    dyn Fn(String, Option<Profile>) -> Pin<Box<dyn Future<Output = Result<(), ()>> + Send>>
        + Send
        + Sync,
>;

fn invalid_config_err(reason: &str) -> FreeVpnError {
    FreeVpnError::InvalidEngineConfig {
        message: error_message_ru(reason).to_owned(),
        reason: reason.to_owned(),
    }
}

fn rejected_err(reason: String) -> FreeVpnError {
    FreeVpnError::EngineRejected {
        message: error_message_ru(&reason).to_owned(),
        reason,
    }
}

fn unknown_engine_err() -> FreeVpnError {
    FreeVpnError::UnknownEngine("неизвестный исполнитель".to_owned())
}

fn unavailable_err() -> FreeVpnError {
    FreeVpnError::EngineUnavailable(error_message_ru("engine_unavailable").to_owned())
}

fn cancelled_err() -> FreeVpnError {
    FreeVpnError::EngineCancelled(error_message_ru("cancelled").to_owned())
}

fn running_err() -> FreeVpnError {
    FreeVpnError::EngineRunning(error_message_ru("already_running").to_owned())
}

fn start_timeout_err() -> FreeVpnError {
    FreeVpnError::EngineStartTimeout(error_message_ru("start_timeout").to_owned())
}

fn too_large_err() -> FreeVpnError {
    FreeVpnError::EngineConfigTooLarge("конфигурация Firefox VPN превышает 256 КиБ".to_owned())
}

fn store_failed_err() -> FreeVpnError {
    FreeVpnError::Storage(error_message_ru("store_failed").to_owned())
}

fn failure_code(err: &FreeVpnError) -> String {
    match err {
        FreeVpnError::InvalidEngineConfig { reason, .. }
        | FreeVpnError::EngineRejected { reason, .. } => reason.clone(),
        FreeVpnError::EngineCancelled(_) => "cancelled".to_owned(),
        FreeVpnError::EngineRunning(_) => "already_running".to_owned(),
        FreeVpnError::EngineUnavailable(_) => "engine_unavailable".to_owned(),
        FreeVpnError::EngineStartTimeout(_) => "start_timeout".to_owned(),
        FreeVpnError::EngineConfigTooLarge(_) => "too_large".to_owned(),
        FreeVpnError::Storage(_) => "store_failed".to_owned(),
        _ => "error".to_owned(),
    }
}

fn is_cancelled(err: &FreeVpnError) -> bool {
    matches!(err, FreeVpnError::EngineCancelled(_))
}

async fn drain_stderr(stderr_task: Option<StderrTask>, limit: Duration) {
    if let Some(mut task) = stderr_task.and_then(StderrTask::into_inner)
        && timeout(limit, &mut task).await.is_err()
    {
        task.abort();
    }
}

async fn finish_with_grace(mut child: Child, stderr_task: Option<StderrTask>, grace: Duration) {
    drop(child.stdin.take());
    if matches!(child.try_wait(), Ok(None)) {
        #[cfg(unix)]
        if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok())
            && pid > 0
        {
            // SAFETY: pid принадлежит нашему ещё не перехваченному дочернему процессу;
            // kill(2) не разыменовывает память. Группа процесса модуля при этом не меняется.
            let _ = unsafe { kill(pid, SIGTERM) };
        }
        if !matches!(timeout(grace, child.wait()).await, Ok(Ok(_))) {
            let _ = child.kill().await;
        }
    }
    drain_stderr(stderr_task, Duration::from_millis(100)).await;
}

fn take_post_ready_error(s: &Slot) -> Option<String> {
    s.post_ready_error
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

fn clear_post_ready_error(s: &Slot) {
    *s.post_ready_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

async fn refresh_live(s: &Slot, live: &mut Option<Live>) -> bool {
    if !live.as_ref().is_some_and(|l| l.exited.load(Ordering::Acquire)) {
        return false;
    }
    if let Some(mut l) = live.take() {
        l.stopping.store(true, Ordering::Release);
        if let Some(rx) = l.reaped_rx.take() {
            let _ = rx.await;
        }
    }
    let reason = take_post_ready_error(s).unwrap_or_else(|| "engine_exited".to_owned());
    *error_slot(s) = Some(reason);
    true
}

fn validate_config_shape(v: &Value) -> Result<(), FreeVpnError> {
    if !v.is_object() {
        return Err(invalid_config_err("invalid_config"));
    }
    if v.to_string().len() > 262_143 {
        return Err(too_large_err());
    }
    Ok(())
}

fn validate_slot_config(s: &Slot, v: &Value) -> Result<(), FreeVpnError> {
    validate_config_shape(v)?;
    if let Some(check) = s.spec.validator
        && let Err(reason) = check(v)
    {
        return Err(invalid_config_err(reason));
    }
    Ok(())
}

fn build_slots(specs: &[ExecutorSpec]) -> BTreeMap<&'static str, Slot> {
    specs
        .iter()
        .map(|&spec| {
            (
                spec.kind,
                Slot {
                    spec,
                    cancel: watch::channel(()).0,
                    live: Mutex::new(None),
                    error: StdMutex::new(None),
                    post_ready_error: Arc::new(StdMutex::new(None)),
                    writers: AtomicUsize::new(0),
                    pending: StdMutex::new(None),
                },
            )
        })
        .collect()
}

/// Зафиксированный доверенный каталог версии модуля (раскладка ядра `<home>/current -> <ver>`
/// либо прямой настоящий каталог без симлинка). Хранит открытый `dirfd` и `(dev, ino)`, чтобы
/// исключить подмену или перенаправление цели после старта.
#[cfg(target_os = "linux")]
struct PinnedModuleRoot {
    dir_file: std::fs::File,
    resolved_path: PathBuf,
    dev: u64,
    ino: u64,
    home_identity: Option<(u64, u64)>,
    via_current: bool,
}

#[cfg(target_os = "linux")]
enum PinState {
    Unpinned,
    Pinned(PinnedModuleRoot),
    Rejected,
}

#[cfg(target_os = "linux")]
struct ResolvedBinary {
    module_dir: PathBuf,
    path: PathBuf,
    file: std::fs::File,
}

/// `MODULES.md` §3: имя каталога версии — один ASCII-компонент, не начинающийся с точки
/// и не равный `current`.
#[cfg(target_os = "linux")]
fn is_valid_version_dir_name(version: &str) -> bool {
    let bytes = version.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b".+_-".contains(b))
        && version != "current"
}

#[cfg(unix)]
fn is_trusted_owner(uid: u32, euid: u32) -> bool {
    uid == 0 || uid == euid
}

#[cfg(unix)]
fn is_trusted_dir_meta(meta: &std::fs::Metadata, euid: u32) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    meta.is_dir()
        && is_trusted_owner(meta.uid(), euid)
        && (meta.permissions().mode() & 0o022 == 0)
}

#[cfg(unix)]
fn is_trusted_exec_meta(meta: &std::fs::Metadata, euid: u32) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mode = meta.permissions().mode();
    meta.is_file()
        && meta.len() > 0
        && is_trusted_owner(meta.uid(), euid)
        && (mode & 0o111 != 0)
        && (mode & 0o022 == 0)
        && (mode & 0o6000 == 0)
}

#[cfg(target_os = "linux")]
fn openat_file(dirfd: i32, path: &Path, flags: i32) -> std::io::Result<std::fs::File> {
    use std::ffi::CString;
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;

    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(22))?;
    // SAFETY: cpath — валидная NUL-терминированная строка на время вызова; O_CREAT/O_TMPFILE
    // не используются; возвращённый дескриптор сразу передаётся во владение OwnedFd.
    let fd = unsafe { openat(dirfd, cpath.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fd >= 0 только что открыт openat(2) и не разделяется с другим владельцем.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    Ok(std::fs::File::from(owned))
}

#[cfg(target_os = "linux")]
fn readlinkat_single(dirfd: i32, name: &str) -> Option<String> {
    use std::ffi::CString;

    let cname = CString::new(name).ok()?;
    let mut buf = [0u8; 64];
    // SAFETY: cname валидна на время вызова, buf доступен на запись в пределах buf.len().
    let n = unsafe { readlinkat(dirfd, cname.as_ptr(), buf.as_mut_ptr(), buf.len()) };
    if n <= 0 || (n as usize) >= buf.len() {
        return None;
    }
    std::str::from_utf8(&buf[..n as usize]).ok().map(str::to_owned)
}

/// Проверяет и безопасно открывает корневой каталог модуля:
/// - либо реальный каталог без симлинка (dev `--module` / тесты);
/// - либо строго управляемую ядром ссылку `<modules>/<name>/current -> <version>` (`disk.rs`),
///   где `<home>` и `<version>` — настоящие каталоги с доверенным владельцем и правами без `g+w`/`o+w`,
///   `<name>` — валидное `ModuleName`, `<version>` — один относительный компонент валидной версии.
#[cfg(target_os = "linux")]
fn open_trusted_module_root(module_dir: &Path) -> Option<PinnedModuleRoot> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Component;

    let raw = module_dir.as_os_str().as_bytes();
    if raw.is_empty()
        || raw.ends_with(b"/")
        || !module_dir.is_absolute()
        || module_dir
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return None;
    }
    let euid = current_euid();
    let lmeta = std::fs::symlink_metadata(module_dir).ok()?;
    if lmeta.file_type().is_symlink() {
        if module_dir.file_name() != Some(OsStr::new("current")) {
            return None;
        }
        if !is_trusted_owner(lmeta.uid(), euid) {
            return None;
        }
        let home = module_dir.parent()?;
        let home_name = home.file_name()?.to_str()?;
        if home_name.parse::<awgm_proto::name::ModuleName>().is_err() {
            return None;
        }
        let home_file = openat_file(
            AT_FDCWD,
            home,
            O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
        )
        .ok()?;
        let home_meta = home_file.metadata().ok()?;
        if !is_trusted_dir_meta(&home_meta, euid) {
            return None;
        }
        let version = readlinkat_single(home_file.as_raw_fd(), "current")?;
        if !is_valid_version_dir_name(&version) {
            return None;
        }
        let ver_file = openat_file(
            home_file.as_raw_fd(),
            Path::new(&version),
            O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
        )
        .ok()?;
        let ver_meta = ver_file.metadata().ok()?;
        if !is_trusted_dir_meta(&ver_meta, euid) {
            return None;
        }
        // Перепроверяем неизменность `<home>` и владельца `current` против окна между lstat и openat.
        let home_lmeta = std::fs::symlink_metadata(home).ok()?;
        if !home_lmeta.is_dir()
            || home_lmeta.dev() != home_meta.dev()
            || home_lmeta.ino() != home_meta.ino()
        {
            return None;
        }
        let cur_lmeta = std::fs::symlink_metadata(module_dir).ok()?;
        if !cur_lmeta.file_type().is_symlink() || !is_trusted_owner(cur_lmeta.uid(), euid) {
            return None;
        }
        if readlinkat_single(home_file.as_raw_fd(), "current").as_deref() != Some(version.as_str())
        {
            return None;
        }
        Some(PinnedModuleRoot {
            dir_file: ver_file,
            resolved_path: home.join(&version),
            dev: ver_meta.dev(),
            ino: ver_meta.ino(),
            home_identity: Some((home_meta.dev(), home_meta.ino())),
            via_current: true,
        })
    } else if lmeta.is_dir() {
        let dir_file = openat_file(
            AT_FDCWD,
            module_dir,
            O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
        )
        .ok()?;
        let dir_meta = dir_file.metadata().ok()?;
        if !is_trusted_dir_meta(&dir_meta, euid) {
            return None;
        }
        Some(PinnedModuleRoot {
            dir_file,
            resolved_path: module_dir.to_path_buf(),
            dev: dir_meta.dev(),
            ino: dir_meta.ino(),
            home_identity: None,
            via_current: false,
        })
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn init_pin_state(module_dir: &Path) -> PinState {
    match std::fs::symlink_metadata(module_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => PinState::Unpinned,
        _ => match open_trusted_module_root(module_dir) {
            Some(pinned) => PinState::Pinned(pinned),
            None => PinState::Rejected,
        },
    }
}

#[cfg(target_os = "linux")]
fn open_binary_from_root(root: &PinnedModuleRoot, rel_path: &str) -> Option<ResolvedBinary> {
    use std::path::Component;

    let rel = Path::new(rel_path);
    if rel.as_os_str().is_empty() || rel.is_absolute() {
        return None;
    }
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(seg) => parts.push(seg),
            _ => return None,
        }
    }
    let (file_name, parent_dirs) = parts.split_last()?;
    let euid = current_euid();
    let root_meta = root.dir_file.metadata().ok()?;
    if !is_trusted_dir_meta(&root_meta, euid) {
        return None;
    }

    let mut cur_dir: Option<std::fs::File> = None;
    for dir_seg in parent_dirs {
        let base_fd = cur_dir
            .as_ref()
            .map_or(root.dir_file.as_raw_fd(), AsRawFd::as_raw_fd);
        let next = openat_file(
            base_fd,
            Path::new(dir_seg),
            O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
        )
        .ok()?;
        let next_meta = next.metadata().ok()?;
        if !is_trusted_dir_meta(&next_meta, euid) {
            return None;
        }
        cur_dir = Some(next);
    }

    let base_fd = cur_dir
        .as_ref()
        .map_or(root.dir_file.as_raw_fd(), AsRawFd::as_raw_fd);
    let exec_file = openat_file(
        base_fd,
        Path::new(file_name),
        O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK,
    )
    .ok()?;
    let exec_meta = exec_file.metadata().ok()?;
    if !is_trusted_exec_meta(&exec_meta, euid) {
        return None;
    }
    Some(ResolvedBinary {
        module_dir: root.resolved_path.clone(),
        path: root.resolved_path.join(rel),
        file: exec_file,
    })
}

#[cfg(target_os = "linux")]
fn resolve_pinned_binary(
    module_dir: &Path,
    pinned_state: &StdMutex<PinState>,
    rel_path: &str,
) -> Option<ResolvedBinary> {
    let mut guard = pinned_state.lock().unwrap_or_else(|e| e.into_inner());
    match &*guard {
        PinState::Rejected => return None,
        PinState::Unpinned => match std::fs::symlink_metadata(module_dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            _ => match open_trusted_module_root(module_dir) {
                Some(pinned) => *guard = PinState::Pinned(pinned),
                None => {
                    *guard = PinState::Rejected;
                    return None;
                }
            },
        },
        PinState::Pinned(pinned) => {
            let fresh = open_trusted_module_root(module_dir)?;
            if fresh.via_current != pinned.via_current
                || fresh.home_identity != pinned.home_identity
                || fresh.dev != pinned.dev
                || fresh.ino != pinned.ino
                || fresh.resolved_path != pinned.resolved_path
            {
                return None;
            }
        }
    }
    let PinState::Pinned(pinned) = &*guard else {
        return None;
    };
    open_binary_from_root(pinned, rel_path)
}

fn error_slot(s: &Slot) -> std::sync::MutexGuard<'_, Option<String>> {
    s.error.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_error(s: &Slot, err: &FreeVpnError) {
    *error_slot(s) = Some(failure_code(err));
}

fn clear_error(s: &Slot) {
    *error_slot(s) = None;
}

fn pending_slot(s: &Slot) -> Option<Value> {
    s.pending.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_pending(s: &Slot, value: Option<Value>) {
    let mut guard = s.pending.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(prev) = guard.as_mut() {
        zeroize_json_value(prev);
    }
    *guard = value;
}

fn clear_pending(s: &Slot) {
    set_pending(s, None);
}

struct ProfileRequest {
    enabled: bool,
    config: Option<Value>,
}

fn parse_profile_request(v: Value) -> Result<ProfileRequest, FreeVpnError> {
    let obj = v
        .as_object()
        .ok_or_else(|| invalid_config_err("invalid_config"))?;
    if obj.keys().any(|k| k != "enabled" && k != "config") {
        return Err(invalid_config_err("invalid_config"));
    }
    let enabled = obj
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or_else(|| invalid_config_err("invalid_config"))?;
    let config = match obj.get("config") {
        None => None,
        Some(v @ Value::Object(_)) => Some(v.clone()),
        Some(_) => return Err(invalid_config_err("invalid_config")),
    };
    if let Some(c) = &config {
        validate_config_shape(c)?;
    }
    Ok(ProfileRequest { enabled, config })
}

impl Fleet {
    pub fn new(module_dir: &Path, run: &Path, specs: &[ExecutorSpec]) -> Self {
        Self(Arc::new(Inner {
            module_dir: module_dir.into(),
            #[cfg(target_os = "linux")]
            pinned_root: StdMutex::new(init_pin_state(module_dir)),
            run: run.into(),
            closing: AtomicBool::new(false),
            next_id: AtomicUsize::new(1),
            on_change: None,
            slots: build_slots(specs),
            store: None,
        }))
    }

    pub fn managed<T>(
        module_dir: &Path,
        run: &Path,
        specs: &[ExecutorSpec],
        store: StoreHandle<T>,
    ) -> Self
    where
        T: ProfileData + Serialize + Clone + Send + Sync + 'static,
    {
        Self::managed_with_hooks(module_dir, run, specs, store, None)
    }

    pub fn managed_with_hooks<T>(
        module_dir: &Path,
        run: &Path,
        specs: &[ExecutorSpec],
        store: StoreHandle<T>,
        on_change: Option<ChangeHook>,
    ) -> Self
    where
        T: ProfileData + Serialize + Clone + Send + Sync + 'static,
    {
        let snap_store = store.clone();
        let snapshot: SnapshotFn = Arc::new(move || snap_store.get().profiles().clone());
        let save: SaveFn = Arc::new(
            move |kind: String,
                  profile: Option<Profile>|
                  -> Pin<Box<dyn Future<Output = Result<(), ()>> + Send>> {
                let store = store.clone();
                Box::pin(async move {
                    store
                        .update(move |data: &mut T| -> Result<(), ()> {
                            let profiles = data.profiles_mut();
                            match profile {
                                Some(profile) => {
                                    profiles.insert(kind, profile);
                                }
                                None => {
                                    profiles.remove(&kind);
                                }
                            }
                            Ok(())
                        })
                        .await
                        .map(|_| ())
                        .map_err(|_| ())
                })
            },
        );
        Self(Arc::new(Inner {
            module_dir: module_dir.into(),
            #[cfg(target_os = "linux")]
            pinned_root: StdMutex::new(init_pin_state(module_dir)),
            run: run.into(),
            closing: AtomicBool::new(false),
            next_id: AtomicUsize::new(1),
            on_change,
            slots: build_slots(specs),
            store: Some(ProfilesStore { snapshot, save }),
        }))
    }

    pub fn has_engine(&self, k: &str) -> bool {
        self.0.slots.contains_key(k)
    }

    fn term_grace(&self) -> Duration {
        if self.0.closing.load(Ordering::Acquire) {
            SHUTDOWN_TERM_GRACE
        } else {
            CHILD_TERM_GRACE
        }
    }

    fn wrap_live(
        &self,
        kind: &'static str,
        mut child: Child,
        info: Value,
        config: Value,
        stderr_task: Option<StderrTask>,
    ) -> Live {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        let exited = Arc::new(AtomicBool::new(false));
        let stopping = Arc::new(AtomicBool::new(false));
        let (stop_tx, stop_rx) = oneshot::channel::<Duration>();
        let (reaped_tx, reaped_rx) = oneshot::channel::<()>();
        let exited_w = Arc::clone(&exited);
        let stopping_w = Arc::clone(&stopping);
        let fleet_w = self.clone();
        tokio::spawn(async move {
            // `Child::wait` в tokio сам закрывает `child.stdin`; удерживаем дескриптор
            // открытым, пока процесс жив, чтобы не слать преждевременный EOF исполнителю.
            let mut child_stdin = child.stdin.take();
            let unexpected = tokio::select! {
                _ = child.wait() => {
                    drop(child_stdin.take());
                    exited_w.store(true, Ordering::Release);
                    drain_stderr(stderr_task, Duration::from_millis(250)).await;
                    true
                }
                grace = stop_rx => {
                    drop(child_stdin.take());
                    let grace = grace.unwrap_or(SHUTDOWN_TERM_GRACE);
                    finish_with_grace(child, stderr_task, grace).await;
                    exited_w.store(true, Ordering::Release);
                    false
                }
            };
            let _ = reaped_tx.send(());
            if unexpected && !stopping_w.load(Ordering::Acquire) {
                let Some(s) = fleet_w.0.slots.get(kind) else {
                    return;
                };
                let mut live = s.live.lock().await;
                if !stopping_w.load(Ordering::Acquire)
                    && live.as_ref().is_some_and(|l| l.id == id)
                {
                    *live = None;
                    let reason = take_post_ready_error(s)
                        .unwrap_or_else(|| "engine_exited".to_owned());
                    *error_slot(s) = Some(reason);
                    drop(live);
                    if !fleet_w.0.closing.load(Ordering::Acquire) {
                        fleet_w.notify_change("engine_failed").await;
                    }
                }
            }
        });
        Live {
            id,
            info,
            config: SecretJson(config),
            exited,
            stopping,
            stop_tx: Some(stop_tx),
            reaped_rx: Some(reaped_rx),
        }
    }

    async fn notify_change(&self, reason: &'static str) {
        if let Some(hook) = self.0.on_change.as_ref() {
            hook(reason).await;
        }
    }

    #[cfg(target_os = "linux")]
    fn binary(&self, k: &str) -> Option<ResolvedBinary> {
        let slot = self.0.slots.get(k)?;
        resolve_pinned_binary(&self.0.module_dir, &self.0.pinned_root, slot.spec.path)
    }

    #[cfg(target_os = "linux")]
    pub fn available(&self, k: &str) -> bool {
        self.binary(k).is_some()
    }

    #[cfg(not(target_os = "linux"))]
    pub fn available(&self, _k: &str) -> bool {
        false
    }

    async fn save_profile(&self, kind: &str, profile: Option<Profile>) -> Result<(), FreeVpnError> {
        let Some(store) = self.0.store.as_ref() else {
            return Err(unknown_engine_err());
        };
        let save = store.save.clone();
        save(kind.to_owned(), profile)
            .await
            .map_err(|()| store_failed_err())
    }

    fn profiles_snapshot(&self) -> Option<Profiles> {
        self.0.store.as_ref().map(|s| (s.snapshot)())
    }

    #[cfg(target_os = "linux")]
    async fn spawn_process(
        &self,
        k: &str,
        v: &Value,
        cancel: &mut watch::Receiver<()>,
    ) -> Result<(Child, Value, Option<StderrTask>), FreeVpnError> {
        let slot = self.0.slots.get(k).ok_or_else(unknown_engine_err)?;
        validate_slot_config(slot, v)?;
        let resolved = self.binary(k).ok_or_else(unavailable_err)?;
        let mut data = v.to_string().into_bytes();
        data.push(b'\n');
        if !v.is_object() || data.len() > 262_144 {
            data.fill(0);
            return Err(too_large_err());
        }
        let (ready_read, ready_write) = create_ready_pipe().map_err(|_| {
            data.fill(0);
            unavailable_err()
        })?;
        let ready_raw = ready_write.as_raw_fd();
        let mut ready_rx = pipe::Receiver::from_owned_fd(ready_read).map_err(|_| {
            data.fill(0);
            unavailable_err()
        })?;
        let exec_file = ensure_fd_above_ready(resolved.file).map_err(|_| {
            data.fill(0);
            unavailable_err()
        })?;
        let mut magic = [0u8; 4];
        let is_elf = {
            use std::os::unix::fs::FileExt;
            exec_file.read_at(&mut magic, 0).is_ok_and(|n| n == 4) && magic == *b"\x7fELF"
        };

        let mut command = if is_elf {
            use std::os::unix::process::CommandExt;
            let mut cmd = Command::new(format!("/proc/self/fd/{}", exec_file.as_raw_fd()));
            cmd.as_std_mut().arg0(&resolved.path);
            cmd
        } else {
            Command::new(&resolved.path)
        };
        command
            .arg("--ready-fd")
            .arg(READY_FD.to_string())
            .kill_on_drop(true)
            .env_clear()
            .env("AWGM_MODULE_DIR", &resolved.module_dir)
            .env("AWGM_RUN_DIR", &self.0.run)
            .env("TMPDIR", &self.0.run)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: замыкание выполняется в дочернем процессе между fork и exec,
        // вызывает только async-signal-safe dup/dup2/close, не аллоцирует и не меняет
        // группу процессов (MODULES.md §4). dup2(src, 3) при src != 3 снимает FD_CLOEXEC
        // на fd 3 на всех Unix-архитектурах без платформозависимых констант fcntl.
        unsafe {
            command.pre_exec(move || {
                if ready_raw == READY_FD {
                    let tmp = dup(ready_raw);
                    if tmp < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    let rc = dup2(tmp, READY_FD);
                    let err = std::io::Error::last_os_error();
                    let _ = close(tmp);
                    if rc < 0 {
                        return Err(err);
                    }
                } else {
                    if dup2(ready_raw, READY_FD) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    let _ = close(ready_raw);
                }
                Ok(())
            });
        }
        clear_post_ready_error(slot);
        let spawned = spawn_child(&mut command);
        drop(ready_write);
        drop(exec_file);
        let mut child = match spawned {
            Ok(c) => c,
            Err(_) => {
                data.fill(0);
                return Err(unavailable_err());
            }
        };
        let stderr_task = child.stderr.take().map(|stderr| {
            spawn_stderr_forwarder(
                k.to_owned(),
                stderr,
                collect_config_secrets(v),
                slot.post_ready_error.clone(),
            )
        });
        let stdout_fd = match child
            .stdout
            .take()
            .ok_or_else(unavailable_err)
            .and_then(|s| s.into_owned_fd().map_err(|_| unavailable_err()))
        {
            Ok(fd) => fd,
            Err(e) => {
                data.fill(0);
                finish_with_grace(child, stderr_task, self.term_grace()).await;
                return Err(e);
            }
        };
        let mut stdout_rx = match pipe::Receiver::from_owned_fd(stdout_fd) {
            Ok(rx) => rx,
            Err(_) => {
                data.fill(0);
                finish_with_grace(child, stderr_task, self.term_grace()).await;
                return Err(unavailable_err());
            }
        };
        let result = {
            let handshake = async {
                let write_res = child
                    .stdin
                    .as_mut()
                    .ok_or_else(unavailable_err)?
                    .write_all(&data)
                    .await;
                data.fill(0);
                if let Err(err) = write_res
                    && err.kind() != std::io::ErrorKind::BrokenPipe
                {
                    return Err(unavailable_err());
                }
                // Готовность определяется строго по контракту MODULES.md §3:
                // один байт '1' в --ready-fd и закрытие канала, без опроса порта/лога.
                let is_ready = read_ready_signal(&mut ready_rx)
                    .await
                    .map_err(|_| unavailable_err())?;
                if !is_ready {
                    if let Some(code) = read_error_code_from_stdout(&mut stdout_rx).await {
                        return Err(rejected_err(code));
                    }
                    return Err(unavailable_err());
                }
                if child.try_wait().map_err(|_| unavailable_err())?.is_some() {
                    return Err(unavailable_err());
                }
                let info = match drain_stdout_line_nonblocking(&mut stdout_rx) {
                    Some(line) => filter_ready_info(&line).ok_or_else(unavailable_err)?,
                    None => json!({}),
                };
                Ok(info)
            };
            tokio::select! {
                biased;
                _ = cancel.changed() => Err(cancelled_err()),
                res = timeout(START_TIMEOUT, handshake) => res.unwrap_or_else(|_| Err(start_timeout_err())),
            }
        };
        data.fill(0);
        match result {
            Ok(info) => Ok((child, info, stderr_task)),
            Err(e) => {
                let grace = if self.0.closing.load(Ordering::Acquire) {
                    SHUTDOWN_TERM_GRACE
                } else {
                    CHILD_TERM_GRACE
                };
                finish_with_grace(child, stderr_task, grace).await;
                Err(e)
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    async fn spawn_process(
        &self,
        _k: &str,
        _v: &Value,
        _cancel: &mut watch::Receiver<()>,
    ) -> Result<(Child, Value, Option<StderrTask>), FreeVpnError> {
        Err(unavailable_err())
    }

    async fn restore_old(
        &self,
        kind: &'static str,
        config: Option<Value>,
        cancel: &mut watch::Receiver<()>,
    ) -> Option<Live> {
        let config = config?;
        if self.0.closing.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            return None;
        }
        match self.spawn_process(kind, &config, cancel).await {
            Ok((child, info, stderr_task)) => {
                Some(self.wrap_live(kind, child, info, config, stderr_task))
            }
            Err(_) => None,
        }
    }

    async fn recover_pending_locked(
        &self,
        k: &'static str,
        s: &Slot,
        live: &mut Option<Live>,
        cancel: &mut watch::Receiver<()>,
    ) {
        refresh_live(s, live).await;
        if live.is_some() {
            return;
        }
        let fallback = pending_slot(s);
        if self.0.closing.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            return;
        }
        if let Some(l) = self.restore_old(k, fallback, cancel).await {
            *live = Some(l);
            clear_pending(s);
        }
    }

    async fn apply_config(
        &self,
        k: &'static str,
        s: &Slot,
        live: &mut Option<Live>,
        cancel: &mut watch::Receiver<()>,
        config: Value,
        save: Option<Profile>,
    ) -> Result<(), FreeVpnError> {
        refresh_live(s, live).await;
        if live.as_ref().is_some_and(|l| l.config.0 == config) {
            if let Some(profile) = save {
                self.save_profile(k, Some(profile)).await?;
            }
            clear_pending(s);
            return Ok(());
        }
        if !self.available(k) {
            return Err(unavailable_err());
        }
        let old = live.take();
        let old_config = old.as_ref().map(|l| l.config.0.clone());
        let fallback = old_config.or_else(|| pending_slot(s));
        set_pending(s, fallback.clone());
        if let Some(l) = old {
            l.terminate(self.term_grace()).await;
        }
        if self.0.closing.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            return Err(cancelled_err());
        }
        match self.spawn_process(k, &config, cancel).await {
            Ok((child, info, stderr_task)) => {
                let saved = match save {
                    Some(profile) => Some(self.save_profile(k, Some(profile)).await),
                    None => None,
                };
                if let Some(Err(e)) = saved {
                    finish_with_grace(child, stderr_task, self.term_grace()).await;
                    if let Some(l) = self.restore_old(k, fallback, cancel).await {
                        *live = Some(l);
                        clear_pending(s);
                    }
                    return Err(e);
                }
                *live = Some(self.wrap_live(k, child, info, config, stderr_task));
                clear_pending(s);
                Ok(())
            }
            Err(e) => {
                let cancelled = is_cancelled(&e)
                    || self.0.closing.load(Ordering::Acquire)
                    || cancel.has_changed().unwrap_or(true);
                let restored = if cancelled {
                    None
                } else {
                    self.restore_old(k, fallback, cancel).await
                };
                if let Some(l) = restored {
                    *live = Some(l);
                    clear_pending(s);
                }
                Err(e)
            }
        }
    }

    pub async fn start(&self, k: &str, v: Value) -> Result<Value, FreeVpnError> {
        let s = self.0.slots.get(k).ok_or_else(unknown_engine_err)?;
        let kind = s.spec.kind;
        validate_slot_config(s, &v)?;
        let mut cancel = s.cancel.subscribe();
        let mut live = s.live.lock().await;
        if self.0.closing.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            return Err(cancelled_err());
        }
        refresh_live(s, &mut live).await;
        if live.is_some() {
            return Err(running_err());
        }
        match self.spawn_process(kind, &v, &mut cancel).await {
            Ok((child, info, stderr_task)) => {
                *live = Some(self.wrap_live(kind, child, info.clone(), v, stderr_task));
                clear_error(s);
                clear_pending(s);
                drop(live);
                self.notify_change("engine_started").await;
                Ok(info)
            }
            Err(e) => {
                set_error(s, &e);
                drop(live);
                self.notify_change("engine_failed").await;
                Err(e)
            }
        }
    }

    pub async fn stop(&self, k: &str) -> Result<(), FreeVpnError> {
        let s = self.0.slots.get(k).ok_or_else(unknown_engine_err)?;
        s.cancel.send_replace(());
        let mut live = s.live.lock().await;
        if let Some(l) = live.take() {
            l.terminate(self.term_grace()).await;
        }
        clear_pending(s);
        clear_error(s);
        clear_post_ready_error(s);
        drop(live);
        if !self.0.closing.load(Ordering::Acquire) {
            self.notify_change("engine_stopped").await;
        }
        Ok(())
    }

    pub async fn put_profile(&self, k: &str, body: Value) -> Result<(), FreeVpnError> {
        let s = self.0.slots.get(k).ok_or_else(unknown_engine_err)?;
        let kind = s.spec.kind;
        if self.0.store.is_none() {
            return Err(unknown_engine_err());
        }
        let req = parse_profile_request(body)?;
        if let Some(c) = &req.config {
            validate_slot_config(s, c)?;
        }
        let first_writer = s.writers.fetch_add(1, Ordering::AcqRel) == 0;
        let _writer = WriterGuard(&s.writers);
        if first_writer {
            s.cancel.send_replace(());
        }
        let mut cancel = s.cancel.subscribe();
        let mut live = s.live.lock().await;
        if self.0.closing.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            return Err(cancelled_err());
        }
        let current = self.profiles_snapshot().unwrap_or_default();
        let old = current.get(kind).and_then(|p| p.config.clone());
        let config = match req.config {
            Some(c) => Some(c),
            None => old,
        };
        let desired = Profile {
            enabled: req.enabled,
            config,
        };
        if desired.enabled {
            let Some(config) = desired.config.clone() else {
                self.recover_pending_locked(kind, s, &mut live, &mut cancel)
                    .await;
                return Err(invalid_config_err("invalid_config"));
            };
            if let Err(e) = validate_slot_config(s, &config) {
                self.recover_pending_locked(kind, s, &mut live, &mut cancel)
                    .await;
                set_error(s, &e);
                drop(live);
                self.notify_change("engine_failed").await;
                return Err(e);
            }
            match self
                .apply_config(kind, s, &mut live, &mut cancel, config, Some(desired))
                .await
            {
                Ok(()) => {
                    clear_error(s);
                    drop(live);
                    self.notify_change("engine_profile_saved").await;
                    Ok(())
                }
                Err(e) => {
                    set_error(s, &e);
                    drop(live);
                    self.notify_change("engine_failed").await;
                    Err(e)
                }
            }
        } else {
            let to_save = desired.config.as_ref().map(|_| desired.clone());
            if let Err(e) = self.save_profile(kind, to_save).await {
                set_error(s, &e);
                return Err(e);
            }
            if let Some(l) = live.take() {
                l.terminate(self.term_grace()).await;
            }
            clear_pending(s);
            clear_error(s);
            clear_post_ready_error(s);
            drop(live);
            self.notify_change("engine_profile_saved").await;
            Ok(())
        }
    }

    pub async fn delete_profile(&self, k: &str) -> Result<(), FreeVpnError> {
        let s = self.0.slots.get(k).ok_or_else(unknown_engine_err)?;
        let kind = s.spec.kind;
        if self.0.store.is_none() {
            return Err(unknown_engine_err());
        }
        let _ = s.writers.fetch_add(1, Ordering::AcqRel);
        let _writer = WriterGuard(&s.writers);
        s.cancel.send_replace(());
        let mut cancel = s.cancel.subscribe();
        let mut live = s.live.lock().await;
        if self.0.closing.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            return Err(cancelled_err());
        }
        if let Err(e) = self.save_profile(kind, None).await {
            self.recover_pending_locked(kind, s, &mut live, &mut cancel)
                .await;
            set_error(s, &e);
            return Err(e);
        }
        if let Some(l) = live.take() {
            l.terminate(self.term_grace()).await;
        }
        clear_pending(s);
        clear_error(s);
        clear_post_ready_error(s);
        drop(live);
        self.notify_change("engine_profile_deleted").await;
        Ok(())
    }

    async fn restore_one(&self, k: &'static str) {
        let Some(s) = self.0.slots.get(k) else {
            return;
        };
        let mut cancel = s.cancel.subscribe();
        let mut live = s.live.lock().await;
        if self.0.closing.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            return;
        }
        let profiles = self.profiles_snapshot().unwrap_or_default();
        let Some(profile) = profiles.get(k) else {
            return;
        };
        if !profile.enabled {
            return;
        }
        let Some(config) = profile.config.clone() else {
            set_error(s, &invalid_config_err("invalid_config"));
            drop(live);
            if !self.0.closing.load(Ordering::Acquire) {
                self.notify_change("engine_failed").await;
            }
            return;
        };
        if let Err(e) = validate_slot_config(s, &config) {
            set_error(s, &e);
            drop(live);
            if !self.0.closing.load(Ordering::Acquire) {
                self.notify_change("engine_failed").await;
            }
            return;
        }
        let reason = match self
            .apply_config(k, s, &mut live, &mut cancel, config, None)
            .await
        {
            Ok(()) => {
                clear_error(s);
                "engine_restored"
            }
            Err(e) => {
                if !self.0.closing.load(Ordering::Acquire) {
                    set_error(s, &e);
                }
                "engine_failed"
            }
        };
        drop(live);
        if !self.0.closing.load(Ordering::Acquire) {
            self.notify_change(reason).await;
        }
    }

    /// Запускает сохранённые включённые профили при старте модуля; сбой не блокирует `/ready`.
    pub async fn restore(&self) {
        let Some(profiles) = self.profiles_snapshot() else {
            return;
        };
        let mut jobs = tokio::task::JoinSet::new();
        for &k in self.0.slots.keys() {
            if profiles.get(k).is_some_and(|p| p.enabled) {
                let fleet = self.clone();
                jobs.spawn(async move { fleet.restore_one(k).await });
            }
        }
        while jobs.join_next().await.is_some() {}
    }

    /// Переводит все слоты в режим остановки и немедленно прерывает активные рукопожатия.
    pub fn begin_shutdown(&self) {
        self.0.closing.store(true, Ordering::Release);
        for s in self.0.slots.values() {
            s.cancel.send_replace(());
        }
    }

    pub async fn shutdown(&self) {
        self.begin_shutdown();
        let mut jobs = tokio::task::JoinSet::new();
        for &k in self.0.slots.keys() {
            let fleet = self.clone();
            jobs.spawn(async move {
                let _ = fleet.stop(k).await;
            });
        }
        while jobs.join_next().await.is_some() {}
    }

    pub async fn status(&self) -> Value {
        let profiles = self.profiles_snapshot();
        let mut out = json!({});
        for (&k, s) in &self.0.slots {
            let profile = profiles.as_ref().and_then(|p| p.get(k));
            let saved = profile.is_some_and(|p| p.config.is_some());
            let enabled = saved && profile.is_some_and(|p| p.enabled);
            out[k] = if let Ok(mut live) = s.live.try_lock() {
                let reaped_crash = refresh_live(s, &mut live).await;
                let error = error_slot(s).clone();
                let entry = json!({
                    "available": self.available(k),
                    "running": live.is_some(),
                    "info": live.as_ref().map(|l| &l.info),
                    "saved": saved,
                    "enabled": enabled,
                    "error": error
                });
                drop(live);
                if reaped_crash && !self.0.closing.load(Ordering::Acquire) {
                    self.notify_change("engine_failed").await;
                }
                entry
            } else {
                let error = error_slot(s).clone();
                json!({
                    "available": self.available(k),
                    "busy": true,
                    "saved": saved,
                    "enabled": enabled,
                    "error": error
                })
            };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, BufReader as TokioBufReader};
    use tokio::sync::mpsc;

    const READY_FD_PARSE: &str = r#"ready_fd=
prev=
for arg in "$@"; do
  if [ "$prev" = "--ready-fd" ]; then ready_fd=$arg; fi
  prev=$arg
done
[ -n "$ready_fd" ] || exit 2
"#;

    const SCRIPT: &str = r#"ready_fd=
prev=
for arg in "$@"; do
  if [ "$prev" = "--ready-fd" ]; then ready_fd=$arg; fi
  prev=$arg
done
[ -n "$ready_fd" ] || exit 2
IFS= read -r line
case "$line" in
  *'"oauth_bad":true'*)
    printf '{"error":"oauth_rejected"}\n'
    eval "exec $ready_fd>&-"
    exit 1
    ;;
  *'"v":2'*)
    port=1002
    ;;
  *)
    port=1001
    ;;
esac
printf '{"ready":true,"info":{"socks5_host":"127.0.0.1","socks5_port":%s,"http_connect_host":"127.0.0.1","http_connect_port":%s,"listen":"127.0.0.1:%s","transport":"h2","leak":"nothing"}}\n' "$port" "$port" "$port"
eval "printf '1' >&$ready_fd"
eval "exec $ready_fd>&-"
while IFS= read -r line; do :; done
"#;

    const SPEC_FIREFOX: &[ExecutorSpec] = &[ExecutorSpec {
        kind: "firefox",
        path: "bin/awgm-firefox",
        validator: None,
    }];

    #[derive(Clone, Serialize, Deserialize)]
    struct Data {
        schema: u32,
        #[serde(default, skip_serializing_if = "Profiles::is_empty")]
        engine_profiles: Profiles,
    }
    impl Default for Data {
        fn default() -> Self {
            Self {
                schema: 1,
                engine_profiles: Profiles::new(),
            }
        }
    }
    impl ProfileData for Data {
        fn profiles(&self) -> &Profiles {
            &self.engine_profiles
        }
        fn profiles_mut(&mut self) -> &mut Profiles {
            &mut self.engine_profiles
        }
    }

    struct TmpDir {
        path: PathBuf,
    }
    impl TmpDir {
        fn new(name: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "awgm-freevpn-exec-{name}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(path.join("bin")).unwrap();
            std::fs::create_dir_all(path.join("run")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(path.join("bin"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
            Self { path }
        }
        fn run(&self) -> PathBuf {
            self.path.join("run")
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_exec(dir: &Path, name: &str, body: &str) {
        let src = dir.join(format!("{name}.src"));
        let p = dir.join("bin").join(name);
        std::fs::write(&src, format!("#!/bin/sh\n{body}")).unwrap();
        let status = std::process::Command::new("install")
            .arg("-m755")
            .arg(&src)
            .arg(&p)
            .status()
            .expect("install -m755");
        assert!(status.success(), "install -m755 failed");
        let _ = std::fs::remove_file(&src);
    }

    fn make_fifo(path: &Path) {
        let status = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .expect("mkfifo");
        assert!(status.success(), "mkfifo failed");
    }

    fn store(dir: &TmpDir) -> StoreHandle<Data> {
        awgm_store::load::<Data>(dir.path.join("data.json"), 1, |_| {}).unwrap()
    }

    #[tokio::test]
    async fn firefox_ready_fd_lifecycle_info_filter_and_422_code_preservation() {
        let d = TmpDir::new("lifecycle");
        let s = store(&d);
        let f = Fleet::managed(&d.path, &d.run(), SPEC_FIREFOX, s);
        assert!(!f.available("firefox"));
        assert_eq!(
            f.start("firefox", json!({})).await.unwrap_err().http_status(),
            503
        );

        write_exec(&d.path, "awgm-firefox", SCRIPT);
        assert!(f.available("firefox"));

        // Ошибка 422 сохраняет точный статический код oauth_rejected в GET /engines.
        let err = f.start("firefox", json!({"oauth_bad": true})).await.unwrap_err();
        assert_eq!(err.http_status(), 422);
        assert_eq!(err.code(), "freevpn.engine_rejected");
        assert_eq!(f.status().await["firefox"]["error"], "oauth_rejected");

        // Успешный старт фильтрует неизвестное поле leak и отдаёт безопасный info.
        let info = f.start("firefox", json!({"v": 1})).await.unwrap();
        assert_eq!(info["socks5_port"], 1001);
        assert_eq!(info["transport"], "h2");
        assert!(info.get("leak").is_none());
        let st = f.status().await;
        assert_eq!(st["firefox"]["running"], true);
        assert!(st["firefox"]["error"].is_null());

        f.stop("firefox").await.unwrap();
        assert_eq!(f.status().await["firefox"]["running"], false);
    }

    #[tokio::test]
    async fn pure_ready_fd_succeeds_and_bad_ready_bytes_fail_even_with_stdout_ready() {
        let d = TmpDir::new("ready-strict");
        let f = Fleet::new(&d.path, &d.run(), SPEC_FIREFOX);

        // Чистый --ready-fd без stdout info -> успех с info: {}.
        write_exec(
            &d.path,
            "awgm-firefox",
            &format!(
                "{READY_FD_PARSE}IFS= read -r _cfg\neval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nwhile IFS= read -r _l; do :; done\n"
            ),
        );
        let info = f.start("firefox", json!({})).await.unwrap();
        assert_eq!(info, json!({}));
        f.stop("firefox").await.unwrap();

        // 0 байт, '0' и "11" отклоняются даже при {"ready":true} в stdout.
        for payload in ["", "printf '0'", "printf '11'"] {
            let emit = if payload.is_empty() {
                String::new()
            } else {
                format!("eval \"{payload} >&$ready_fd\"\n")
            };
            write_exec(
                &d.path,
                "awgm-firefox",
                &format!(
                    "{READY_FD_PARSE}IFS= read -r _cfg\nprintf '{{\"ready\":true,\"info\":{{\"listen\":\"127.0.0.1:1080\"}}}}\\n'\n{emit}eval \"exec $ready_fd>&-\"\nwhile IFS= read -r _l; do :; done\n"
                ),
            );
            let err = f.start("firefox", json!({})).await.unwrap_err();
            assert_eq!(err.http_status(), 503, "payload={payload:?}");
        }
    }

    #[tokio::test]
    async fn sigterm_reaps_child_ignoring_stdin_and_preserves_pgid() {
        let d = TmpDir::new("pgid-sigterm");
        let f = Fleet::new(&d.path, &d.run(), SPEC_FIREFOX);
        let pid_file = d.path.join("child.pid");
        let pgid_file = d.path.join("child.pgid");
        let hold_fifo = d.path.join("hold.fifo");
        make_fifo(&hold_fifo);
        let _hold_rw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&hold_fifo)
            .unwrap();
        write_exec(
            &d.path,
            "awgm-firefox",
            &format!(
                "{READY_FD_PARSE}IFS= read -r _cfg\nprintf '%s' \"$$\" > \"{}\"\nps -o pgid= -p \"$$\" | tr -d ' ' > \"{}\"\nexec </dev/null\neval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\ncat \"{}\" >/dev/null &\nblocker=$!\ntrap 'kill \"$blocker\" 2>/dev/null; exit 0' TERM\nwait \"$blocker\"\n",
                pid_file.display(),
                pgid_file.display(),
                hold_fifo.display()
            ),
        );
        f.start("firefox", json!({})).await.unwrap();
        let child_pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        let child_pgid: i32 = std::fs::read_to_string(&pgid_file).unwrap().trim().parse().unwrap();
        // SAFETY: стандартная функция POSIX getpgrp(2) из libc.
        unsafe extern "C" {
            fn getpgrp() -> i32;
        }
        // SAFETY: getpgrp() не принимает указателей и не нарушает память.
        let parent_pgid = unsafe { getpgrp() };
        assert_eq!(child_pgid, parent_pgid);

        f.stop("firefox").await.unwrap();
        // SAFETY: kill(pid, 0) проверяет существование процесса без отправки сигнала.
        let rc = unsafe { kill(child_pid, 0) };
        assert_eq!(rc, -1);
    }

    #[test]
    fn stderr_sanitization_redacts_oauth_hawk_userinfo_and_keys() {
        let secrets = collect_config_secrets(&json!({
            "oauth": {
                "access_token": "SECRET_ACCESS_TOKEN_1234",
                "refresh_token": "SECRET_REFRESH_TOKEN_5678"
            },
            "username": "u",
            "password": "PROXY_PASSWORD_999"
        }));
        let raw = b"\x1b[31mAuthorization: Bearer SECRET_ACCESS_TOKEN_1234 Hawk id=\"abc\", mac=\"XYZ123\" https://bob:PROXY_PASSWORD_999@proxy.test/x refresh_token=SECRET_REFRESH_TOKEN_5678 AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\x1b[0m";
        let clean = sanitize_stderr_line(raw, &secrets).unwrap();
        assert!(!clean.contains("SECRET_ACCESS_TOKEN_1234"), "{clean}");
        assert!(!clean.contains("SECRET_REFRESH_TOKEN_5678"), "{clean}");
        assert!(!clean.contains("PROXY_PASSWORD_999"), "{clean}");
        assert!(!clean.contains("XYZ123"), "{clean}");
        assert!(
            !clean.contains("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="),
            "{clean}"
        );
        assert!(!clean.contains('\x1b'), "{clean}");
    }

    #[tokio::test]
    async fn profile_save_rollback_restore_and_delete() {
        let d = TmpDir::new("profile");
        write_exec(&d.path, "awgm-firefox", SCRIPT);
        let s = store(&d);
        let f = Fleet::managed(&d.path, &d.run(), SPEC_FIREFOX, s.clone());

        f.put_profile("firefox", json!({"enabled": true, "config": {"v": 1, "secret": "S1"}}))
            .await
            .unwrap();
        assert_eq!(f.status().await["firefox"]["info"]["socks5_port"], 1001);
        let dbg_str = format!("{:?}", s.get().profiles());
        assert!(!dbg_str.contains("S1"), "Debug не должен раскрывать секрет");

        // Отказ новой конфигурации откатывает живой процесс на прежнюю версию v=1.
        let err = f
            .put_profile("firefox", json!({"enabled": true, "config": {"oauth_bad": true}}))
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 422);
        assert_eq!(err.code(), "freevpn.engine_rejected");
        assert_eq!(f.status().await["firefox"]["running"], true);
        assert_eq!(f.status().await["firefox"]["info"]["socks5_port"], 1001);

        // Остановка и восстановление новым Fleet из файла данных.
        f.shutdown().await;
        let f2 = Fleet::managed(&d.path, &d.run(), SPEC_FIREFOX, s.clone());
        f2.restore().await;
        assert_eq!(f2.status().await["firefox"]["running"], true);
        assert_eq!(f2.status().await["firefox"]["info"]["socks5_port"], 1001);

        // Удаление останавливает и забывает профиль.
        f2.delete_profile("firefox").await.unwrap();
        let st = f2.status().await;
        assert_eq!(st["firefox"]["running"], false);
        assert_eq!(st["firefox"]["saved"], false);
        assert_eq!(st["firefox"]["enabled"], false);
    }

    #[tokio::test]
    async fn unexpected_child_exit_captures_post_ready_error_and_clears_on_restart() {
        let d = TmpDir::new("post-ready-err");
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<&'static str>();
        let hook: ChangeHook = Arc::new(move |reason| {
            let _ = ev_tx.send(reason);
            Box::pin(async {})
        });
        let f = Fleet::managed_with_hooks(&d.path, &d.run(), SPEC_FIREFOX, store(&d), Some(hook));
        let gate_fifo = d.path.join("gate.fifo");
        let done_fifo = d.path.join("done.fifo");
        make_fifo(&gate_fifo);
        make_fifo(&done_fifo);
        let mut gate_rw = OpenOptions::new().read(true).write(true).open(&gate_fifo).unwrap();
        let done_rx = pipe::OpenOptions::new()
            .read_write(true)
            .open_receiver(&done_fifo)
            .unwrap();

        write_exec(
            &d.path,
            "awgm-firefox",
            &format!(
                "{READY_FD_PARSE}IFS= read -r _cfg\neval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nIFS= read -r cmd < \"{}\"\nif [ \"$cmd\" = \"crash\" ]; then\n  printf 'post_ready_error: proxy_failed\\n' >&2\n  printf 'bye\\n' > \"{}\"\n  exit 1\nfi\nwhile IFS= read -r _l; do :; done\n",
                gate_fifo.display(),
                done_fifo.display()
            ),
        );
        f.start("firefox", json!({})).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(5), ev_rx.recv()).await.unwrap(),
            Some("engine_started")
        );

        // Командуем дочернему процессу завершиться с post_ready_error и ждём реальное
        // событие `engine_failed` от фонового наблюдателя выхода (без доступа к `slot.live` и без sleep).
        std::io::Write::write_all(&mut gate_rw, b"crash\n").unwrap();
        std::io::Write::flush(&mut gate_rw).unwrap();
        let mut line = String::new();
        timeout(
            Duration::from_secs(5),
            TokioBufReader::new(done_rx).read_line(&mut line),
        )
        .await
        .expect("таймаут ожидания bye по FIFO")
        .unwrap();
        assert_eq!(line.trim(), "bye");

        assert_eq!(
            timeout(Duration::from_secs(5), ev_rx.recv()).await.unwrap(),
            Some("engine_failed")
        );
        let st = f.status().await;
        assert_eq!(st["firefox"]["running"], false);
        assert_eq!(st["firefox"]["error"], "proxy_failed");

        // Повторный запуск очищает ошибку.
        std::io::Write::write_all(&mut gate_rw, b"stay\n").unwrap();
        std::io::Write::flush(&mut gate_rw).unwrap();
        f.start("firefox", json!({})).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(5), ev_rx.recv()).await.unwrap(),
            Some("engine_started")
        );
        let st2 = f.status().await;
        assert_eq!(st2["firefox"]["running"], true);
        assert!(st2["firefox"]["error"].is_null());
        f.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_cancels_hung_restore_within_core_budget() {
        let d = TmpDir::new("restore-cancel");
        let started_fifo = d.path.join("started.fifo");
        let hold_fifo = d.path.join("hold.fifo");
        make_fifo(&started_fifo);
        make_fifo(&hold_fifo);
        let started_rx = pipe::OpenOptions::new()
            .read_write(true)
            .open_receiver(&started_fifo)
            .unwrap();
        let _hold_rw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&hold_fifo)
            .unwrap();

        write_exec(
            &d.path,
            "awgm-firefox",
            &format!(
                "{READY_FD_PARSE}IFS= read -r _cfg\ntrap '' TERM\nprintf 'started\\n' > \"{}\"\nIFS= read -r _never < \"{}\"\n",
                started_fifo.display(),
                hold_fifo.display()
            ),
        );
        let s = store(&d);
        s.update(|data: &mut Data| -> Result<(), ()> {
            data.engine_profiles.insert(
                "firefox".to_owned(),
                Profile {
                    enabled: true,
                    config: Some(json!({"v": 1})),
                },
            );
            Ok(())
        })
        .await
        .unwrap();

        let f = Fleet::managed(&d.path, &d.run(), SPEC_FIREFOX, s);
        let f_restore = f.clone();
        let restore_task = tokio::spawn(async move {
            f_restore.restore().await;
        });

        let mut started_line = String::new();
        timeout(
            Duration::from_secs(5),
            TokioBufReader::new(started_rx).read_line(&mut started_line),
        )
        .await
        .expect("таймаут ожидания started по FIFO")
        .unwrap();
        assert_eq!(started_line.trim(), "started");

        let started = std::time::Instant::now();
        f.shutdown().await;
        restore_task.await.unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "shutdown занял слишком много времени: {:?}",
            started.elapsed()
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn current_symlink_pinning_and_redirection_rejection() {
        use std::os::unix::fs::symlink;

        let d = TmpDir::new("current-pin");
        let home = d.path.join("freevpn");
        let v1 = home.join("2.22.1");
        let v2 = home.join("9.9.9");
        std::fs::create_dir_all(v1.join("bin")).unwrap();
        std::fs::create_dir_all(v2.join("bin")).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&v1, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(v1.join("bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&v2, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(v2.join("bin"), std::fs::Permissions::from_mode(0o755)).unwrap();

        let env_dump = d.path.join("env.txt");
        write_exec(
            &v1,
            "awgm-firefox",
            &format!(
                "{READY_FD_PARSE}IFS= read -r _cfg\nprintf '%s' \"$AWGM_MODULE_DIR\" > \"{}\"\nprintf '{{\"ready\":true,\"info\":{{\"listen\":\"127.0.0.1:1080\",\"transport\":\"h2\"}}}}\\n'\neval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nwhile IFS= read -r _l; do :; done\n",
                env_dump.display()
            ),
        );
        write_exec(&v2, "awgm-firefox", SCRIPT);

        let current = home.join("current");
        symlink("2.22.1", &current).unwrap();

        let f = Fleet::new(&current, &d.run(), SPEC_FIREFOX);
        assert!(f.available("firefox"));
        f.start("firefox", json!({})).await.unwrap();
        assert_eq!(std::fs::read_to_string(&env_dump).unwrap(), v1.to_string_lossy());
        f.stop("firefox").await.unwrap();

        // Перенаправление current -> 9.9.9 после фиксации отвергается.
        std::fs::remove_file(&current).unwrap();
        symlink("9.9.9", &current).unwrap();
        assert!(!f.available("firefox"));
        assert_eq!(
            f.start("firefox", json!({})).await.unwrap_err().http_status(),
            503
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn untrusted_symlinks_and_permissions_are_rejected() {
        use std::os::unix::fs::symlink;

        let d = TmpDir::new("sec-matrix");
        let home = d.path.join("freevpn");
        let ver = home.join("2.22.1");
        std::fs::create_dir_all(ver.join("bin")).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&ver, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(ver.join("bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
        write_exec(&ver, "awgm-firefox", SCRIPT);

        // Симлинк с именем не `current` отклоняется.
        let wrong_name = home.join("latest");
        symlink("2.22.1", &wrong_name).unwrap();
        assert!(open_trusted_module_root(&wrong_name).is_none());

        // Абсолютная цель или `..` отклоняются.
        let abs_cur = d.path.join("abs");
        std::fs::create_dir_all(&abs_cur).unwrap();
        let bad_cur = abs_cur.join("current");
        symlink(&ver, &bad_cur).unwrap();
        assert!(open_trusted_module_root(&bad_cur).is_none());

        // Мир-записываемый бинарь (0777) отклоняется.
        let bin = ver.join("bin/awgm-firefox");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o777)).unwrap();
        let f = Fleet::new(&ver, &d.run(), SPEC_FIREFOX);
        assert!(!f.available("firefox"));

        // Симлинк вместо бинаря отклоняется.
        std::fs::remove_file(&bin).unwrap();
        let target = d.path.join("real-bin");
        std::fs::write(&target, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&target, &bin).unwrap();
        assert!(!f.available("firefox"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn real_elf_binary_uses_proc_self_fd_exec_path() {
        let d = TmpDir::new("real-elf");
        let bin_dir = d.path.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::set_permissions(&d.path, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&bin_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Копируем настоящий ELF-бинарь (`/bin/true` или `/usr/bin/true`) в `bin/awgm-firefox`:
        // ветка `is_elf` запускает его через `/proc/self/fd/<fd>` (без `ENOENT`), процесс сразу
        // завершается с кодом 0 без записи `'1'` в `--ready-fd` → честный отказ 503 без паники.
        let src_elf = ["/bin/true", "/usr/bin/true"]
            .into_iter()
            .map(Path::new)
            .find(|p| p.is_file())
            .expect("на Linux должен существовать /bin/true или /usr/bin/true");
        let dst_elf = bin_dir.join("awgm-firefox");
        std::fs::copy(src_elf, &dst_elf).unwrap();
        std::fs::set_permissions(&dst_elf, std::fs::Permissions::from_mode(0o755)).unwrap();

        let magic = std::fs::read(&dst_elf).unwrap();
        assert_eq!(&magic[..4], b"\x7fELF");

        let f = Fleet::new(&d.path, &d.run(), SPEC_FIREFOX);
        assert!(f.available("firefox"));
        let err = f.start("firefox", json!({})).await.unwrap_err();
        assert_eq!(err.http_status(), 503);
        assert_eq!(f.status().await["firefox"]["running"], false);
    }
}
