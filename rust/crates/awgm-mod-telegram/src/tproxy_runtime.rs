//! Реальный жизненный цикл TCP-слушателей веб-прокси `tproxy`: первичный и
//! дополнительные эндпоинты, транзакционный перезапуск только при изменении байтов
//! файлов, сохранение прежних слушателей при ошибке и явная передача соединений
//! вызывающему обработчику.
//!
//! Покрывает пункты `B12`, `B42`, `B43`, `B78`–`B80`, `B83` в части владения
//! слушателями. Полноценный HTTP/WebSocket-релей, сессии, токены и ответы `/metrics`
//! здесь намеренно не реализуются: рантайм только принимает соединение по явному
//! запросу вызывающего и передаёт его обработчику вместе со снимком байтов
//! конфигурации и профилей. Проверка готовности отражает фактическую привязку
//! принадлежащих рантайму слушателей, а не отдельный флаг.
//!
//! Байты файлов берутся из [`StagedWebArtifacts`] кандидата, а независимые
//! проверенные входные данные эндпоинтов ([`TproxyEndpointInput`]) задают loopback
//! адреса и ключ подписи токенов. Собственного чтения и разбора файлов с диска нет.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
#[cfg(unix)]
use std::os::fd::{AsRawFd, BorrowedFd};
use std::sync::Arc;

use thiserror::Error;

use crate::candidate::{MAX_ENDPOINT_ID_LEN, StagedWebArtifacts};

/// Идентификатор первичного экземпляра `tproxy` (`config.json` / `profiles.json`).
pub const PRIMARY_ENDPOINT_ID: &str = "primary";

/// Длина ключа подписи токенов `tproxy` (`B31`).
pub const TOKEN_KEY_LEN: usize = 32;

/// Роль loopback-слушателя экземпляра `tproxy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TproxyListenerRole {
    /// Публичный веб-слушатель (`listen`).
    Web,
    /// Служебный слушатель (`admin_listen`).
    Admin,
}

impl TproxyListenerRole {
    /// Строковое имя роли для сообщений об ошибках.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Admin => "admin",
        }
    }
}

impl fmt::Display for TproxyListenerRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Ошибка жизненного цикла слушателей `tproxy` (без секретов и байтов файлов).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TproxyRuntimeError {
    /// Некорректные или неполные независимые входные данные эндпоинта.
    #[error("некорректный эндпоинт tproxy '{endpoint_id}': {reason}")]
    InvalidEndpoint {
        endpoint_id: String,
        reason: String,
    },
    /// Некорректный набор артефактов `StagedWebArtifacts`.
    #[error("некорректный набор артефактов tproxy: {reason}")]
    InvalidArtifacts { reason: String },
    /// Не удалось открыть loopback-слушатель.
    #[error("не удалось открыть {role}-слушатель tproxy '{endpoint_id}' на {addr}: {reason}")]
    Bind {
        endpoint_id: String,
        role: TproxyListenerRole,
        addr: SocketAddr,
        reason: String,
    },
    /// Ошибка явного приёма соединения.
    #[error("ошибка приёма соединения на {role}-слушателе tproxy '{endpoint_id}': {reason}")]
    Accept {
        endpoint_id: String,
        role: TproxyListenerRole,
        reason: String,
    },
    /// Запрошен неизвестный (не принадлежащий рантайму) эндпоинт.
    #[error("эндпоинт tproxy '{endpoint_id}' не принадлежит рантайму")]
    UnknownEndpoint { endpoint_id: String },
    /// Первичный экземпляр не запущен или его слушатель недоступен.
    #[error("первичный tproxy не готов: {reason}")]
    PrimaryNotReady { reason: String },
}

/// Независимые проверенные входные данные одного управляемого эндпоинта.
///
/// `Debug` скрывает байты `token_key`.
#[derive(Clone, PartialEq, Eq)]
pub struct TproxyEndpointInput {
    /// Идентификатор эндпоинта (`"primary"` для первичного).
    pub endpoint_id: String,
    /// Loopback-адрес веб-слушателя (`listen`).
    pub listen: SocketAddr,
    /// Необязательный loopback-адрес служебного слушателя (`admin_listen`).
    pub admin_listen: Option<SocketAddr>,
    /// 32 байта ключа подписи токенов (сравниваются для решения о перезапуске).
    pub token_key: Vec<u8>,
}

impl TproxyEndpointInput {
    /// Создаёт входные данные эндпоинта; проверка выполняется при [`TproxyRuntime::apply`].
    pub fn new(
        endpoint_id: impl Into<String>,
        listen: SocketAddr,
        admin_listen: Option<SocketAddr>,
        token_key: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            endpoint_id: endpoint_id.into(),
            listen,
            admin_listen,
            token_key: token_key.into(),
        }
    }
}

impl fmt::Debug for TproxyEndpointInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TproxyEndpointInput")
            .field("endpoint_id", &self.endpoint_id)
            .field("listen", &self.listen)
            .field("admin_listen", &self.admin_listen)
            .field("token_key", &"[REDACTED]")
            .finish()
    }
}

/// Системный ввод-вывод для реальных loopback-слушателей `TcpListener`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemTcpIo;

/// Абстракция привязки, приёма и закрытия слушателей.
///
/// Продакшен-реализация — [`SystemTcpIo`]; офлайн-тесты используют чисто
/// in-memory реализацию без сокетов и файлового I/O.
pub trait TproxyIo {
    /// Привязанный loopback-слушатель.
    type Listener;
    /// Принятое соединение, передаваемое вызывающему обработчику.
    type Stream;

    /// Открывает неблокирующий loopback-слушатель на `addr`.
    fn bind_loopback(&mut self, addr: SocketAddr) -> Result<Self::Listener, String>;
    /// Возвращает фактический локальный адрес открытого слушателя.
    fn listener_local_addr(&self, listener: &Self::Listener) -> Result<SocketAddr, String>;
    /// Пытается принять одно соединение; `Ok(None)` означает, что очередь пуста.
    fn accept(&mut self, listener: &Self::Listener) -> Result<Option<Self::Stream>, String>;
    /// Закрывает принадлежащий рантайму слушатель.
    fn close(&mut self, listener: Self::Listener);
    /// Заимствованный дескриптор слушателя для внешнего цикла готовности (Unix).
    ///
    /// Владение остаётся у рантайма; вызывающий не должен закрывать дескриптор.
    /// Реализации без файлового дескриптора возвращают `None`.
    #[cfg(unix)]
    fn listener_fd<'a>(&self, _listener: &'a Self::Listener) -> Option<BorrowedFd<'a>> {
        None
    }
}

/// Предел TCP-буферов `SO_RCVBUF`/`SO_SNDBUF` для loopback-соединений (`#1443`, `proxyutil/loopback.go`).
pub const LOOPBACK_TCP_BUF_BYTES: i32 = 128 * 1024;

/// Ограничивает `SO_RCVBUF`/`SO_SNDBUF` на loopback TCP-соединениях (`#1443`).
pub fn tune_loopback_tcp_stream(stream: &TcpStream) {
    let is_loopback = stream
        .peer_addr()
        .map(|addr| addr.ip().is_loopback())
        .unwrap_or(false);
    if !is_loopback {
        return;
    }
    #[cfg(unix)]
    {
        let fd = stream.as_raw_fd();
        let val: libc::c_int = LOOPBACK_TCP_BUF_BYTES;
        let len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: `fd` — валидный открытый TCP-сокет, `val` живёт на время вызова setsockopt.
        unsafe {
            let _ = libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                std::ptr::from_ref(&val).cast::<libc::c_void>(),
                len,
            );
            let _ = libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                std::ptr::from_ref(&val).cast::<libc::c_void>(),
                len,
            );
        }
    }
}

impl TproxyIo for SystemTcpIo {
    type Listener = TcpListener;
    type Stream = TcpStream;

    fn bind_loopback(&mut self, addr: SocketAddr) -> Result<TcpListener, String> {
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err(
                "слушатель tproxy должен быть числовым loopback-адресом с ненулевым портом"
                    .to_owned(),
            );
        }
        let listener = TcpListener::bind(addr).map_err(|e| e.to_string())?;
        if let Err(e) = listener.set_nonblocking(true) {
            // listener закрывается при возврате ошибки (Drop), утечки дескриптора нет.
            return Err(e.to_string());
        }
        Ok(listener)
    }

    fn listener_local_addr(&self, listener: &TcpListener) -> Result<SocketAddr, String> {
        listener.local_addr().map_err(|e| e.to_string())
    }

    fn accept(&mut self, listener: &TcpListener) -> Result<Option<TcpStream>, String> {
        match listener.accept() {
            Ok((stream, _peer)) => {
                // Обработчик получает поток в предсказуемом блокирующем режиме.
                stream.set_nonblocking(false).map_err(|e| e.to_string())?;
                tune_loopback_tcp_stream(&stream);
                Ok(Some(stream))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn close(&mut self, listener: TcpListener) {
        #[cfg(unix)]
        {
            // #1489: shutdown(SHUT_RDWR) освобождает порт немедленно, даже если
            // дочерний процесс кратковременно держит копию дескриптора до exec.
            let fd = listener.as_raw_fd();
            // SAFETY: `fd` — валидный дескриптор слушателя, принадлежащего рантайму.
            let _ = unsafe { libc::shutdown(fd, libc::SHUT_RDWR) };
        }
        drop(listener);
    }

    #[cfg(unix)]
    fn listener_fd<'a>(&self, listener: &'a TcpListener) -> Option<BorrowedFd<'a>> {
        use std::os::fd::AsFd;
        Some(listener.as_fd())
    }
}

/// Снимок установленного экземпляра `tproxy` для вызывающего обработчика.
///
/// Содержит байты `config.json` и `profiles.json` (последние могут содержать
/// секреты), поэтому `Debug` их скрывает.
#[derive(Clone, PartialEq, Eq)]
pub struct TproxyEndpointHandle {
    endpoint_id: String,
    is_primary: bool,
    revision: u64,
    listen_addr: SocketAddr,
    admin_addr: Option<SocketAddr>,
    config_json: Arc<str>,
    profiles_json: Arc<str>,
}

impl TproxyEndpointHandle {
    fn from_state(state: &TproxyEndpointState) -> Self {
        Self {
            endpoint_id: state.endpoint_id.clone(),
            is_primary: state.is_primary,
            revision: state.revision,
            listen_addr: state.listen_addr,
            admin_addr: state.admin_addr,
            config_json: Arc::clone(&state.config_json),
            profiles_json: Arc::clone(&state.profiles_json),
        }
    }

    /// Идентификатор эндпоинта.
    pub fn endpoint_id(&self) -> &str {
        self.endpoint_id.as_str()
    }

    /// Признак первичного экземпляра.
    pub fn is_primary(&self) -> bool {
        self.is_primary
    }

    /// Ревизия состояния экземпляра (увеличивается при каждом применении изменений).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Фактический loopback-адрес веб-слушателя.
    pub fn listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }

    /// Фактический loopback-адрес служебного слушателя.
    pub fn admin_addr(&self) -> Option<SocketAddr> {
        self.admin_addr
    }

    /// Байты `config.json` активного экземпляра (не логировать целиком).
    pub fn config_json(&self) -> &str {
        self.config_json.as_ref()
    }

    /// Байты `profiles.json` активного экземпляра (содержат секреты).
    pub fn profiles_json(&self) -> &str {
        self.profiles_json.as_ref()
    }
}

impl fmt::Debug for TproxyEndpointHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TproxyEndpointHandle")
            .field("endpoint_id", &self.endpoint_id)
            .field("is_primary", &self.is_primary)
            .field("revision", &self.revision)
            .field("listen_addr", &self.listen_addr)
            .field("admin_addr", &self.admin_addr)
            .field("config_json", &"[REDACTED]")
            .field("profiles_json", &"[REDACTED]")
            .finish()
    }
}

/// Явно принятое соединение и снимок эндпоинта для передачи реальному обработчику.
pub struct TproxyAccepted<S> {
    /// Снимок эндпоинта на момент приёма соединения.
    pub endpoint: TproxyEndpointHandle,
    /// Роль слушателя, принявшего соединение.
    pub role: TproxyListenerRole,
    /// Принятое соединение.
    pub stream: S,
}

impl<S: fmt::Debug> fmt::Debug for TproxyAccepted<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TproxyAccepted")
            .field("endpoint", &self.endpoint)
            .field("role", &self.role)
            .field("stream", &self.stream)
            .finish()
    }
}

/// Итог успешного применения набора эндпоинтов (без секретов).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TproxyApplyReport {
    /// Новые эндпоинты, для которых открыты слушатели.
    pub started: Vec<String>,
    /// Существующие эндпоинты, состояние которых перезапущено.
    pub restarted: Vec<String>,
    /// Эндпоинты, у которых без перепривязки обновлены только профили.
    pub profiles_updated: Vec<String>,
    /// Эндпоинты, чьи байты файлов и адреса не изменились.
    pub unchanged: Vec<String>,
    /// Эндпоинты, исключённые из желаемого набора, с закрытыми слушателями.
    pub removed: Vec<String>,
}

#[derive(Clone)]
struct TproxyEndpointState {
    endpoint_id: String,
    is_primary: bool,
    config_file_name: String,
    profiles_file_name: String,
    config_json: Arc<str>,
    profiles_json: Arc<str>,
    listen_addr: SocketAddr,
    admin_addr: Option<SocketAddr>,
    token_key: Arc<[u8]>,
    revision: u64,
}

struct TproxyInstance<L> {
    state: TproxyEndpointState,
    web: L,
    admin: Option<L>,
}

struct DesiredEndpoint {
    endpoint_id: String,
    is_primary: bool,
    config_file_name: String,
    profiles_file_name: String,
    config_json: Arc<str>,
    profiles_json: Arc<str>,
    listen_addr: SocketAddr,
    admin_addr: Option<SocketAddr>,
    token_key: Arc<[u8]>,
}

impl DesiredEndpoint {
    fn into_state(self, revision: u64) -> TproxyEndpointState {
        TproxyEndpointState {
            endpoint_id: self.endpoint_id,
            is_primary: self.is_primary,
            config_file_name: self.config_file_name,
            profiles_file_name: self.profiles_file_name,
            config_json: self.config_json,
            profiles_json: self.profiles_json,
            listen_addr: self.listen_addr,
            admin_addr: self.admin_addr,
            token_key: self.token_key,
            revision,
        }
    }
}

#[derive(Clone)]
struct ReleasableListener {
    endpoint_id: String,
    role: TproxyListenerRole,
}

enum WebPlan<L> {
    Reuse,
    Transfer(ReleasableListener),
    Bind(L),
}

enum AdminPlan<L> {
    Reuse,
    Remove,
    Transfer(ReleasableListener),
    Replace(L),
}

enum PlannedAction<L> {
    Unchanged,
    HotProfiles(Box<TproxyEndpointState>),
    /// Существующий экземпляр: неизменившиеся слушатели переиспользуются,
    /// освобождаемые чужие переносятся без EADDRINUSE (`#1489`), новые открываются до фиксации.
    Apply {
        state: Box<TproxyEndpointState>,
        web: WebPlan<L>,
        admin: AdminPlan<L>,
    },
    Start {
        state: Box<TproxyEndpointState>,
        web: WebPlan<L>,
        admin: Option<WebPlan<L>>,
    },
}

type PlannedEntry<L> = (String, PlannedAction<L>);
type PlannedEntries<L> = Vec<PlannedEntry<L>>;

#[derive(Clone)]
struct LastApplied {
    inputs: Vec<TproxyEndpointInput>,
    artifacts: StagedWebArtifacts,
}

/// Рантайм первичного и дополнительных экземпляров `tproxy`.
///
/// Владеет только открытыми им слушателями. Все методы изменения состояния
/// (`apply`, `restart`, `remove_endpoint`, `stop`) детерминированы, не используют
/// таймеров, опроса и фоновых потоков; приём соединений выполняет вызывающий.
pub struct TproxyRuntime<I: TproxyIo = SystemTcpIo> {
    io: I,
    instances: BTreeMap<String, TproxyInstance<I::Listener>>,
    last_applied: Option<LastApplied>,
    generation: u64,
}

impl TproxyRuntime<SystemTcpIo> {
    /// Создаёт рантайм с системными TCP-слушателями.
    pub fn system() -> Self {
        Self::new(SystemTcpIo)
    }
}

impl<I: TproxyIo> TproxyRuntime<I> {
    /// Создаёт пустой рантайм поверх заданной реализации ввода-вывода.
    pub fn new(io: I) -> Self {
        Self {
            io,
            instances: BTreeMap::new(),
            last_applied: None,
            generation: 0,
        }
    }

    /// Текущее поколение успешных изменений состава или состояния слушателей.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Применяет желаемый набор эндпоинтов и артефактов одной транзакцией.
    ///
    /// Пустой `artifacts.endpoints` означает выключенный веб-прокси: все слушатели
    /// закрываются, `inputs` игнорируются. Для непустого набора каждый артефакт
    /// обязан иметь ровно одни входные данные с тем же `endpoint_id`, и наоборот.
    ///
    /// Экземпляр не перепривязывается, если совпадают имена файлов, байты
    /// `config.json`, `token_key` и адреса; при изменении только `profiles.json`
    /// обновляется снимок профилей без закрытия слушателей. При смене адресов новые
    /// слушатели открываются до закрытия старых; ошибка привязки закрывает все уже
    /// открытые в этой попытке слушатели и сохраняет прежнее состояние целиком.
    pub fn apply(
        &mut self,
        inputs: &[TproxyEndpointInput],
        artifacts: &StagedWebArtifacts,
    ) -> Result<TproxyApplyReport, TproxyRuntimeError> {
        self.apply_inner(inputs, artifacts, false)
    }

    /// Принудительно перезапускает последний успешно применённый набор.
    ///
    /// Если `apply` ещё не вызывался, возвращает пустой отчёт без действий. После
    /// `stop` восстанавливает последний применённый набор; после `remove_endpoint`
    /// удалённый эндпоинт не возрождается. Слушатели с неизменившимися адресами
    /// переиспользуются, поэтому конфликта с самим собой не возникает.
    pub fn restart(&mut self) -> Result<TproxyApplyReport, TproxyRuntimeError> {
        let Some(last) = self.last_applied.clone() else {
            return Ok(TproxyApplyReport::default());
        };
        self.apply_inner(&last.inputs, &last.artifacts, true)
    }

    /// Останавливает все принадлежащие рантайму экземпляры; идемпотентно.
    ///
    /// Последний применённый набор сохраняется для явного [`Self::restart`].
    pub fn stop(&mut self) {
        let Self { io, instances, .. } = self;
        for inst in std::mem::take(instances).into_values() {
            io.close(inst.web);
            if let Some(admin) = inst.admin {
                io.close(admin);
            }
        }
    }

    /// Закрывает и снимает с владения один эндпоинт, не затрагивая остальные.
    ///
    /// Удалённый эндпоинт исключается из последнего применённого набора, поэтому
    /// последующий [`Self::restart`] его не восстанавливает — в том числе если
    /// рантайм перед удалением был остановлен. Возвращает `true`, если эндпоинт
    /// был запущен или присутствовал в последнем применённом наборе.
    pub fn remove_endpoint(&mut self, endpoint_id: &str) -> bool {
        let Self {
            io,
            instances,
            last_applied,
            generation,
        } = self;
        let inst = instances.remove(endpoint_id);
        let removed_running = inst.is_some();
        if let Some(inst) = inst {
            io.close(inst.web);
            if let Some(admin) = inst.admin {
                io.close(admin);
            }
        }
        let mut removed_planned = false;
        if let Some(last) = last_applied {
            let inputs_before = last.inputs.len();
            last.inputs.retain(|input| input.endpoint_id != endpoint_id);
            let endpoints_before = last.artifacts.endpoints.len();
            last.artifacts
                .endpoints
                .retain(|ep| ep.endpoint_id != endpoint_id);
            removed_planned = last.inputs.len() != inputs_before
                || last.artifacts.endpoints.len() != endpoints_before;
        }
        let removed = removed_running || removed_planned;
        if removed {
            *generation = generation.saturating_add(1);
        }
        removed
    }

    /// Возвращает `true`, только если первичный экземпляр запущен и его слушатели
    /// реально привязаны к ожидаемым loopback-адресам.
    pub fn is_primary_running(&self) -> bool {
        self.instances
            .get(PRIMARY_ENDPOINT_ID)
            .is_some_and(|inst| self.instance_is_live(inst))
    }

    /// Проверяет готовность первичного экземпляра по фактическому состоянию его
    /// слушателей. Полноценная HTTP-проба `/metrics` не выполняется.
    pub fn check_primary_ready(&self) -> Result<(), TproxyRuntimeError> {
        let Some(inst) = self.instances.get(PRIMARY_ENDPOINT_ID) else {
            return Err(TproxyRuntimeError::PrimaryNotReady {
                reason: "первичный экземпляр tproxy не запущен".to_owned(),
            });
        };
        self.check_owned_listener(&inst.web, inst.state.listen_addr, TproxyListenerRole::Web)?;
        match (&inst.admin, inst.state.admin_addr) {
            (Some(listener), Some(expected)) => {
                self.check_owned_listener(listener, expected, TproxyListenerRole::Admin)?;
            }
            (None, None) => {}
            _ => {
                return Err(TproxyRuntimeError::PrimaryNotReady {
                    reason: "admin-слушатель отсутствует при заданном admin-адресе".to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Возвращает снимок принадлежащего рантайму эндпоинта по идентификатору.
    pub fn endpoint(&self, endpoint_id: &str) -> Option<TproxyEndpointHandle> {
        self.instances
            .get(endpoint_id)
            .map(|inst| TproxyEndpointHandle::from_state(&inst.state))
    }

    /// Возвращает снимки всех эндпоинтов с живыми слушателями (в порядке идентификаторов).
    pub fn running_endpoints(&self) -> Vec<TproxyEndpointHandle> {
        self.instances
            .values()
            .filter(|inst| self.instance_is_live(inst))
            .map(|inst| TproxyEndpointHandle::from_state(&inst.state))
            .collect()
    }

    /// Заимствованный дескриптор слушателя эндпоинта для внешнего цикла готовности (Unix).
    ///
    /// Возвращает `None`, если эндпоинт или запрошенный слушатель отсутствует либо
    /// реализация ввода-вывода не предоставляет дескриптор. Владение остаётся у
    /// рантайма; дескриптор нельзя закрывать.
    #[cfg(unix)]
    pub fn listener_fd(
        &self,
        endpoint_id: &str,
        role: TproxyListenerRole,
    ) -> Option<BorrowedFd<'_>> {
        let instance = self.instances.get(endpoint_id)?;
        let listener = match role {
            TproxyListenerRole::Web => Some(&instance.web),
            TproxyListenerRole::Admin => instance.admin.as_ref(),
        }?;
        self.io.listener_fd(listener)
    }

    /// Явно пытается принять одно соединение с web- или admin-слушателя эндпоинта.
    ///
    /// Возвращает `Ok(None)`, если очередь приёма пуста либо у эндпоинта нет
    /// admin-слушателя. Неизвестный эндпоинт — ошибка [`TproxyRuntimeError::UnknownEndpoint`].
    /// Рантайм не читает запрос и не пишет ответ: поток передаётся вызывающему.
    pub fn try_accept(
        &mut self,
        endpoint_id: &str,
        role: TproxyListenerRole,
    ) -> Result<Option<TproxyAccepted<I::Stream>>, TproxyRuntimeError> {
        let Self { io, instances, .. } = self;
        let Some(inst) = instances.get(endpoint_id) else {
            return Err(TproxyRuntimeError::UnknownEndpoint {
                endpoint_id: endpoint_id.to_owned(),
            });
        };
        let listener = match role {
            TproxyListenerRole::Web => Some(&inst.web),
            TproxyListenerRole::Admin => inst.admin.as_ref(),
        };
        let Some(listener) = listener else {
            return Ok(None);
        };
        let stream = io
            .accept(listener)
            .map_err(|reason| TproxyRuntimeError::Accept {
                endpoint_id: inst.state.endpoint_id.clone(),
                role,
                reason,
            })?;
        Ok(stream.map(|stream| TproxyAccepted {
            endpoint: TproxyEndpointHandle::from_state(&inst.state),
            role,
            stream,
        }))
    }

    /// Явно принимает соединение и при наличии немедленно передаёт его обработчику.
    ///
    /// Возвращает `true`, если соединение было принято и передано.
    pub fn accept_with<H>(
        &mut self,
        endpoint_id: &str,
        role: TproxyListenerRole,
        handler: &mut H,
    ) -> Result<bool, TproxyRuntimeError>
    where
        H: FnMut(TproxyAccepted<I::Stream>),
    {
        if let Some(accepted) = self.try_accept(endpoint_id, role)? {
            handler(accepted);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn apply_inner(
        &mut self,
        inputs: &[TproxyEndpointInput],
        artifacts: &StagedWebArtifacts,
        force_restart: bool,
    ) -> Result<TproxyApplyReport, TproxyRuntimeError> {
        let desired = build_desired(inputs, artifacts)?;
        let actions = {
            let Self { io, instances, .. } = self;
            prepare_actions(io, instances, desired, force_restart)?
        };
        Ok(self.commit(inputs, artifacts, actions))
    }

    fn commit(
        &mut self,
        inputs: &[TproxyEndpointInput],
        artifacts: &StagedWebArtifacts,
        actions: PlannedEntries<I::Listener>,
    ) -> TproxyApplyReport {
        let Self {
            io,
            instances,
            last_applied,
            generation,
        } = self;
        let old = std::mem::take(instances);
        let mut old_states: BTreeMap<String, TproxyEndpointState> = BTreeMap::new();
        let mut old_listeners: BTreeMap<(String, TproxyListenerRole), I::Listener> = BTreeMap::new();
        for (id, inst) in old {
            old_states.insert(id.clone(), inst.state);
            old_listeners.insert((id.clone(), TproxyListenerRole::Web), inst.web);
            if let Some(admin) = inst.admin {
                old_listeners.insert((id, TproxyListenerRole::Admin), admin);
            }
        }

        let mut next = BTreeMap::new();
        let mut report = TproxyApplyReport::default();

        for (id, action) in actions {
            match action {
                PlannedAction::Unchanged => {
                    if let (Some(state), Some(web)) = (
                        old_states.remove(&id),
                        old_listeners.remove(&(id.clone(), TproxyListenerRole::Web)),
                    ) {
                        let admin = old_listeners.remove(&(id.clone(), TproxyListenerRole::Admin));
                        report.unchanged.push(id.clone());
                        next.insert(id, TproxyInstance { state, web, admin });
                    }
                }
                PlannedAction::HotProfiles(state) => {
                    if let (Some(_prev), Some(web)) = (
                        old_states.remove(&id),
                        old_listeners.remove(&(id.clone(), TproxyListenerRole::Web)),
                    ) {
                        let admin = old_listeners.remove(&(id.clone(), TproxyListenerRole::Admin));
                        report.profiles_updated.push(id.clone());
                        next.insert(
                            id,
                            TproxyInstance {
                                state: *state,
                                web,
                                admin,
                            },
                        );
                    }
                }
                PlannedAction::Apply { state, web, admin } => {
                    let _ = old_states.remove(&id);
                    let web_listener = match web {
                        WebPlan::Reuse => {
                            old_listeners.remove(&(id.clone(), TproxyListenerRole::Web))
                        }
                        WebPlan::Transfer(src) => {
                            old_listeners.remove(&(src.endpoint_id, src.role))
                        }
                        WebPlan::Bind(listener) => Some(listener),
                    };
                    let admin_listener = match admin {
                        AdminPlan::Reuse => {
                            old_listeners.remove(&(id.clone(), TproxyListenerRole::Admin))
                        }
                        AdminPlan::Remove => None,
                        AdminPlan::Transfer(src) => {
                            old_listeners.remove(&(src.endpoint_id, src.role))
                        }
                        AdminPlan::Replace(listener) => Some(listener),
                    };
                    if let Some(web) = web_listener {
                        report.restarted.push(id.clone());
                        next.insert(
                            id,
                            TproxyInstance {
                                state: *state,
                                web,
                                admin: admin_listener,
                            },
                        );
                    } else if let Some(listener) = admin_listener {
                        io.close(listener);
                    }
                }
                PlannedAction::Start { state, web, admin } => {
                    let web_listener = match web {
                        WebPlan::Reuse => {
                            old_listeners.remove(&(id.clone(), TproxyListenerRole::Web))
                        }
                        WebPlan::Transfer(src) => {
                            old_listeners.remove(&(src.endpoint_id, src.role))
                        }
                        WebPlan::Bind(listener) => Some(listener),
                    };
                    let admin_listener = match admin {
                        None => None,
                        Some(WebPlan::Reuse) => {
                            old_listeners.remove(&(id.clone(), TproxyListenerRole::Admin))
                        }
                        Some(WebPlan::Transfer(src)) => {
                            old_listeners.remove(&(src.endpoint_id, src.role))
                        }
                        Some(WebPlan::Bind(listener)) => Some(listener),
                    };
                    if let Some(web) = web_listener {
                        report.started.push(id.clone());
                        next.insert(
                            id,
                            TproxyInstance {
                                state: *state,
                                web,
                                admin: admin_listener,
                            },
                        );
                    } else if let Some(listener) = admin_listener {
                        io.close(listener);
                    }
                }
            }
        }

        for id in old_states.into_keys() {
            report.removed.push(id);
        }

        *instances = next;
        *last_applied = Some(LastApplied {
            inputs: inputs.to_vec(),
            artifacts: artifacts.clone(),
        });
        *generation = generation.saturating_add(1);

        // Сначала публикуем новое состояние, затем закрываем оставшиеся старые слушатели:
        // переданные вызывающему соединения и снимки живут независимо от них.
        for listener in old_listeners.into_values() {
            io.close(listener);
        }
        report
    }

    fn instance_is_live(&self, inst: &TproxyInstance<I::Listener>) -> bool {
        let web_live = self
            .io
            .listener_local_addr(&inst.web)
            .is_ok_and(|addr| addr == inst.state.listen_addr);
        let admin_live = match (&inst.admin, inst.state.admin_addr) {
            (Some(listener), Some(expected)) => self
                .io
                .listener_local_addr(listener)
                .is_ok_and(|addr| addr == expected),
            (None, None) => true,
            _ => false,
        };
        web_live && admin_live
    }

    fn check_owned_listener(
        &self,
        listener: &I::Listener,
        expected: SocketAddr,
        role: TproxyListenerRole,
    ) -> Result<(), TproxyRuntimeError> {
        match self.io.listener_local_addr(listener) {
            Ok(actual) if actual == expected => Ok(()),
            Ok(_) => Err(TproxyRuntimeError::PrimaryNotReady {
                reason: format!(
                    "{role}-слушатель привязан не к ожидаемому loopback-адресу"
                ),
            }),
            Err(reason) => Err(TproxyRuntimeError::PrimaryNotReady {
                reason: format!("{role}-слушатель недоступен: {reason}"),
            }),
        }
    }
}

impl<I: TproxyIo> Drop for TproxyRuntime<I> {
    fn drop(&mut self) {
        self.stop();
    }
}

fn prepare_actions<I: TproxyIo>(
    io: &mut I,
    instances: &BTreeMap<String, TproxyInstance<I::Listener>>,
    desired: Vec<DesiredEndpoint>,
    force_restart: bool,
) -> Result<PlannedEntries<I::Listener>, TproxyRuntimeError> {
    // #1489: собираем пул собственных слушателей, освобождаемых в этом же apply
    // (у удаляемых или меняющих адрес эндпоинтов), чтобы обмен портами проходил без EADDRINUSE.
    let desired_by_id: BTreeMap<&str, &DesiredEndpoint> = desired
        .iter()
        .map(|ep| (ep.endpoint_id.as_str(), ep))
        .collect();
    let mut releasable: BTreeMap<SocketAddr, ReleasableListener> = BTreeMap::new();
    for (id, inst) in instances {
        let target = desired_by_id.get(id.as_str());
        if target.is_none_or(|d| d.listen_addr != inst.state.listen_addr) {
            releasable.insert(
                inst.state.listen_addr,
                ReleasableListener {
                    endpoint_id: id.clone(),
                    role: TproxyListenerRole::Web,
                },
            );
        }
        if let Some(admin_addr) = inst.state.admin_addr
            && target.is_none_or(|d| d.admin_addr != Some(admin_addr))
        {
            releasable.insert(
                admin_addr,
                ReleasableListener {
                    endpoint_id: id.clone(),
                    role: TproxyListenerRole::Admin,
                },
            );
        }
    }

    let mut actions = Vec::with_capacity(desired.len());
    for endpoint in desired {
        let existing = instances.get(&endpoint.endpoint_id);
        match prepare_one(io, existing, endpoint, force_restart, &mut releasable) {
            Ok(entry) => actions.push(entry),
            Err(err) => {
                close_uncommitted(io, actions);
                return Err(err);
            }
        }
    }
    Ok(actions)
}

fn prepare_one<I: TproxyIo>(
    io: &mut I,
    existing: Option<&TproxyInstance<I::Listener>>,
    desired: DesiredEndpoint,
    force_restart: bool,
    releasable: &mut BTreeMap<SocketAddr, ReleasableListener>,
) -> Result<PlannedEntry<I::Listener>, TproxyRuntimeError> {
    let endpoint_id = desired.endpoint_id.clone();
    if let Some(inst) = existing {
        let same_addrs = inst.state.listen_addr == desired.listen_addr
            && inst.state.admin_addr == desired.admin_addr;
        let same_identity = same_addrs
            && inst.state.config_file_name == desired.config_file_name
            && inst.state.profiles_file_name == desired.profiles_file_name
            && inst.state.token_key.as_ref() == desired.token_key.as_ref()
            && inst.state.config_json.as_ref() == desired.config_json.as_ref();
        let revision = inst.state.revision.saturating_add(1);

        if !force_restart && same_identity {
            if inst.state.profiles_json.as_ref() == desired.profiles_json.as_ref() {
                return Ok((endpoint_id, PlannedAction::Unchanged));
            }
            let state = desired.into_state(revision);
            return Ok((
                endpoint_id,
                PlannedAction::HotProfiles(Box::new(state)),
            ));
        }

        // Частичное изменение адресов: неизменившийся слушатель остаётся открытым,
        // освобождаемый чужой переносится, новый открывается до фиксации; при ошибке старые целы.
        let web = if inst.state.listen_addr == desired.listen_addr {
            WebPlan::Reuse
        } else if let Some(src) = releasable.remove(&desired.listen_addr) {
            WebPlan::Transfer(src)
        } else {
            WebPlan::Bind(io.bind_loopback(desired.listen_addr).map_err(|reason| {
                TproxyRuntimeError::Bind {
                    endpoint_id: desired.endpoint_id.clone(),
                    role: TproxyListenerRole::Web,
                    addr: desired.listen_addr,
                    reason,
                }
            })?)
        };
        let admin_plan = match desired.admin_addr {
            None => AdminPlan::Remove,
            Some(addr) if inst.state.admin_addr == Some(addr) => AdminPlan::Reuse,
            Some(addr) => {
                if let Some(src) = releasable.remove(&addr) {
                    AdminPlan::Transfer(src)
                } else {
                    match io.bind_loopback(addr) {
                        Ok(listener) => AdminPlan::Replace(listener),
                        Err(reason) => {
                            if let WebPlan::Bind(listener) = web {
                                io.close(listener);
                            }
                            return Err(TproxyRuntimeError::Bind {
                                endpoint_id: desired.endpoint_id.clone(),
                                role: TproxyListenerRole::Admin,
                                addr,
                                reason,
                            });
                        }
                    }
                }
            }
        };
        let state = desired.into_state(revision);
        return Ok((
            endpoint_id,
            PlannedAction::Apply {
                state: Box::new(state),
                web,
                admin: admin_plan,
            },
        ));
    }

    let web = if let Some(src) = releasable.remove(&desired.listen_addr) {
        WebPlan::Transfer(src)
    } else {
        WebPlan::Bind(io.bind_loopback(desired.listen_addr).map_err(|reason| {
            TproxyRuntimeError::Bind {
                endpoint_id: desired.endpoint_id.clone(),
                role: TproxyListenerRole::Web,
                addr: desired.listen_addr,
                reason,
            }
        })?)
    };
    let admin = match desired.admin_addr {
        Some(addr) => {
            if let Some(src) = releasable.remove(&addr) {
                Some(WebPlan::Transfer(src))
            } else {
                match io.bind_loopback(addr) {
                    Ok(listener) => Some(WebPlan::Bind(listener)),
                    Err(reason) => {
                        if let WebPlan::Bind(listener) = web {
                            io.close(listener);
                        }
                        return Err(TproxyRuntimeError::Bind {
                            endpoint_id: desired.endpoint_id.clone(),
                            role: TproxyListenerRole::Admin,
                            addr,
                            reason,
                        });
                    }
                }
            }
        }
        None => None,
    };
    let state = desired.into_state(1);
    Ok((
        endpoint_id,
        PlannedAction::Start {
            state: Box::new(state),
            web,
            admin,
        },
    ))
}

fn close_uncommitted<I: TproxyIo>(io: &mut I, actions: PlannedEntries<I::Listener>) {
    for (_, action) in actions {
        match action {
            PlannedAction::Start { web, admin, .. } => {
                if let WebPlan::Bind(listener) = web {
                    io.close(listener);
                }
                if let Some(WebPlan::Bind(listener)) = admin {
                    io.close(listener);
                }
            }
            PlannedAction::Apply { web, admin, .. } => {
                if let WebPlan::Bind(listener) = web {
                    io.close(listener);
                }
                if let AdminPlan::Replace(listener) = admin {
                    io.close(listener);
                }
            }
            PlannedAction::Unchanged | PlannedAction::HotProfiles(_) => {}
        }
    }
}

fn build_desired(
    inputs: &[TproxyEndpointInput],
    artifacts: &StagedWebArtifacts,
) -> Result<Vec<DesiredEndpoint>, TproxyRuntimeError> {
    if artifacts.endpoints.is_empty() {
        return Ok(Vec::new());
    }

    let mut inputs_by_id: BTreeMap<&str, &TproxyEndpointInput> = BTreeMap::new();
    for input in inputs {
        validate_input(input)?;
        if inputs_by_id
            .insert(input.endpoint_id.as_str(), input)
            .is_some()
        {
            return Err(TproxyRuntimeError::InvalidEndpoint {
                endpoint_id: input.endpoint_id.clone(),
                reason: "дублирующийся идентификатор входных данных".to_owned(),
            });
        }
    }

    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    let mut seen_addrs: BTreeSet<SocketAddr> = BTreeSet::new();
    let mut desired = Vec::with_capacity(artifacts.endpoints.len());

    for ep in &artifacts.endpoints {
        if !is_valid_endpoint_id(&ep.endpoint_id) {
            return Err(TproxyRuntimeError::InvalidEndpoint {
                endpoint_id: ep.endpoint_id.clone(),
                reason: "недопустимый идентификатор артефакта эндпоинта".to_owned(),
            });
        }
        if ep.is_primary != (ep.endpoint_id == PRIMARY_ENDPOINT_ID) {
            return Err(TproxyRuntimeError::InvalidArtifacts {
                reason: format!(
                    "артефакт '{}' имеет несогласованный признак primary",
                    ep.endpoint_id
                ),
            });
        }
        if !seen_ids.insert(ep.endpoint_id.as_str()) {
            return Err(TproxyRuntimeError::InvalidArtifacts {
                reason: format!("дублирующийся артефакт эндпоинта '{}'", ep.endpoint_id),
            });
        }
        if ep.config_json.is_empty() || ep.profiles_json.is_empty() {
            return Err(TproxyRuntimeError::InvalidArtifacts {
                reason: format!(
                    "пустые байты config.json или profiles.json для эндпоинта '{}'",
                    ep.endpoint_id
                ),
            });
        }
        let Some(input) = inputs_by_id.remove(ep.endpoint_id.as_str()) else {
            return Err(TproxyRuntimeError::InvalidEndpoint {
                endpoint_id: ep.endpoint_id.clone(),
                reason: "нет входных данных слушателей для артефакта".to_owned(),
            });
        };
        for addr in [Some(input.listen), input.admin_listen]
            .into_iter()
            .flatten()
        {
            if !seen_addrs.insert(addr) {
                return Err(TproxyRuntimeError::InvalidEndpoint {
                    endpoint_id: ep.endpoint_id.clone(),
                    reason: format!("адрес {addr} уже занят другим слушателем tproxy"),
                });
            }
        }
        desired.push(DesiredEndpoint {
            endpoint_id: ep.endpoint_id.clone(),
            is_primary: ep.is_primary,
            config_file_name: ep.config_file_name.clone(),
            profiles_file_name: ep.profiles_file_name.clone(),
            config_json: Arc::from(ep.config_json.as_str()),
            profiles_json: Arc::from(ep.profiles_json.as_str()),
            listen_addr: input.listen,
            admin_addr: input.admin_listen,
            token_key: Arc::from(input.token_key.as_slice()),
        });
    }

    if let Some(id) = inputs_by_id.keys().next() {
        return Err(TproxyRuntimeError::InvalidEndpoint {
            endpoint_id: (*id).to_owned(),
            reason: "нет артефакта для входных данных эндпоинта".to_owned(),
        });
    }

    Ok(desired)
}

fn validate_input(input: &TproxyEndpointInput) -> Result<(), TproxyRuntimeError> {
    if !is_valid_endpoint_id(&input.endpoint_id) {
        return Err(TproxyRuntimeError::InvalidEndpoint {
            endpoint_id: input.endpoint_id.clone(),
            reason: format!(
                "идентификатор должен быть непустым и состоять из [A-Za-z0-9_-] длиной до {MAX_ENDPOINT_ID_LEN}"
            ),
        });
    }
    if !input.listen.ip().is_loopback() || input.listen.port() == 0 {
        return Err(TproxyRuntimeError::InvalidEndpoint {
            endpoint_id: input.endpoint_id.clone(),
            reason: format!(
                "listen {} должен быть числовым loopback-адресом с ненулевым портом",
                input.listen
            ),
        });
    }
    if let Some(admin) = input.admin_listen
        && (!admin.ip().is_loopback() || admin.port() == 0)
    {
        return Err(TproxyRuntimeError::InvalidEndpoint {
            endpoint_id: input.endpoint_id.clone(),
            reason: format!(
                "admin_listen {admin} должен быть числовым loopback-адресом с ненулевым портом"
            ),
        });
    }
    if let Some(admin) = input.admin_listen
        && admin == input.listen
    {
        return Err(TproxyRuntimeError::InvalidEndpoint {
            endpoint_id: input.endpoint_id.clone(),
            reason: "listen и admin_listen должны различаться".to_owned(),
        });
    }
    if input.token_key.len() != TOKEN_KEY_LEN {
        return Err(TproxyRuntimeError::InvalidEndpoint {
            endpoint_id: input.endpoint_id.clone(),
            reason: format!("токен-ключ должен содержать {TOKEN_KEY_LEN} байт"),
        });
    }
    Ok(())
}

fn is_valid_endpoint_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ENDPOINT_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[cfg(all(test, unix))]
mod tests {
    use super::{SystemTcpIo, TproxyIo};
    use std::net::TcpListener;

    #[test]
    fn system_io_exposes_borrowed_listener_descriptor() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(SystemTcpIo.listener_fd(&listener).is_some());
    }
}
