//! Офлайн-интеграционные тесты реального бинаря `awgm-mtproto`:
//! контракт `--ready-fd <fd>`, файл `0600` в `AWGM_RUN_DIR`, `mtproto-stats.sock`,
//! fail-closed валидация (отсутствие утечки секретов) и штатная остановка `SIGTERM`.

use std::fs;
use std::io::{self, Read};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use awgm_mtproto::config::validate_direct_port;
use awgm_mtproto::stats::MTPROTO_STATS_SOCK;

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mtproto");
const SECRET_SENTINEL: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
const PASSWORD_SENTINEL: &str = "super-secret-socks5-pass-9911";

struct TempRunDir {
    path: PathBuf,
}

impl TempRunDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "awgm-mtp-it-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create run dir");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn free_loopback_ports() -> (u16, u16) {
    let mut held = Vec::new();
    let direct = loop {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind direct probe");
        let port = listener.local_addr().unwrap().port();
        if validate_direct_port(port).is_ok() {
            held.push(listener);
            break port;
        }
    };
    let raw = loop {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind raw probe");
        let port = listener.local_addr().unwrap().port();
        if port != direct {
            held.push(listener);
            break port;
        }
    };
    drop(held);
    (direct, raw)
}

fn write_config_0600(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, content).expect("write config");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    path
}

fn valid_config_json(direct_port: u16, raw_port: u16) -> String {
    // Поля `device`/`address`/`username`/`password` опущены, как их сериализует `awgm-mod-telegram`
    // (`skip_serializing_if = "String::is_empty"` / `"Option::is_none"`).
    serde_json::json!({
        "directListen": format!("127.0.0.1:{direct_port}"),
        "rawListen": format!("127.0.0.1:{raw_port}"),
        "tlsDomain": "example.com",
        "users": [
            { "id": "user-1", "secret": SECRET_SENTINEL }
        ],
        "upstreams": [
            {
                "id": "up-1",
                "kind": "direct",
                "weight": 1,
                "enabled": true
            }
        ]
    })
    .to_string()
}

fn spawn_with_ready_fd(
    config: &Path,
    run_dir: &Path,
    stats_sock: Option<&Path>,
) -> (Child, std::io::PipeReader) {
    let (ready_rx, ready_tx) = io::pipe().expect("pipe");
    let fd = ready_tx.as_raw_fd();
    let mut cmd = Command::new(BIN);
    cmd.arg("--config")
        .arg(config)
        .arg("--ready-fd")
        .arg(fd.to_string());
    if let Some(sock) = stats_sock {
        cmd.arg("--stats-sock").arg(sock);
    }
    cmd.env_clear()
        .env("AWGM_RUN_DIR", run_dir)
        .env("TMPDIR", run_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: между `fork` и `exec` выполняется только async-signal-safe `fcntl`,
    // снимающий `FD_CLOEXEC` только у переданного `--ready-fd` в дочернем процессе.
    unsafe {
        cmd.pre_exec(move || match libc::fcntl(fd, libc::F_SETFD, 0) {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let child = cmd.spawn().expect("spawn awgm-mtproto");
    drop(ready_tx);
    (child, ready_rx)
}

#[test]
fn version_and_check_cli_work_without_opening_sockets() {
    let ver = Command::new(BIN).arg("--version").output().expect("version");
    assert!(ver.status.success());
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(stdout.starts_with("awgm-mtproto "), "{stdout}");

    let dir = TempRunDir::new("check");
    let (direct, raw) = free_loopback_ports();
    let good = write_config_0600(dir.path(), "mtproto-runtime.json", &valid_config_json(direct, raw));
    let ok = Command::new(BIN)
        .args(["--check", "--config"])
        .arg(&good)
        .output()
        .expect("check ok");
    assert!(ok.status.success());

    let bad = write_config_0600(
        dir.path(),
        "bad.json",
        &serde_json::json!({
            "rawListen": "192.0.2.5:12398",
            "tlsDomain": "ya.ru",
            "users": [{ "id": "u1", "secret": SECRET_SENTINEL }],
            "upstreams": []
        })
        .to_string(),
    );
    let err = Command::new(BIN)
        .args(["--check", "--config"])
        .arg(&bad)
        .output()
        .expect("check bad");
    assert_eq!(err.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&err.stderr);
    assert_eq!(stderr.trim(), "error=invalid_listen");
    assert!(!stderr.contains(SECRET_SENTINEL));
}

#[test]
fn ready_fd_signals_byte_one_serves_listeners_and_stats_and_stops_cleanly_on_sigterm() {
    let dir = TempRunDir::new("ready");
    let (direct, raw) = free_loopback_ports();
    let cfg = write_config_0600(
        dir.path(),
        "mtproto-runtime.json",
        &valid_config_json(direct, raw),
    );

    let stats_path = dir.path().join(MTPROTO_STATS_SOCK);
    let (child, mut ready_rx) = spawn_with_ready_fd(&cfg, dir.path(), Some(&stats_path));

    // Ждём ровно 1 байт `'1'` и закрытие канала — никакого опроса и sleep (`MODULES.md §3`).
    let mut ready_bytes = Vec::new();
    ready_rx.read_to_end(&mut ready_bytes).expect("read ready-fd");
    assert_eq!(ready_bytes, b"1");

    // Оба слушателя реально принимают соединения.
    drop(TcpStream::connect((Ipv4Addr::LOCALHOST, direct)).expect("direct listens"));
    drop(TcpStream::connect((Ipv4Addr::LOCALHOST, raw)).expect("raw listens"));

    // Сокет статистики существует, имеет права 0600 и отдаёт JSON счётчика.
    let mode = fs::symlink_metadata(&stats_path)
        .expect("stats sock")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let mut stats_stream = UnixStream::connect(&stats_path).expect("connect stats sock");
    let mut stats_line = String::new();
    stats_stream.read_to_string(&mut stats_line).expect("read stats");
    assert_eq!(stats_line, "{\"connectedCount\":0}\n");

    // Штатная остановка по SIGTERM: код 0, сокет статистики удалён, порты свободны.
    let pid = child.id() as libc::pid_t;
    // SAFETY: `pid` принадлежит незавершённому дочернему процессу этого теста.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let output = child.wait_with_output().expect("wait child");
    assert!(
        output.status.success(),
        "expected exit 0, got {:?}, stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!stats_path.exists(), "stats socket must be cleaned up");
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, direct)).is_ok());
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, raw)).is_ok());
}

#[test]
fn fail_closed_configs_and_bind_conflict_close_ready_fd_empty_without_leaking_secrets() {
    let dir = TempRunDir::new("fail");
    let (direct, raw) = free_loopback_ports();

    let cases: Vec<(&str, String, Option<u32>, i32, &str)> = vec![
        (
            "mode_644",
            valid_config_json(direct, raw),
            Some(0o644),
            2,
            "error=invalid_config",
        ),
        (
            "unknown_field",
            serde_json::json!({
                "directListen": format!("127.0.0.1:{direct}"),
                "tlsDomain": "ya.ru",
                "users": [{ "id": "u1", "secret": SECRET_SENTINEL }],
                "upstreams": [{
                    "id": "s1",
                    "kind": "socks5",
                    "address": "127.0.0.1:1080",
                    "username": "alice",
                    "password": PASSWORD_SENTINEL,
                    "weight": 1,
                    "enabled": true
                }],
                "extra": true
            })
            .to_string(),
            None,
            2,
            "error=invalid_config",
        ),
        (
            "non_loopback_raw",
            serde_json::json!({
                "rawListen": "192.0.2.10:12398",
                "tlsDomain": "ya.ru",
                "users": [{ "id": "u1", "secret": SECRET_SENTINEL }]
            })
            .to_string(),
            None,
            2,
            "error=invalid_listen",
        ),
        (
            "reserved_direct_port",
            serde_json::json!({
                "directListen": "127.0.0.1:2398",
                "tlsDomain": "ya.ru",
                "users": [{ "id": "u1", "secret": SECRET_SENTINEL }]
            })
            .to_string(),
            None,
            2,
            "error=invalid_port",
        ),
        (
            "port_conflict",
            serde_json::json!({
                "directListen": format!("0.0.0.0:{direct}"),
                "rawListen": format!("127.0.0.1:{direct}"),
                "tlsDomain": "ya.ru",
                "users": [{ "id": "u1", "secret": SECRET_SENTINEL }]
            })
            .to_string(),
            None,
            2,
            "error=port_conflict",
        ),
        (
            "no_users",
            serde_json::json!({
                "directListen": format!("127.0.0.1:{direct}"),
                "tlsDomain": "ya.ru",
                "users": []
            })
            .to_string(),
            None,
            2,
            "error=no_active_secret",
        ),
    ];

    for (name, body, mode_override, want_exit, want_stderr) in cases {
        let cfg = write_config_0600(dir.path(), &format!("{name}.json"), &body);
        if let Some(mode) = mode_override {
            fs::set_permissions(&cfg, fs::Permissions::from_mode(mode)).expect("chmod");
        }
        let (child, mut ready_rx) = spawn_with_ready_fd(&cfg, dir.path(), None);
        let mut ready_bytes = Vec::new();
        ready_rx.read_to_end(&mut ready_bytes).expect("read ready");
        assert!(ready_bytes.is_empty(), "{name}: ready-fd must stay empty");

        let output = child.wait_with_output().expect("wait");
        assert_eq!(output.status.code(), Some(want_exit), "{name}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stderr.trim(), want_stderr, "{name}");
        assert!(!stderr.contains(SECRET_SENTINEL), "{name}: secret in stderr");
        assert!(!stdout.contains(SECRET_SENTINEL), "{name}: secret in stdout");
        assert!(!stderr.contains(PASSWORD_SENTINEL), "{name}: password in stderr");
        assert!(!stdout.contains(PASSWORD_SENTINEL), "{name}: password in stdout");
    }

    // Символическая ссылка на файл конфигурации отклоняется.
    let target = write_config_0600(dir.path(), "real.json", &valid_config_json(direct, raw));
    let link = dir.path().join("link.json");
    symlink(&target, &link).expect("symlink");
    let (child, mut ready_rx) = spawn_with_ready_fd(&link, dir.path(), None);
    let mut ready_bytes = Vec::new();
    ready_rx.read_to_end(&mut ready_bytes).expect("read ready");
    assert!(ready_bytes.is_empty());
    let output = child.wait_with_output().expect("wait");
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "error=invalid_config");

    // Занятый raw-порт: отказ `bind_raw_failed` (код 1), пустой ready-fd, а первый direct-порт освобождён.
    let _blocker = TcpListener::bind((Ipv4Addr::LOCALHOST, raw)).expect("occupy raw");
    let (child, mut ready_rx) = spawn_with_ready_fd(&target, dir.path(), None);
    let mut ready_bytes = Vec::new();
    ready_rx.read_to_end(&mut ready_bytes).expect("read ready");
    assert!(ready_bytes.is_empty());
    let output = child.wait_with_output().expect("wait");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "error=bind_raw_failed");
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, direct)).is_ok());
}
