//! Read-only адаптер проверки занятости локальных портов через `/proc` (`B96`).
//!
//! Переносит логику разбора `/proc/net/{tcp,udp}[6]` и поиска владельцев сокетов
//! по `/proc/<pid>/fd` из Go-эталона `internal/procport` без кэшей с TTL,
//! без сигналов/остановки процессов, без shell-вызовов и без фоновых таймеров.
//!
//! Принцип безопасности: закрытый отказ (fail-closed) при любой ошибке чтения
//! обязательных таблиц `/proc/net/{tcp,udp}`, при ошибке чтения каталога `fd`
//! (кроме исчезновения процесса `ENOENT`/`ESRCH` во время обхода) и при
//! неподдерживаемом адресе. Отсутствие `tcp6`/`udp6` (`ENOENT`) ошибкой не
//! считается — так выглядит IPv4-only ядро Keenetic.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::net::Ipv4Addr;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Системный корень `procfs` по умолчанию на Linux.
pub const DEFAULT_PROC_ROOT: &str = "/proc";

/// Код состояния `TCP_LISTEN` в `/proc/net/tcp` и `/proc/net/tcp6`.
const TCP_LISTEN_STATE_HEX: &str = "0A";

/// Транспортный протокол сокета для проверки занятости порта через `/proc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketProto {
    /// TCP-слушатель (`st == 0A`, `TCP_LISTEN`).
    Tcp,
    /// Привязанный UDP-сокет (любое состояние строки в `/proc/net/udp[6]`).
    Udp,
}

impl SocketProto {
    /// Каноническое строковое имя протокола.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }

    /// Строго разбирает протокол (`"tcp"` или `"udp"` без скрытых фолбэков).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tcp" => Some(Self::Tcp),
            "udp" => Some(Self::Udp),
            _ => None,
        }
    }

    fn proc_net_files(self) -> [(&'static str, bool); 2] {
        match self {
            Self::Tcp => [("tcp", false), ("tcp6", true)],
            Self::Udp => [("udp", false), ("udp6", true)],
        }
    }
}

/// Ошибка read-only проверки занятости порта через `/proc` (`B96`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProcPortError {
    /// Номер порта равен `0`.
    #[error("некорректный номер порта: {port} (ожидается 1..=65535)")]
    InvalidPort { port: u16 },
    /// Недопустимый путь к корню `procfs`.
    #[error("некорректный путь к procfs: {reason}")]
    InvalidProcRoot { reason: String },
    /// Неподдерживаемый адрес слушателя (закрытый отказ вместо ложного «свободен»).
    #[error("неподдерживаемый адрес для проверки через /proc: '{host}'")]
    UnsupportedHost { host: String },
    /// Ошибка чтения обязательных данных `procfs` (закрытый отказ).
    #[error("ошибка чтения procfs ({path}): {detail}")]
    ProcReadFailed { path: String, detail: String },
}

/// Владелец открытого сокета из `/proc/<pid>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortOwner {
    /// Идентификатор процесса Linux.
    pub pid: u32,
    /// Имя процесса из `/proc/<pid>/comm` (если удалось прочитать).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comm: String,
}

/// Результат проверки занятости локального порта через `/proc` (`B96`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortOccupancy {
    /// Проверявшийся протокол.
    pub proto: SocketProto,
    /// Нормализованный адрес, для которого выполнялась проверка.
    pub host: String,
    /// Номер порта.
    pub port: u16,
    /// Обнаружен ли хотя бы один конфликтующий сокет в `/proc/net/{tcp,udp}[6]`.
    pub open: bool,
    /// Отсортированный список найденных inode конфликтующих сокетов.
    pub inodes: Vec<String>,
    /// Отсортированный по PID список процессов, держащих найденные сокеты.
    pub owners: Vec<PortOwner>,
    /// Inode конфликтующих сокетов, для которых не найден владелец среди процессов `/proc/<pid>/fd`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unaccounted_inodes: Vec<String>,
}

impl PortOccupancy {
    /// Возвращает `true` только если все конфликтующие сокеты на порту принадлежат
    /// исключительно процессу `own_pid` (нет чужих совладельцев и нет «бесхозных» inode).
    pub fn is_exclusively_owned_by(&self, own_pid: u32) -> bool {
        own_pid > 0
            && self.open
            && self.unaccounted_inodes.is_empty()
            && !self.owners.is_empty()
            && self.owners.iter().all(|owner| owner.pid == own_pid)
    }

    /// Возвращает `true`, если порт занят, но ни один процесс-владелец не виден
    /// либо остались конфликтующие inode без владельца.
    pub fn has_unknown_owner(&self) -> bool {
        self.open && (self.owners.is_empty() || !self.unaccounted_inodes.is_empty())
    }

    /// Возвращает всех владельцев с `pid != own_pid`.
    pub fn foreign_owners(&self, own_pid: u32) -> Vec<&PortOwner> {
        self.owners
            .iter()
            .filter(|owner| owner.pid != own_pid)
            .collect()
    }
}

/// Разбирает строку адреса вида `"host:port"`, `":port"`, `"[::]:port"` или `"port"`,
/// подставляя `default_host` при пустом хосте и заменяя `"localhost"` на `"127.0.0.1"`.
pub fn parse_listen_host_port(addr: &str, default_host: &str) -> Option<(String, u16)> {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (raw_host, raw_port) = if let Some(rest) = trimmed.strip_prefix(':') {
        (default_host, rest)
    } else if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split_once("]:")?
    } else if let Some((h, p)) = trimmed.split_once(':') {
        (h, p)
    } else {
        (default_host, trimmed)
    };

    let mut host = raw_host.trim();
    if host.is_empty() {
        host = default_host.trim();
    }
    let normalized_host = if host.eq_ignore_ascii_case("localhost") {
        "127.0.0.1".to_owned()
    } else {
        host.to_owned()
    };

    let port: u16 = raw_port.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    Some((normalized_host, port))
}

/// Сопоставитель поля `local_address` из `/proc/net/{tcp,udp}[6]`.
///
/// Ядро Linux печатает адрес как нативные 32-битные слова в верхнем регистре,
/// поэтому на little-endian (`aarch64`, `mipsel`) `127.0.0.1` выглядит как `0100007F`,
/// а на big-endian (`mips`) — как `7F000001`. Для `tcp6`/`udp6` IPv4-mapped адреса
/// также имеют две формы (LE и BE). Сопоставитель принимает обе формы, а wildcard
/// (`0.0.0.0` / `::`) конфликтует с любым адресом на том же порту в обе стороны.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddrMatch {
    port_hex: String,
    addrs: Vec<String>,
    any_local: bool,
    normalized_host: String,
}

impl AddrMatch {
    /// Строит сопоставитель для `host:port`.
    ///
    /// Отклоняет `port == 0` и неподдерживаемые адреса (например, произвольные IPv6
    /// вроде `fe80::1`), обеспечивая закрытый отказ.
    pub fn parse(host: &str, port: u16) -> Result<Self, ProcPortError> {
        if port == 0 {
            return Err(ProcPortError::InvalidPort { port });
        }
        let port_hex = format!("{port:04X}");
        let trimmed = host.trim();
        let normalized = if trimmed.eq_ignore_ascii_case("localhost") {
            "127.0.0.1"
        } else {
            trimmed
        };

        if normalized.is_empty() || normalized == "0.0.0.0" || normalized == "::" {
            let display_host = if normalized.is_empty() {
                "0.0.0.0".to_owned()
            } else {
                normalized.to_owned()
            };
            return Ok(Self {
                port_hex,
                addrs: Vec::new(),
                any_local: true,
                normalized_host: display_host,
            });
        }

        let Ok(v4) = normalized.parse::<Ipv4Addr>() else {
            return Err(ProcPortError::UnsupportedHost {
                host: trimmed.to_owned(),
            });
        };
        let b = v4.octets();
        let le = format!("{:02X}{:02X}{:02X}{:02X}", b[3], b[2], b[1], b[0]);
        let be = format!("{:02X}{:02X}{:02X}{:02X}", b[0], b[1], b[2], b[3]);
        const ZEROS16: &str = "0000000000000000";
        let v6_le = format!("{ZEROS16}FFFF0000{le}");
        let v6_be = format!("{ZEROS16}0000FFFF{be}");

        Ok(Self {
            port_hex,
            addrs: vec![le, be, v6_le, v6_be],
            any_local: false,
            normalized_host: v4.to_string(),
        })
    }

    /// Возвращает `true`, если поле `local_address` (`HEX_IP:HEX_PORT`) из `/proc/net/*`
    /// конфликтует с целевым `host:port`.
    pub fn matches(&self, local_addr_field: &str) -> bool {
        let Some((addr, port)) = local_addr_field.split_once(':') else {
            return false;
        };
        if !port.eq_ignore_ascii_case(&self.port_hex) {
            return false;
        }
        if self.any_local || all_zero_hex(addr) {
            return true;
        }
        let upper = addr.to_ascii_uppercase();
        self.addrs.iter().any(|candidate| candidate == &upper)
    }

    /// Порт в 4-символьном шестнадцатеричном формате (`%04X`).
    pub fn port_hex(&self) -> &str {
        &self.port_hex
    }

    /// Признак wildcard-поиска (`0.0.0.0`, `::` или пустой хост).
    pub fn is_any_local(&self) -> bool {
        self.any_local
    }

    /// Нормализованный хост.
    pub fn normalized_host(&self) -> &str {
        &self.normalized_host
    }
}

fn all_zero_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b == b'0')
}

/// Извлекает inode конфликтующих сокетов из текста таблицы `/proc/net/{tcp,udp}[6]`.
///
/// Первая строка (заголовок) пропускается; для TCP учитываются только строки
/// в состоянии `0A` (`TCP_LISTEN`), для UDP — любые привязанные строки.
pub fn collect_listener_inodes(
    table_text: &str,
    proto: SocketProto,
    matcher: &AddrMatch,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in table_text.lines().skip(1) {
        if let Some(inode) = extract_matching_inode(line, proto, matcher) {
            out.insert(inode.to_owned());
        }
    }
    out
}

fn extract_matching_inode<'a>(
    line: &'a str,
    proto: SocketProto,
    matcher: &AddrMatch,
) -> Option<&'a str> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 10 {
        return None;
    }
    if proto == SocketProto::Tcp && !fields[3].eq_ignore_ascii_case(TCP_LISTEN_STATE_HEX) {
        return None;
    }
    if !matcher.matches(fields[1]) {
        return None;
    }
    let inode = fields[9];
    if inode.is_empty() {
        return None;
    }
    Some(inode)
}

fn collect_inodes_from_reader<R: BufRead>(
    reader: R,
    proto: SocketProto,
    matcher: &AddrMatch,
    out: &mut BTreeSet<String>,
) -> io::Result<()> {
    let mut lines = reader.lines();
    // Заголовок таблицы; ошибка чтения первой строки (например, EISDIR) обязана вернуться.
    if let Some(header) = lines.next() {
        let _ = header?;
    }
    for line_res in lines {
        let line = line_res?;
        if let Some(inode) = extract_matching_inode(&line, proto, matcher) {
            out.insert(inode.to_owned());
        }
    }
    Ok(())
}

/// Интерфейс read-only проверки занятости локальных портов (`B96`).
pub trait ProcPortProbe {
    /// Проверяет занятость `host:port` для указанного протокола без мутации системы.
    fn inspect(
        &self,
        host: &str,
        port: u16,
        proto: SocketProto,
    ) -> Result<PortOccupancy, ProcPortError>;
}

/// Реальный read-only сканер `procfs`, работающий с заданным корнем `proc_root`.
///
/// Не использует кэши с TTL, сигналы или системные вызовы изменения состояния.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcfsPortProbe {
    proc_root: PathBuf,
}

impl ProcfsPortProbe {
    /// Создаёт сканер для системного `/proc`.
    pub fn system_default() -> Self {
        Self {
            proc_root: PathBuf::from(DEFAULT_PROC_ROOT),
        }
    }

    /// Создаёт изолированный сканер для указанного корня `procfs` (например, временной фикстуры).
    pub fn with_root(proc_root: impl Into<PathBuf>) -> Result<Self, ProcPortError> {
        let root = proc_root.into();
        if root.as_os_str().is_empty() {
            return Err(ProcPortError::InvalidProcRoot {
                reason: "путь к procfs не может быть пустым".to_owned(),
            });
        }
        if root
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(ProcPortError::InvalidProcRoot {
                reason: "путь к procfs не должен содержать сегмент '..'".to_owned(),
            });
        }
        Ok(Self { proc_root: root })
    }

    /// Возвращает корневой путь `procfs`.
    pub fn proc_root(&self) -> &Path {
        &self.proc_root
    }

    fn read_listener_inodes(
        &self,
        proto: SocketProto,
        matcher: &AddrMatch,
    ) -> Result<BTreeSet<String>, ProcPortError> {
        let mut inodes = BTreeSet::new();
        for (table_name, optional_missing) in proto.proc_net_files() {
            let table_path = self.proc_root.join("net").join(table_name);
            let file = match fs::File::open(&table_path) {
                Ok(file) => file,
                Err(err) if optional_missing && err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(ProcPortError::ProcReadFailed {
                        path: table_path.display().to_string(),
                        detail: err.to_string(),
                    });
                }
            };
            collect_inodes_from_reader(BufReader::new(file), proto, matcher, &mut inodes).map_err(
                |err| ProcPortError::ProcReadFailed {
                    path: table_path.display().to_string(),
                    detail: err.to_string(),
                },
            )?;
        }
        Ok(inodes)
    }

    fn find_owners_for_inodes(
        &self,
        inodes: &BTreeSet<String>,
    ) -> Result<(Vec<PortOwner>, Vec<String>), ProcPortError> {
        let entries = fs::read_dir(&self.proc_root).map_err(|err| ProcPortError::ProcReadFailed {
            path: self.proc_root.display().to_string(),
            detail: err.to_string(),
        })?;

        let mut pids = Vec::new();
        for entry_res in entries {
            let entry = entry_res.map_err(|err| ProcPortError::ProcReadFailed {
                path: self.proc_root.display().to_string(),
                detail: err.to_string(),
            })?;
            let name = entry.file_name();
            let Some(pid_str) = name.to_str() else {
                continue;
            };
            let Ok(pid) = pid_str.parse::<u32>() else {
                continue;
            };
            if pid == 0 {
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(err) if is_proc_entry_gone(&err) => continue,
                Err(err) => {
                    return Err(ProcPortError::ProcReadFailed {
                        path: entry.path().display().to_string(),
                        detail: err.to_string(),
                    });
                }
            };
            if file_type.is_dir() {
                pids.push(pid);
            }
        }
        pids.sort_unstable();

        let mut owners = Vec::new();
        let mut accounted = BTreeSet::new();
        for pid in pids {
            let matched = self.pid_matched_inodes(pid, inodes)?;
            if !matched.is_empty() {
                accounted.extend(matched);
                let comm = self.read_comm(pid);
                owners.push(PortOwner { pid, comm });
            }
        }

        let unaccounted: Vec<String> = inodes
            .difference(&accounted)
            .cloned()
            .collect();
        Ok((owners, unaccounted))
    }

    fn pid_matched_inodes(
        &self,
        pid: u32,
        inodes: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, ProcPortError> {
        let fd_dir = self.proc_root.join(pid.to_string()).join("fd");
        let fds = match fs::read_dir(&fd_dir) {
            Ok(fds) => fds,
            Err(err) if is_proc_entry_gone(&err) => return Ok(BTreeSet::new()),
            Err(err) => {
                return Err(ProcPortError::ProcReadFailed {
                    path: fd_dir.display().to_string(),
                    detail: err.to_string(),
                });
            }
        };

        let mut matched = BTreeSet::new();
        for fd_res in fds {
            let fd_entry = match fd_res {
                Ok(entry) => entry,
                Err(err) if is_proc_entry_gone(&err) => continue,
                Err(err) => {
                    return Err(ProcPortError::ProcReadFailed {
                        path: fd_dir.display().to_string(),
                        detail: err.to_string(),
                    });
                }
            };
            let fd_path = fd_entry.path();
            let target = match fs::read_link(&fd_path) {
                Ok(target) => target,
                Err(err) if is_proc_entry_gone(&err) => continue,
                Err(err) => {
                    return Err(ProcPortError::ProcReadFailed {
                        path: fd_path.display().to_string(),
                        detail: err.to_string(),
                    });
                }
            };
            if let Some(inode) = parse_socket_inode(&target)
                && inodes.contains(inode)
            {
                matched.insert(inode.to_owned());
                if matched.len() == inodes.len() {
                    break;
                }
            }
        }
        Ok(matched)
    }

    fn read_comm(&self, pid: u32) -> String {
        let comm_path = self.proc_root.join(pid.to_string()).join("comm");
        fs::read_to_string(comm_path)
            .map(|raw| raw.trim().to_owned())
            .unwrap_or_default()
    }
}

impl ProcPortProbe for ProcfsPortProbe {
    fn inspect(
        &self,
        host: &str,
        port: u16,
        proto: SocketProto,
    ) -> Result<PortOccupancy, ProcPortError> {
        let matcher = AddrMatch::parse(host, port)?;
        let inodes = self.read_listener_inodes(proto, &matcher)?;
        if inodes.is_empty() {
            return Ok(PortOccupancy {
                proto,
                host: matcher.normalized_host().to_owned(),
                port,
                open: false,
                inodes: Vec::new(),
                owners: Vec::new(),
                unaccounted_inodes: Vec::new(),
            });
        }
        let (owners, unaccounted_inodes) = self.find_owners_for_inodes(&inodes)?;
        Ok(PortOccupancy {
            proto,
            host: matcher.normalized_host().to_owned(),
            port,
            open: true,
            inodes: inodes.into_iter().collect(),
            owners,
            unaccounted_inodes,
        })
    }
}

fn parse_socket_inode(target: &Path) -> Option<&str> {
    target
        .to_str()?
        .strip_prefix("socket:[")?
        .strip_suffix(']')
        .filter(|inode| !inode.is_empty())
}

fn is_proc_entry_gone(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::NotFound {
        return true;
    }
    #[cfg(unix)]
    {
        // POSIX/Linux ESRCH: процесс завершился во время обхода /proc/<pid>/fd.
        err.raw_os_error() == Some(3)
    }
    #[cfg(not(unix))]
    {
        false
    }
}
