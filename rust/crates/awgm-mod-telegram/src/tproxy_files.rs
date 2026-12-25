//! Системная загрузка файлов `tproxy` (`config.json`, `profiles.json`, `token.key`).
//!
//! Повторяет поведение Go `tproxy/config.Load` и `ReadTokenKey` (`B31`, `B53`, `B55`, `B56`):
//! строгий разбор JSON, значения по умолчанию, разрешение относительных путей от каталога
//! конфигурации, переопределение файла профилей, проверка прав `0600` (с правилами
//! `CREDENTIALS_DIRECTORY` только для профилей), отклонение символических ссылок и
//! необычных файлов, ограниченное чтение через дескриптор. Криптография (маркеры доступа,
//! подписи токенов) здесь не вычисляется. Тексты ошибок не содержат данных файлов и секретов.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

use crate::candidate::{RenderedEndpointArtifact, StagedWebArtifacts};
use crate::config::{
    ValidatedTproxyConfig, ValidatedTproxyProfile, parse_strict_json, validate_tproxy_config_json,
    validate_tproxy_profiles_json,
};
use crate::tproxy_runtime::{TproxyApplyReport, TproxyEndpointInput, TproxyIo, TproxyRuntime};

/// Максимальный размер файла конфигурации `tproxy`, читаемый через дескриптор.
pub const MAX_TPROXY_CONFIG_BYTES: usize = 1024 * 1024;

/// Максимальный размер файла профилей `tproxy`, читаемый через дескриптор.
pub const MAX_TPROXY_PROFILES_BYTES: usize = 1024 * 1024;

/// Длина ключа подписи токенов `tproxy` в байтах.
pub const TOKEN_KEY_BYTES: usize = 32;

/// Ошибка системной загрузки файлов `tproxy`.
///
/// Все варианты содержат только статическое описание: пути, содержимое файлов и секреты
/// в ошибку не попадают.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TproxyFilesError {
    /// Файл конфигурации отсутствует, не является обычным файлом, является символической
    /// ссылкой, превышает предел или не читается.
    #[error("не удалось прочитать или проверить файл конфигурации tproxy")]
    ConfigFile,
    /// Конфигурация не прошла строгую типизированную проверку (`B53`, `B55`, `B56`).
    #[error("конфигурация tproxy не прошла проверку")]
    InvalidConfig,
    /// Файл профилей отсутствует, не является обычным файлом, является символической
    /// ссылкой, превышает предел или не читается.
    #[error("не удалось прочитать или проверить файл профилей tproxy")]
    ProfilesFile,
    /// Права файла профилей не соответствуют `0600` и исключению `CREDENTIALS_DIRECTORY`.
    #[error("права файла профилей tproxy недопустимы")]
    ProfilesPermissions,
    /// Профили не прошли строгую типизированную проверку (`B56`).
    #[error("профили tproxy не прошли проверку")]
    InvalidProfiles,
    /// Ключ токенов отсутствует, не является обычным файлом, является символической
    /// ссылкой или содержит не 32 байта.
    #[error("не удалось прочитать или проверить ключ токенов tproxy")]
    TokenKeyFile,
    /// Ключ токенов доступен группе или остальным пользователям.
    #[error("права ключа токенов tproxy недопустимы")]
    TokenKeyPermissions,
    /// Путь не представим строкой UTF-8.
    #[error("путь к файлам tproxy недопустим")]
    InvalidPath,
    /// Набор загруженных эндпоинтов не соответствует правилам именования или содержит дубликат.
    #[error("состав эндпоинтов tproxy недопустим")]
    InvalidEndpointSet,
    /// Рантайм отклонил применение проверенных файлов; его прежнее состояние сохранено.
    #[error("рантайм tproxy отклонил применение файлов")]
    RuntimeRejected,
}

/// Прочитанный 32-байтный ключ подписи токенов `tproxy`.
///
/// Реализация `Debug` всегда скрывает значение; `Display` намеренно отсутствует.
/// Криптографические производные из ключа в этом модуле не вычисляются.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenKey([u8; TOKEN_KEY_BYTES]);

impl TokenKey {
    /// Явный доступ к 32 байтам ключа для исполнителя (без вывода в журналы и ошибки).
    pub fn expose(&self) -> &[u8; TOKEN_KEY_BYTES] {
        &self.0
    }
}

impl fmt::Debug for TokenKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenKey([REDACTED])")
    }
}

/// Проверенные входные данные `tproxy`, прочитанные с диска.
///
/// В `config.public_dir`, `config.profiles_file` и `config.token_key_file` записаны уже
/// разрешённые пути (как в Go `Load`). `profiles` не содержит исходных секретов.
/// Точные байты `config.json` и `profiles.json` сохраняются с того же чтения, что и
/// проверка, и применяются рантаймом без повторного обращения к диску. `Debug` скрывает
/// байты файлов и ключ токенов.
#[derive(Clone, PartialEq, Eq)]
pub struct LoadedTproxyFiles {
    /// Проверенная конфигурация с разрешёнными путями.
    config: ValidatedTproxyConfig,
    /// Проверенные профили без секретов.
    profiles: Vec<ValidatedTproxyProfile>,
    /// Проверенный ключ токенов с редактируемым `Debug`.
    token_key: TokenKey,
    config_path: PathBuf,
    config_bytes: Vec<u8>,
    profiles_bytes: Vec<u8>,
}

impl LoadedTproxyFiles {
    /// Доступ только для чтения, чтобы сохранить соответствие проверенным байтам.
    pub fn token_key(&self) -> &TokenKey {
        &self.token_key
    }

    /// Доступ только для чтения, чтобы сохранить соответствие проверенным байтам.
    pub fn profiles(&self) -> &[ValidatedTproxyProfile] {
        &self.profiles
    }

    /// Доступ только для чтения, чтобы сохранить соответствие проверенным байтам.
    pub fn config(&self) -> &ValidatedTproxyConfig {
        &self.config
    }

    /// Точные проверенные байты `config.json` с того же чтения.
    pub fn config_bytes(&self) -> &[u8] {
        &self.config_bytes
    }

    /// Точные проверенные байты `profiles.json` с того же чтения (могут содержать секреты).
    pub fn profiles_bytes(&self) -> &[u8] {
        &self.profiles_bytes
    }
}

impl fmt::Debug for LoadedTproxyFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedTproxyFiles")
            .field("config", &"[REDACTED]")
            .field("profiles", &"[REDACTED]")
            .field("token_key", &"[REDACTED]")
            .field("config_path", &self.config_path)
            .field("config_bytes", &"[REDACTED]")
            .field("profiles_bytes", &"[REDACTED]")
            .finish()
    }
}

struct FileReadError;

/// Лексически нормализует путь, повторяя основные правила Go `filepath.Clean`.
fn clean_path(path: &Path) -> PathBuf {
    let mut cleaned = PathBuf::new();
    let mut rooted = false;
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => cleaned.push(prefix.as_os_str()),
            Component::RootDir => {
                cleaned.push(std::path::MAIN_SEPARATOR_STR);
                rooted = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(cleaned.components().next_back(), Some(Component::Normal(_))) {
                    cleaned.pop();
                } else if !rooted {
                    cleaned.push("..");
                }
            }
            Component::Normal(part) => cleaned.push(part),
        }
    }
    if cleaned.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        cleaned
    }
}

fn path_to_string(path: &Path) -> Result<String, TproxyFilesError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or(TproxyFilesError::InvalidPath)
}

fn public_dir_has_index(dir: &str) -> bool {
    let path = Path::new(dir);
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
        && fs::metadata(path.join("index.html")).is_ok()
}

/// Проверяет, что ни один существующий родительский компонент пути не является
/// символической ссылкой и остаётся каталогом.
fn reject_ancestor_symlinks(path: &Path) -> Result<(), FileReadError> {
    let components: Vec<Component<'_>> = path.components().collect();
    let Some((_, parent_components)) = components.split_last() else {
        return Err(FileReadError);
    };
    let mut prefix = PathBuf::new();
    for component in parent_components {
        prefix.push(component.as_os_str());
        match component {
            Component::RootDir
            | Component::Prefix(_)
            | Component::CurDir
            | Component::ParentDir => continue,
            Component::Normal(_) => {}
        }
        let meta = fs::symlink_metadata(&prefix).map_err(|_| FileReadError)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(FileReadError);
        }
    }
    Ok(())
}

/// Флаги Linux-открытия: `O_NOFOLLOW | O_NONBLOCK` из `libc` (корректны на MIPS, ARM64 и x86_64).
#[cfg(target_os = "linux")]
const LINUX_OPEN_FLAGS: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK;

#[cfg(target_os = "linux")]
fn open_regular_file_no_follow(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(LINUX_OPEN_FLAGS)
        .open(path)
}

#[cfg(not(target_os = "linux"))]
fn open_regular_file_no_follow(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new().read(true).open(path)
}

/// Открывает обычный файл, отклоняя символические ссылки файла и любого его предка,
/// а также необычные файлы до чтения. На Linux файл открывается с `O_NOFOLLOW` и
/// `O_NONBLOCK`, чтобы не следовать подменённой ссылке и не блокироваться на FIFO;
/// метаданные дескриптора сверяются с `lstat`.
fn open_regular_no_symlink(path: &Path) -> Result<(fs::File, fs::Metadata), FileReadError> {
    reject_ancestor_symlinks(path)?;
    let link_meta = fs::symlink_metadata(path).map_err(|_| FileReadError)?;
    if link_meta.file_type().is_symlink() || !link_meta.file_type().is_file() {
        return Err(FileReadError);
    }
    let file = open_regular_file_no_follow(path).map_err(|_| FileReadError)?;
    let meta = file.metadata().map_err(|_| FileReadError)?;
    if !meta.file_type().is_file() {
        return Err(FileReadError);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if link_meta.dev() != meta.dev() || link_meta.ino() != meta.ino() {
            return Err(FileReadError);
        }
    }
    reject_ancestor_symlinks(path)?;
    Ok((file, meta))
}

/// Читает не более `max_bytes` через дескриптор, отклоняя файлы большего размера.
fn read_bounded(file: fs::File, max_bytes: usize) -> Result<Vec<u8>, FileReadError> {
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let mut limited = file.take(limit.saturating_add(1));
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| FileReadError)?;
    if bytes.len() > max_bytes {
        return Err(FileReadError);
    }
    Ok(bytes)
}

#[cfg(unix)]
fn permissions_permit(meta: &fs::Metadata, credentials_read_only: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let extra = meta.permissions().mode() & 0o077;
    extra == 0 || (credentials_read_only && (extra & 0o033) == 0)
}

#[cfg(unix)]
fn absolute_clean(path: &Path) -> std::io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(clean_path(path))
    } else {
        Ok(clean_path(&std::env::current_dir()?.join(path)))
    }
}

#[cfg(unix)]
fn is_credentials_profile(path: &Path, credentials_directory: Option<&Path>) -> bool {
    let Some(directory) = credentials_directory else {
        return false;
    };
    if directory.as_os_str().is_empty() || !directory.is_absolute() {
        return false;
    }
    let Ok(absolute) = absolute_clean(path) else {
        return false;
    };
    let Some(parent) = absolute.parent() else {
        return false;
    };
    clean_path(parent) == clean_path(directory)
}

#[cfg(unix)]
fn profiles_permissions_ok(
    meta: &fs::Metadata,
    path: &Path,
    credentials_directory: Option<&Path>,
) -> bool {
    permissions_permit(meta, is_credentials_profile(path, credentials_directory))
}

#[cfg(not(unix))]
fn profiles_permissions_ok(
    _meta: &fs::Metadata,
    _path: &Path,
    _credentials_directory: Option<&Path>,
) -> bool {
    true
}

#[cfg(unix)]
fn token_key_permissions_ok(meta: &fs::Metadata) -> bool {
    permissions_permit(meta, false)
}

#[cfg(not(unix))]
fn token_key_permissions_ok(_meta: &fs::Metadata) -> bool {
    true
}

/// Загружает и проверяет `config.json`, `profiles.json` и `token.key` веб-прокси `tproxy`.
///
/// `profiles_override` заменяет путь к файлу профилей после разрешения относительных путей
/// (пустое значение игнорируется, как в Go `Load`). `credentials_directory` задаёт каталог
/// systemd `CREDENTIALS_DIRECTORY`, в котором файлу профилей разрешено только чтение для
/// группы/остальных; для ключа токенов исключения нет. Символические ссылки, необычные
/// файлы и превышение пределов чтения отклоняются. Возвращаются проверенные конфигурация,
/// профили без секретов и ключ токенов с редактируемым `Debug`.
pub fn load_tproxy_files(
    path: &Path,
    profiles_override: Option<&Path>,
    credentials_directory: Option<&Path>,
) -> Result<LoadedTproxyFiles, TproxyFilesError> {
    let (config_file, _) =
        open_regular_no_symlink(path).map_err(|_| TproxyFilesError::ConfigFile)?;
    let config_bytes = read_bounded(config_file, MAX_TPROXY_CONFIG_BYTES)
        .map_err(|_| TproxyFilesError::ConfigFile)?;
    let config_raw =
        std::str::from_utf8(&config_bytes).map_err(|_| TproxyFilesError::InvalidConfig)?;
    let mut config: ValidatedTproxyConfig =
        parse_strict_json(config_raw).map_err(|_| TproxyFilesError::InvalidConfig)?;

    let config_dir = path
        .parent()
        .map(clean_path)
        .unwrap_or_else(|| PathBuf::from("."));

    if !config.public_dir.is_empty() && !Path::new(&config.public_dir).is_absolute() {
        config.public_dir = path_to_string(&clean_path(&config_dir.join(&config.public_dir)))?;
    }
    if !config.profiles_file.is_empty() && !Path::new(&config.profiles_file).is_absolute() {
        config.profiles_file =
            path_to_string(&clean_path(&config_dir.join(&config.profiles_file)))?;
    }
    if !Path::new(&config.token_key_file).is_absolute() {
        config.token_key_file =
            path_to_string(&clean_path(&config_dir.join(&config.token_key_file)))?;
    }
    if let Some(override_path) = profiles_override
        && !override_path.as_os_str().is_empty()
    {
        config.profiles_file = path_to_string(override_path)?;
    }

    // Типизированная проверка выполняется уже с разрешёнными путями и переопределением,
    // как в Go `Load` после `filepath.Join` и применения `profilesOverride`.
    let validation_input = serde_json::json!({
        "public_hostname": &config.public_hostname,
        "base_path": &config.base_path,
        "listen": &config.listen,
        "admin_listen": &config.admin_listen,
        "public_dir": &config.public_dir,
        "public_upstream": &config.public_upstream,
        "public_fallback": &config.public_fallback,
        "static_routes": &config.static_routes,
        "token_key_file": &config.token_key_file,
        "profiles_file": &config.profiles_file,
        "enable_pprof": config.enable_pprof,
        "limits": &config.limits,
        "timeouts": &config.timeouts,
    })
    .to_string();
    let check_public_dir = |dir: &str| public_dir_has_index(dir);
    let public_dir_check: &dyn Fn(&str) -> bool = &check_public_dir;
    validate_tproxy_config_json(&validation_input, Some(public_dir_check))
        .map_err(|_| TproxyFilesError::InvalidConfig)?;

    let profiles_path = PathBuf::from(&config.profiles_file);
    let (profiles_file, profiles_meta) =
        open_regular_no_symlink(&profiles_path).map_err(|_| TproxyFilesError::ProfilesFile)?;
    if !profiles_permissions_ok(&profiles_meta, &profiles_path, credentials_directory) {
        return Err(TproxyFilesError::ProfilesPermissions);
    }
    let raw_profiles = read_bounded(profiles_file, MAX_TPROXY_PROFILES_BYTES)
        .map_err(|_| TproxyFilesError::ProfilesFile)?;
    let parsed_profiles = match std::str::from_utf8(&raw_profiles) {
        Ok(raw) => validate_tproxy_profiles_json(raw, &config.limits).ok(),
        Err(_) => None,
    };
    let Some(profiles) = parsed_profiles else {
        let mut raw_profiles = raw_profiles;
        raw_profiles.fill(0);
        return Err(TproxyFilesError::InvalidProfiles);
    };

    let token_key_path = PathBuf::from(&config.token_key_file);
    let (token_key_file, token_key_meta) =
        open_regular_no_symlink(&token_key_path).map_err(|_| TproxyFilesError::TokenKeyFile)?;
    if !token_key_permissions_ok(&token_key_meta) {
        return Err(TproxyFilesError::TokenKeyPermissions);
    }
    if token_key_meta.len() != TOKEN_KEY_BYTES as u64 {
        return Err(TproxyFilesError::TokenKeyFile);
    }
    let mut raw_key = read_bounded(token_key_file, TOKEN_KEY_BYTES)
        .map_err(|_| TproxyFilesError::TokenKeyFile)?;
    if raw_key.len() != TOKEN_KEY_BYTES {
        raw_key.fill(0);
        return Err(TproxyFilesError::TokenKeyFile);
    }
    let mut key = [0u8; TOKEN_KEY_BYTES];
    key.copy_from_slice(&raw_key);
    raw_key.fill(0);

    Ok(LoadedTproxyFiles {
        config,
        profiles,
        token_key: TokenKey(key),
        config_path: path.to_path_buf(),
        config_bytes,
        profiles_bytes: raw_profiles,
    })
}

const PRIMARY_ENDPOINT_ID: &str = "primary";
const PRIMARY_CONFIG_FILE_NAME: &str = "config.json";
const CONFIG_PREFIX: &str = "config_";
const CONFIG_SUFFIX: &str = ".json";
const MAX_ENDPOINT_ID_LEN: usize = 64;

struct EndpointIdentity {
    endpoint_id: String,
    is_primary: bool,
    config_file_name: String,
    profiles_file_name: String,
}

fn endpoint_identity(loaded: &LoadedTproxyFiles) -> Result<EndpointIdentity, TproxyFilesError> {
    let config_file_name = loaded
        .config_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(TproxyFilesError::InvalidPath)?
        .to_owned();
    let (endpoint_id, is_primary) = if config_file_name == PRIMARY_CONFIG_FILE_NAME {
        (PRIMARY_ENDPOINT_ID.to_owned(), true)
    } else if let Some(id) = config_file_name
        .strip_prefix(CONFIG_PREFIX)
        .and_then(|rest| rest.strip_suffix(CONFIG_SUFFIX))
    {
        let valid = !id.is_empty()
            && id.len() <= MAX_ENDPOINT_ID_LEN
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        if !valid {
            return Err(TproxyFilesError::InvalidEndpointSet);
        }
        (id.to_owned(), false)
    } else {
        return Err(TproxyFilesError::InvalidPath);
    };
    let profiles_file_name = Path::new(&loaded.config.profiles_file)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(TproxyFilesError::InvalidPath)?
        .to_owned();
    Ok(EndpointIdentity {
        endpoint_id,
        is_primary,
        config_file_name,
        profiles_file_name,
    })
}

/// Применяет список уже прочитанных и проверенных файлов `tproxy` (первичный и
/// дополнительные эндпоинты) к рантайму как [`StagedWebArtifacts`] с теми же
/// [`TproxyEndpointInput`], используя точные байты конфигурации, профилей и ключ
/// токенов из [`LoadedTproxyFiles`] без повторного чтения с диска.
///
/// Идентификатор и роль эндпоинта берутся из имени файла конфигурации: `config.json` —
/// первичный `primary`, `config_<id>.json` — дополнительный `<id>`. Пустой список
/// выключает веб-прокси (снимает все слушатели). Любая ошибка (недопустимое имя,
/// дубликат, несовпадение адресов или занятый порт) возвращается как ошибка, а рантайм
/// сохраняет прежнее состояние целиком.
pub fn apply_loaded_tproxy_files<I: TproxyIo>(
    runtime: &mut TproxyRuntime<I>,
    files: &[LoadedTproxyFiles],
) -> Result<TproxyApplyReport, TproxyFilesError> {
    if files.is_empty() {
        return runtime
            .apply(&[], &StagedWebArtifacts::default())
            .map_err(|_| TproxyFilesError::RuntimeRejected);
    }
    let mut seen_ids = BTreeSet::new();
    let mut inputs = Vec::with_capacity(files.len());
    let mut artifacts = Vec::with_capacity(files.len());
    for loaded in files {
        let EndpointIdentity {
            endpoint_id,
            is_primary,
            config_file_name,
            profiles_file_name,
        } = endpoint_identity(loaded)?;
        if !seen_ids.insert(endpoint_id.clone()) {
            return Err(TproxyFilesError::InvalidEndpointSet);
        }
        let config_json = std::str::from_utf8(&loaded.config_bytes)
            .map_err(|_| TproxyFilesError::InvalidConfig)?
            .to_owned();
        let profiles_json = std::str::from_utf8(&loaded.profiles_bytes)
            .map_err(|_| TproxyFilesError::InvalidProfiles)?
            .to_owned();
        let listen = loaded
            .config
            .listen
            .parse::<SocketAddr>()
            .map_err(|_| TproxyFilesError::InvalidConfig)?;
        let admin_listen = if loaded.config.admin_listen.is_empty() {
            None
        } else {
            Some(
                loaded
                    .config
                    .admin_listen
                    .parse::<SocketAddr>()
                    .map_err(|_| TproxyFilesError::InvalidConfig)?,
            )
        };
        inputs.push(TproxyEndpointInput::new(
            endpoint_id.clone(),
            listen,
            admin_listen,
            loaded.token_key.expose().to_vec(),
        ));
        artifacts.push(RenderedEndpointArtifact {
            endpoint_id,
            is_primary,
            config_file_name,
            profiles_file_name,
            config_json,
            profiles_json,
        });
    }
    let staged = StagedWebArtifacts {
        endpoints: artifacts,
        obsolete_file_names: Vec::new(),
    };
    runtime
        .apply(&inputs, &staged)
        .map_err(|_| TproxyFilesError::RuntimeRejected)
}
