//! Загрузка и строгая валидация файла конфигурации `0600` (`mtproto-runtime.json`)
//! по контракту `MODULES.md §8` и `B5`/`B8`/`B32`/`B38`.
//!
//! Секреты пользователей и пароли SOCKS5 никогда не попадают в `Debug`, ошибки и логи;
//! исходный буфер прочитанного файла затирается через `Zeroizing`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::{Zeroize, Zeroizing};

use crate::egress::{UpstreamSpec, normalize_upstreams, validate_upstreams};
use crate::protocol::{TelegramProxyConfig, TelegramUserSpec};

/// Максимальный размер файла конфигурации исполнителя (защита ОЗУ роутера).
pub const MAX_CONFIG_FILE_BYTES: usize = 262_144;
/// Минимальный допустимый прямой TCP-порт MTProto (`B5`).
pub const DIRECT_PORT_MIN: u16 = 1024;
/// Зарезервированные внутренние порты модуля `telegram` (`PortPolicy::module_internal`).
const RESERVED_MODULE_PORTS: [u16; 4] = [2398, 8084, 8085, 8086];
/// Домен маскировки Fake-TLS по умолчанию (`B25`, `B38`).
pub const DEFAULT_TLS_DOMAIN: &str = "ya.ru";

/// Секретная строка (MTProto-секрет или пароль SOCKS5): затирается при `Drop`,
/// скрыта в `Debug` и не реализует `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Serialize for SecretString {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self(String::deserialize(deserializer)?))
    }
}

/// Один авторизованный пользователь в `mtproto-runtime.json`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkerUser {
    pub id: String,
    pub secret: SecretString,
}

impl fmt::Debug for WorkerUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerUser")
            .field("id", &self.id)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

/// Минимальная очищенная спецификация исполнителя `mtproto-runtime.json`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MtprotoWorkerSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_listen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_listen: Option<String>,
    #[serde(default)]
    pub tls_domain: String,
    pub users: Vec<WorkerUser>,
    #[serde(default)]
    pub upstreams: Vec<UpstreamSpec>,
}

impl fmt::Debug for MtprotoWorkerSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MtprotoWorkerSpec")
            .field("direct_listen", &self.direct_listen)
            .field("raw_listen", &self.raw_listen)
            .field("tls_domain", &self.tls_domain)
            .field("users_count", &self.users.len())
            .field("upstreams_count", &self.upstreams.len())
            .finish()
    }
}

/// Проверенная конфигурация для запуска [`crate::runtime::MtprotoRuntime`].
#[derive(Debug, Clone)]
pub struct ValidatedConfig {
    pub proxy_config: TelegramProxyConfig,
    pub upstreams: Vec<UpstreamSpec>,
    pub direct_listen: Option<SocketAddr>,
    pub raw_listen: Option<SocketAddr>,
}

impl MtprotoWorkerSpec {
    /// Проверяет спецификацию и преобразует её в готовую конфигурацию рантайма.
    pub fn into_validated(self) -> Result<ValidatedConfig, &'static str> {
        validate_upstreams(&self.upstreams).map_err(|_| "invalid_config")?;
        if self.direct_listen.is_none() && self.raw_listen.is_none() {
            return Err("invalid_config");
        }

        let direct_listen = match self.direct_listen.as_deref() {
            Some(raw) => {
                let addr = raw
                    .trim()
                    .parse::<SocketAddr>()
                    .map_err(|_| "invalid_listen")?;
                validate_direct_port(addr.port())?;
                Some(addr)
            }
            None => None,
        };

        let raw_listen = match self.raw_listen.as_deref() {
            Some(raw) => {
                let addr = raw
                    .trim()
                    .parse::<SocketAddr>()
                    .map_err(|_| "invalid_listen")?;
                if !addr.ip().is_loopback() || addr.port() == 0 {
                    return Err("invalid_listen");
                }
                Some(addr)
            }
            None => None,
        };

        if let (Some(d), Some(r)) = (direct_listen, raw_listen)
            && d.port() == r.port()
            && (d.ip().is_unspecified() || d.ip() == r.ip())
        {
            return Err("port_conflict");
        }

        if self.users.is_empty() {
            return Err("no_active_secret");
        }

        let allow_mtproto = direct_listen.is_some();
        let allow_web = raw_listen.is_some();
        let mut users = Vec::with_capacity(self.users.len());
        let mut seen_ids = HashSet::with_capacity(self.users.len());
        let mut seen_secrets = HashSet::with_capacity(self.users.len());

        for user in &self.users {
            let id = user.id.trim().to_owned();
            if id.is_empty() || !seen_ids.insert(id.to_ascii_lowercase()) {
                return Err("invalid_user");
            }
            let secret_key = TelegramUserSpec::parse_secret_key(user.secret.expose())
                .map_err(|_| "invalid_secret")?;
            if secret_key == [0u8; 16] {
                return Err("invalid_secret");
            }
            if !seen_secrets.insert(secret_key) {
                return Err("invalid_user");
            }
            users.push(TelegramUserSpec {
                id,
                secret_key,
                allow_mtproto,
                allow_web,
                max_ips: 0,
            });
        }

        let tls_domain = effective_tls_domain(&self.tls_domain);
        let upstreams = normalize_upstreams(&self.upstreams)
            .into_iter()
            .filter(|u| u.enabled)
            .collect();

        Ok(ValidatedConfig {
            proxy_config: TelegramProxyConfig {
                tls_domain,
                dc_overrides: HashMap::new(),
                users,
            },
            upstreams,
            direct_listen,
            raw_listen,
        })
    }
}

/// Нормализует домен маскировки Fake-TLS (`ya.ru` при пустом значении).
pub fn effective_tls_domain(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        DEFAULT_TLS_DOMAIN.to_owned()
    } else {
        trimmed
    }
}

/// Проверяет прямой TCP-порт MTProto (`1024..=65535`, вне зарезервированных портов модуля).
pub fn validate_direct_port(port: u16) -> Result<(), &'static str> {
    if port < DIRECT_PORT_MIN || RESERVED_MODULE_PORTS.contains(&port) {
        return Err("invalid_port");
    }
    Ok(())
}

/// Читает и проверяет файл конфигурации `0600` (обычный файл без симлинков в пути, ≤ 256 КиБ).
pub fn load_config_file(path: &Path) -> Result<MtprotoWorkerSpec, &'static str> {
    reject_ancestor_symlinks(path)?;
    let link_meta = fs::symlink_metadata(path).map_err(|_| "invalid_config")?;
    if link_meta.file_type().is_symlink() || !link_meta.file_type().is_file() {
        return Err("invalid_config");
    }
    let file = open_regular_no_follow(path).map_err(|_| "invalid_config")?;
    let meta = file.metadata().map_err(|_| "invalid_config")?;
    if !meta.file_type().is_file() {
        return Err("invalid_config");
    }
    {
        use std::os::unix::fs::MetadataExt;
        if link_meta.dev() != meta.dev() || link_meta.ino() != meta.ino() {
            return Err("invalid_config");
        }
    }
    if meta.permissions().mode() & 0o777 != 0o600 || meta.len() > MAX_CONFIG_FILE_BYTES as u64 {
        return Err("invalid_config");
    }
    reject_ancestor_symlinks(path)?;

    let mut limited = file.take((MAX_CONFIG_FILE_BYTES + 1) as u64);
    let mut raw = Zeroizing::new(Vec::new());
    limited
        .read_to_end(&mut raw)
        .map_err(|_| "invalid_config")?;
    if raw.len() > MAX_CONFIG_FILE_BYTES {
        return Err("invalid_config");
    }
    serde_json::from_slice::<MtprotoWorkerSpec>(&raw).map_err(|_| "invalid_config")
}

fn reject_ancestor_symlinks(path: &Path) -> Result<(), &'static str> {
    let components: Vec<Component<'_>> = path.components().collect();
    let Some((_, parents)) = components.split_last() else {
        return Err("invalid_config");
    };
    let mut prefix = PathBuf::new();
    for component in parents {
        prefix.push(component.as_os_str());
        match component {
            Component::RootDir
            | Component::Prefix(_)
            | Component::CurDir
            | Component::ParentDir => continue,
            Component::Normal(_) => {}
        }
        let meta = fs::symlink_metadata(&prefix).map_err(|_| "invalid_config")?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("invalid_config");
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
const LINUX_OPEN_FLAGS: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK;

#[cfg(target_os = "linux")]
fn open_regular_no_follow(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(LINUX_OPEN_FLAGS)
        .open(path)
}

#[cfg(not(target_os = "linux"))]
fn open_regular_no_follow(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new().read(true).open(path)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{MAX_CONFIG_FILE_BYTES, MtprotoWorkerSpec, load_config_file};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "awgm-mtproto-cfg-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    fn valid_json() -> &'static str {
        r#"{
            "directListen": "127.0.0.1:18443",
            "rawListen": "127.0.0.1:12398",
            "tlsDomain": "",
            "users": [{"id": "u1", "secret": "00112233445566778899aabbccddeeff"}],
            "upstreams": [{"id": "up-1", "kind": "direct", "device": "", "address": "", "username": "", "password": "", "weight": 1, "enabled": true}]
        }"#
    }

    #[test]
    fn load_config_file_enforces_mode_0600_no_symlink_and_size_limit() {
        let dir = temp_dir("perm");
        let cfg = dir.join("mtproto-runtime.json");
        fs::write(&cfg, valid_json()).expect("write");

        fs::set_permissions(&cfg, fs::Permissions::from_mode(0o644)).expect("chmod 644");
        assert_eq!(load_config_file(&cfg).err(), Some("invalid_config"));

        fs::set_permissions(&cfg, fs::Permissions::from_mode(0o600)).expect("chmod 600");
        let spec = load_config_file(&cfg).expect("0600 ok");
        let validated = spec.into_validated().expect("validated");
        assert_eq!(validated.proxy_config.tls_domain, "ya.ru");
        assert_eq!(validated.proxy_config.users.len(), 1);

        let link = dir.join("link.json");
        symlink(&cfg, &link).expect("symlink");
        assert_eq!(load_config_file(&link).err(), Some("invalid_config"));

        let big = dir.join("big.json");
        fs::write(&big, vec![b' '; MAX_CONFIG_FILE_BYTES + 1]).expect("write big");
        fs::set_permissions(&big, fs::Permissions::from_mode(0o600)).expect("chmod");
        assert_eq!(load_config_file(&big).err(), Some("invalid_config"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn spec_validation_enforces_b38_ports_users_and_unknown_fields() {
        let unknown = r#"{"directListen":"127.0.0.1:18443","tlsDomain":"ya.ru","users":[{"id":"u1","secret":"00112233445566778899aabbccddeeff"}],"bogus":1}"#;
        assert!(serde_json::from_str::<MtprotoWorkerSpec>(unknown).is_err());

        let non_loopback_raw = r#"{"rawListen":"192.0.2.10:12398","tlsDomain":"ya.ru","users":[{"id":"u1","secret":"00112233445566778899aabbccddeeff"}]}"#;
        let spec: MtprotoWorkerSpec = serde_json::from_str(non_loopback_raw).unwrap();
        assert_eq!(spec.into_validated().err(), Some("invalid_listen"));

        let reserved_direct = r#"{"directListen":"127.0.0.1:2398","tlsDomain":"ya.ru","users":[{"id":"u1","secret":"00112233445566778899aabbccddeeff"}]}"#;
        let spec: MtprotoWorkerSpec = serde_json::from_str(reserved_direct).unwrap();
        assert_eq!(spec.into_validated().err(), Some("invalid_port"));

        let conflict = r#"{"directListen":"0.0.0.0:18443","rawListen":"127.0.0.1:18443","tlsDomain":"ya.ru","users":[{"id":"u1","secret":"00112233445566778899aabbccddeeff"}]}"#;
        let spec: MtprotoWorkerSpec = serde_json::from_str(conflict).unwrap();
        assert_eq!(spec.into_validated().err(), Some("port_conflict"));

        let empty_users = r#"{"directListen":"127.0.0.1:18443","tlsDomain":"ya.ru","users":[]}"#;
        let spec: MtprotoWorkerSpec = serde_json::from_str(empty_users).unwrap();
        assert_eq!(spec.into_validated().err(), Some("no_active_secret"));

        let zero_secret = r#"{"directListen":"127.0.0.1:18443","tlsDomain":"ya.ru","users":[{"id":"u1","secret":"00000000000000000000000000000000"}]}"#;
        let spec: MtprotoWorkerSpec = serde_json::from_str(zero_secret).unwrap();
        assert_eq!(spec.into_validated().err(), Some("invalid_secret"));

        let dup_user = r#"{"directListen":"127.0.0.1:18443","tlsDomain":"ya.ru","users":[{"id":"U1","secret":"00112233445566778899aabbccddeeff"},{"id":"u1","secret":"ffeeddccbbaa99887766554433221100"}]}"#;
        let spec: MtprotoWorkerSpec = serde_json::from_str(dup_user).unwrap();
        assert_eq!(spec.into_validated().err(), Some("invalid_user"));
    }
}
