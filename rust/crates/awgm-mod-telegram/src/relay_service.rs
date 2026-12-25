//! Жизненный цикл веб-релей `tproxy`: транзакционное применение проверенных
//! файлов, владение серверами `relay_http::Server` по эндпоинтам, явная выдача
//! готовых loopback-соединений вызывающему и ограниченные рабочие потоки
//! обработки клиентов.
//!
//! Слушатели принадлежат [`TproxyRuntime`], серверы — этой службе. Приём
//! соединений не опрашивается в фоне: вызывающий сам получает уведомление о
//! готовности сокета и вызывает [`RelayService::dispatch`], который drains одно
//! соединение через `try_accept`. Закрытие службы отменяет активные клиентские
//! соединения и дожидается рабочих потоков.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::relay_http::Server;
use crate::relay_manager::Manager;
use crate::relay_token;
use crate::relay_types::{Fault, Profile};
use crate::tproxy_files::{LoadedTproxyFiles, TproxyFilesError, apply_loaded_tproxy_files};
use crate::tproxy_runtime::{
    TproxyApplyReport, TproxyEndpointHandle, TproxyListenerRole, TproxyRuntime, TproxyRuntimeError,
};

/// Верхняя граница одновременно обслуживаемых клиентских соединений.
///
/// Приём ограничен заранее, чтобы поток готовых сокетов не порождал
/// неограниченное число потоков на роутере с малым объёмом ОЗУ.
const MAX_CLIENT_WORKERS: usize = 128;

struct ServiceEndpoint {
    server: Arc<Server>,
    /// Текущие профили сервера — нужны для отката горячего обновления.
    profiles: Vec<Profile>,
}

struct PendingReplace {
    id: String,
    server: Arc<Server>,
    profiles: Vec<Profile>,
}

struct ClientWorker {
    endpoint_id: String,
    cancel_stream: Arc<CancelStream>,
    join: JoinHandle<()>,
}

/// Общий клон клиентского сокета для отмены; рабочий поток закрывает его при выходе.
struct CancelStream {
    cloned: Mutex<Option<TcpStream>>,
}

impl CancelStream {
    fn new(stream: TcpStream) -> Arc<Self> {
        Arc::new(Self {
            cloned: Mutex::new(Some(stream)),
        })
    }

    fn shutdown(&self) {
        let mut guard = self
            .cloned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(stream) = guard.as_ref() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        let _ = guard.take();
    }

    fn release(&self) {
        let _ = self
            .cloned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

/// Гарантирует закрытие клона при любом выходе рабочего потока, а не только при следующем dispatch.
struct ReleaseCancelOnExit(Arc<CancelStream>);

impl Drop for ReleaseCancelOnExit {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Служба веб-ретрансляторов `tproxy` для первичного и дополнительных эндпоинтов.
pub struct RelayService {
    runtime: TproxyRuntime,
    endpoints: BTreeMap<String, ServiceEndpoint>,
    workers: Vec<ClientWorker>,
    applied_files: Vec<LoadedTproxyFiles>,
}

impl RelayService {
    /// Создаёт пустую службу с системными loopback-слушателями.
    pub fn new() -> Self {
        Self {
            runtime: TproxyRuntime::system(),
            endpoints: BTreeMap::new(),
            workers: Vec::new(),
            applied_files: Vec::new(),
        }
    }

    /// Применяет проверенные файлы `tproxy` одной транзакцией.
    ///
    /// Слушатели переключает [`apply_loaded_tproxy_files`]; для каждого
    /// эндпоинта сервер заменяется только при смене конфигурации или ключа,
    /// при изменении лишь профилей вызывается `update_profiles`, а неизменные
    /// серверы сохраняются. Ошибка привязки слушателя не затрагивает прежнее
    /// состояние. Если после переключения слушателей не удалось подготовить
    /// сервер или обновить профили, прежний набор файлов применяется заново, а
    /// уже сделанные изменения серверов откатываются.
    pub fn apply(&mut self, files: &[LoadedTproxyFiles]) -> Result<(), Fault> {
        let previous = self.applied_files.clone();
        let report =
            apply_loaded_tproxy_files(&mut self.runtime, files).map_err(map_files_error)?;
        if let Err(fault) = self.reconcile(files, &report) {
            if apply_loaded_tproxy_files(&mut self.runtime, &previous).is_err() {
                self.stop();
            }
            return Err(fault);
        }
        self.applied_files = files.to_vec();
        Ok(())
    }

    /// Принимает и запускает одно готовое соединение с указанного слушателя.
    ///
    /// Вызывается по уведомлению о готовности сокета, без фонового опроса.
    /// Возвращает `false`, если очередь приёма пуста. При исчерпании границы
    /// рабочих потоков соединение закрывается и возвращается [`Fault::Limit`].
    pub fn dispatch(&mut self, id: &str, role: TproxyListenerRole) -> Result<bool, Fault> {
        self.reap_finished_workers();
        let Some(accepted) = self
            .runtime
            .try_accept(id, role)
            .map_err(map_runtime_error)?
        else {
            return Ok(false);
        };
        let Some(endpoint) = self.endpoints.get(id) else {
            drop(accepted);
            return Err(Fault::Protocol);
        };
        if self.workers.len() >= MAX_CLIENT_WORKERS {
            drop(accepted);
            return Err(Fault::Limit);
        }

        let server = Arc::clone(&endpoint.server);
        let cancel_stream = CancelStream::new(accepted.stream.try_clone().map_err(|_| Fault::Io)?);
        let worker_cancel = Arc::clone(&cancel_stream);
        let admin = matches!(role, TproxyListenerRole::Admin);
        let stream = accepted.stream;
        let handle = thread::Builder::new()
            .name("tproxy-client".to_owned())
            .spawn(move || {
                let _release = ReleaseCancelOnExit(worker_cancel);
                let _ = server.serve(stream, admin);
            })
            .map_err(|_| Fault::Io)?;
        self.workers.push(ClientWorker {
            endpoint_id: id.to_owned(),
            cancel_stream,
            join: handle,
        });
        Ok(true)
    }

    /// Останавливает слушатели, закрывает серверы и отменяет клиентские потоки.
    ///
    /// Идемпотентна. После остановки служба готова к новому [`Self::apply`].
    pub fn stop(&mut self) {
        self.runtime.stop();
        let endpoints = std::mem::take(&mut self.endpoints);
        // Сначала shutdown серверов будит сессии и ожидающие их обработчики;
        // только затем закрываем клиентские сокеты и дожидаемся рабочих потоков.
        for endpoint in endpoints.values() {
            endpoint.server.shutdown();
        }
        self.cancel_all_workers();
        drop(endpoints);
        self.applied_files.clear();
    }

    /// Возвращает менеджер сессий и токенов эндпоинта, если он запущен.
    pub fn manager(&self, id: &str) -> Option<&Arc<Manager>> {
        self.endpoints
            .get(id)
            .map(|endpoint| endpoint.server.manager())
    }

    /// Возвращает все активные менеджеры сессий запущенных эндпоинтов (для снимка телеметрии `B79`).
    pub fn active_managers(&self) -> Vec<Arc<Manager>> {
        self.endpoints
            .values()
            .map(|endpoint| Arc::clone(endpoint.server.manager()))
            .collect()
    }

    /// Проверяет готовность первичного экземпляра по фактически привязанным слушателям.
    pub fn check_primary_ready(&self) -> Result<(), TproxyRuntimeError> {
        self.runtime.check_primary_ready()
    }

    /// Снимки запущенных экземпляров с фактическими loopback-адресами.
    pub fn running_handles(&self) -> Vec<TproxyEndpointHandle> {
        self.runtime.running_endpoints()
    }

    /// Поколение применённого набора слушателей.
    pub fn runtime_generation(&self) -> u64 {
        self.runtime.generation()
    }

    /// Пары `(эндпоинт, роль)` для всех открытых сейчас слушателей (Unix).
    #[cfg(unix)]
    pub fn active_listener_ids(&self) -> Vec<(String, TproxyListenerRole)> {
        let mut out = Vec::new();
        for id in self.endpoints.keys() {
            for role in [TproxyListenerRole::Web, TproxyListenerRole::Admin] {
                if self.runtime.listener_fd(id, role).is_some() {
                    out.push((id.clone(), role));
                }
            }
        }
        out
    }

    /// Заимствованный дескриптор слушателя эндпоинта для внешнего цикла готовности (Unix).
    ///
    /// Владение остаётся у службы; дескриптор нельзя закрывать и удерживать после
    /// остановки или переприменения службы.
    #[cfg(unix)]
    pub fn listener_fd(
        &self,
        id: &str,
        role: TproxyListenerRole,
    ) -> Option<std::os::fd::BorrowedFd<'_>> {
        self.runtime.listener_fd(id, role)
    }

    fn reconcile(
        &mut self,
        files: &[LoadedTproxyFiles],
        report: &TproxyApplyReport,
    ) -> Result<(), Fault> {
        let handles = self.runtime.running_endpoints();
        let mut loaded_by_id: BTreeMap<String, &LoadedTproxyFiles> = BTreeMap::new();
        let mut running_ids = BTreeSet::new();
        for handle in &handles {
            let id = handle.endpoint_id().to_owned();
            let Some(loaded) = find_loaded(files, handle) else {
                return Err(Fault::Protocol);
            };
            running_ids.insert(id.clone());
            loaded_by_id.insert(id, loaded);
        }

        let mut replaces: Vec<PendingReplace> = Vec::new();
        let mut updates: Vec<(String, Vec<Profile>)> = Vec::new();

        for (id, loaded) in &loaded_by_id {
            let existing = self.endpoints.contains_key(id);
            let replace = !existing
                || report.started.iter().any(|value| value == id)
                || report.restarted.iter().any(|value| value == id);
            if replace {
                let (server, profiles) = match build_endpoint_server(loaded) {
                    Ok(built) => built,
                    Err(fault) => {
                        shutdown_pending(replaces);
                        return Err(fault);
                    }
                };
                replaces.push(PendingReplace {
                    id: id.clone(),
                    server,
                    profiles,
                });
            } else if report.profiles_updated.iter().any(|value| value == id) {
                let profiles = match relay_token::profiles(loaded.config(), loaded.profiles_bytes())
                {
                    Ok(profiles) => profiles,
                    Err(fault) => {
                        shutdown_pending(replaces);
                        return Err(fault);
                    }
                };
                updates.push((id.clone(), profiles));
            }
        }

        let mut applied_updates: Vec<(String, Vec<Profile>)> = Vec::new();
        for (id, new_profiles) in &updates {
            let Some(endpoint) = self.endpoints.get(id) else {
                revert_profile_updates(&self.endpoints, applied_updates);
                shutdown_pending(replaces);
                return Err(Fault::Protocol);
            };
            let old_profiles = endpoint.profiles.clone();
            if let Err(fault) = endpoint.server.update_profiles(new_profiles.clone()) {
                revert_profile_updates(&self.endpoints, applied_updates);
                shutdown_pending(replaces);
                return Err(fault);
            }
            applied_updates.push((id.clone(), old_profiles));
        }

        let removals: Vec<String> = self
            .endpoints
            .keys()
            .filter(|id| !running_ids.contains(*id))
            .cloned()
            .collect();
        for id in removals {
            if let Some(endpoint) = self.endpoints.remove(&id) {
                // Порядок важен: shutdown закрывает сессии (включая активные
                // long-poll/WebSocket обработчики), затем отмена сокетов будит I/O
                // и join гарантирует завершение старых работников до возврата.
                endpoint.server.shutdown();
                self.cancel_endpoint_workers(&id);
            }
        }

        for pending in replaces {
            if let Some(old) = self.endpoints.remove(&pending.id) {
                old.server.shutdown();
                self.cancel_endpoint_workers(&pending.id);
            }
            self.endpoints.insert(
                pending.id,
                ServiceEndpoint {
                    server: pending.server,
                    profiles: pending.profiles,
                },
            );
        }

        for (id, profiles) in updates {
            if let Some(endpoint) = self.endpoints.get_mut(&id) {
                endpoint.profiles = profiles;
            }
        }
        Ok(())
    }

    fn reap_finished_workers(&mut self) {
        if self.workers.is_empty() {
            return;
        }
        let mut alive = Vec::with_capacity(self.workers.len());
        for worker in self.workers.drain(..) {
            if worker.join.is_finished() {
                let _ = worker.join.join();
            } else {
                alive.push(worker);
            }
        }
        self.workers = alive;
    }

    fn cancel_endpoint_workers(&mut self, id: &str) {
        let mut remaining = Vec::with_capacity(self.workers.len());
        let mut cancelled = Vec::new();
        for worker in self.workers.drain(..) {
            if worker.endpoint_id == id {
                worker.cancel_stream.shutdown();
                cancelled.push(worker.join);
            } else {
                remaining.push(worker);
            }
        }
        self.workers = remaining;
        for join in cancelled {
            let _ = join.join();
        }
    }

    fn cancel_all_workers(&mut self) {
        let workers = std::mem::take(&mut self.workers);
        for worker in &workers {
            worker.cancel_stream.shutdown();
        }
        for worker in workers {
            let _ = worker.join.join();
        }
    }
}

impl Default for RelayService {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RelayService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_endpoint_server(loaded: &LoadedTproxyFiles) -> Result<(Arc<Server>, Vec<Profile>), Fault> {
    let profiles = relay_token::profiles(loaded.config(), loaded.profiles_bytes())?;
    let key = *loaded.token_key().expose();
    let server = Server::new(loaded.config().clone(), profiles.clone(), key)?;
    Ok((server, profiles))
}

fn endpoint_addrs(loaded: &LoadedTproxyFiles) -> Option<(SocketAddr, Option<SocketAddr>)> {
    let config = loaded.config();
    let listen = config.listen.parse::<SocketAddr>().ok()?;
    let admin = if config.admin_listen.is_empty() {
        None
    } else {
        Some(config.admin_listen.parse::<SocketAddr>().ok()?)
    };
    Some((listen, admin))
}

fn find_loaded<'a>(
    files: &'a [LoadedTproxyFiles],
    handle: &TproxyEndpointHandle,
) -> Option<&'a LoadedTproxyFiles> {
    files.iter().find(|loaded| {
        endpoint_addrs(loaded).is_some_and(|(listen, admin)| {
            listen == handle.listen_addr()
                && admin == handle.admin_addr()
                && loaded.config_bytes() == handle.config_json().as_bytes()
                && loaded.profiles_bytes() == handle.profiles_json().as_bytes()
        })
    })
}

fn shutdown_pending(pending: Vec<PendingReplace>) {
    for item in pending {
        item.server.shutdown();
    }
}

fn revert_profile_updates(
    endpoints: &BTreeMap<String, ServiceEndpoint>,
    updates: Vec<(String, Vec<Profile>)>,
) {
    for (id, profiles) in updates.into_iter().rev() {
        if let Some(endpoint) = endpoints.get(&id) {
            let _ = endpoint.server.update_profiles(profiles);
        }
    }
}

fn map_files_error(error: TproxyFilesError) -> Fault {
    match error {
        TproxyFilesError::ConfigFile
        | TproxyFilesError::ProfilesFile
        | TproxyFilesError::TokenKeyFile
        | TproxyFilesError::RuntimeRejected => Fault::Io,
        TproxyFilesError::ProfilesPermissions | TproxyFilesError::TokenKeyPermissions => {
            Fault::Authentication
        }
        TproxyFilesError::InvalidConfig
        | TproxyFilesError::InvalidProfiles
        | TproxyFilesError::InvalidPath
        | TproxyFilesError::InvalidEndpointSet => Fault::Protocol,
    }
}

fn map_runtime_error(error: TproxyRuntimeError) -> Fault {
    match error {
        TproxyRuntimeError::Accept { .. } | TproxyRuntimeError::Bind { .. } => Fault::Io,
        TproxyRuntimeError::InvalidEndpoint { .. }
        | TproxyRuntimeError::InvalidArtifacts { .. }
        | TproxyRuntimeError::UnknownEndpoint { .. }
        | TproxyRuntimeError::PrimaryNotReady { .. } => Fault::Protocol,
    }
}

#[cfg(test)]
mod tests {
    use super::RelayService;
    use crate::relay_types::Fault;
    use crate::tproxy_files::{LoadedTproxyFiles, load_tproxy_files};
    use crate::tproxy_runtime::TproxyListenerRole;
    use std::collections::BTreeSet;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};

    const SECRET_A: &str = "00112233445566778899aabbccddeeff";
    const SECRET_B: &str = "ffeeddccbbaa99887766554433221100";

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("awgm-relay-service-test-{pid}-{id}"));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn write_default_key(dir: &Path, byte: u8) {
        write_file(&dir.join("token.key"), &[byte; 32]);
    }

    fn endpoint_config(
        hostname: &str,
        web: SocketAddr,
        admin: SocketAddr,
        profiles_file: &str,
    ) -> String {
        serde_json::json!({
            "public_hostname": hostname,
            "base_path": "",
            "listen": web.to_string(),
            "admin_listen": admin.to_string(),
            "public_fallback": "builtin",
            "static_routes": "exact",
            "profiles_file": profiles_file,
            "token_key_file": "token.key",
        })
        .to_string()
    }

    fn profiles_document(name: &str, secret: &str) -> String {
        serde_json::json!({
            "profiles": [{
                "name": name,
                "secret": secret,
                "backend": "127.0.0.1:2398",
                "carrier_mode": "https",
            }]
        })
        .to_string()
    }

    struct EndpointSpec<'a> {
        config_name: &'a str,
        profiles_name: &'a str,
        profile_name: &'a str,
        secret: &'a str,
        web: SocketAddr,
        admin: SocketAddr,
        hostname: &'a str,
    }

    fn write_endpoint(dir: &Path, spec: EndpointSpec<'_>) {
        write_file(
            &dir.join(spec.profiles_name),
            profiles_document(spec.profile_name, spec.secret).as_bytes(),
        );
        write_file(
            &dir.join(spec.config_name),
            endpoint_config(spec.hostname, spec.web, spec.admin, spec.profiles_name).as_bytes(),
        );
    }

    fn load_endpoint(dir: &Path, config_name: &str) -> LoadedTproxyFiles {
        load_tproxy_files(&dir.join(config_name), None, None).unwrap()
    }

    fn free_addrs(count: usize) -> Vec<SocketAddr> {
        loop {
            let listeners: Vec<TcpListener> = (0..count)
                .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
                .collect();
            let addrs: Vec<SocketAddr> = listeners
                .iter()
                .map(|listener| listener.local_addr().unwrap())
                .collect();
            let unique: BTreeSet<SocketAddr> = addrs.iter().copied().collect();
            if unique.len() == count {
                return addrs;
            }
        }
    }

    #[test]
    fn apply_starts_primary_manager_with_profiles() {
        let _guard = serial();
        let dir = TestDir::new();
        let addrs = free_addrs(2);
        write_default_key(dir.path(), 0x11);
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config.json",
                profiles_name: "profiles.json",
                profile_name: "alpha",
                secret: SECRET_A,
                web: addrs[0],
                admin: addrs[1],
                hostname: "example.com",
            },
        );
        let files = load_endpoint(dir.path(), "config.json");
        let mut service = RelayService::new();
        assert!(service.manager("primary").is_none());

        service.apply(&[files]).unwrap();
        let manager = service.manager("primary").expect("primary manager");
        let profiles = manager.profiles();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "alpha");
        assert_eq!(profiles[0].backend, "127.0.0.1:2398");

        service.stop();
        assert!(service.manager("primary").is_none());
    }

    #[test]
    fn hot_profiles_keep_server_and_config_or_key_change_replaces_it() {
        let _guard = serial();
        let dir = TestDir::new();
        let addrs = free_addrs(2);
        write_default_key(dir.path(), 0x22);
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config.json",
                profiles_name: "profiles.json",
                profile_name: "alpha",
                secret: SECRET_A,
                web: addrs[0],
                admin: addrs[1],
                hostname: "example.com",
            },
        );
        let mut service = RelayService::new();
        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();
        let first = Arc::clone(service.manager("primary").unwrap());

        write_file(
            &dir.path().join("profiles.json"),
            profiles_document("beta", SECRET_B).as_bytes(),
        );
        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();
        let second = Arc::clone(service.manager("primary").unwrap());
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(second.profiles()[0].name, "beta");

        write_file(
            &dir.path().join("config.json"),
            endpoint_config("changed.example.com", addrs[0], addrs[1], "profiles.json").as_bytes(),
        );
        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();
        let third = Arc::clone(service.manager("primary").unwrap());
        assert!(!Arc::ptr_eq(&second, &third));
        assert_eq!(third.profiles()[0].name, "beta");

        write_default_key(dir.path(), 0x33);
        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();
        let fourth = Arc::clone(service.manager("primary").unwrap());
        assert!(!Arc::ptr_eq(&third, &fourth));
        assert_eq!(fourth.profiles()[0].name, "beta");
    }

    #[test]
    fn bind_failure_keeps_old_runtime_and_server() {
        let _guard = serial();
        let dir = TestDir::new();
        let addrs = free_addrs(4);
        write_default_key(dir.path(), 0x44);
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config.json",
                profiles_name: "profiles.json",
                profile_name: "alpha",
                secret: SECRET_A,
                web: addrs[0],
                admin: addrs[1],
                hostname: "example.com",
            },
        );
        let mut service = RelayService::new();
        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();
        let old_manager = Arc::clone(service.manager("primary").unwrap());

        let blocker = TcpListener::bind(addrs[2]).unwrap();
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config.json",
                profiles_name: "profiles.json",
                profile_name: "alpha",
                secret: SECRET_A,
                web: addrs[2],
                admin: addrs[3],
                hostname: "example.com",
            },
        );
        let failing = load_endpoint(dir.path(), "config.json");
        assert_eq!(
            service.apply(std::slice::from_ref(&failing)),
            Err(Fault::Io)
        );
        assert!(Arc::ptr_eq(
            &old_manager,
            service.manager("primary").unwrap()
        ));

        let client = TcpStream::connect(addrs[0]).unwrap();
        assert!(
            service
                .dispatch("primary", TproxyListenerRole::Web)
                .unwrap()
        );
        drop(client);

        drop(blocker);
        service.apply(&[failing]).unwrap();
        assert!(!Arc::ptr_eq(
            &old_manager,
            service.manager("primary").unwrap()
        ));
    }

    #[test]
    fn multiple_endpoints_dispatch_drains_one_and_stop_cancels_workers() {
        let _guard = serial();
        let dir = TestDir::new();
        let addrs = free_addrs(4);
        write_default_key(dir.path(), 0x55);
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config.json",
                profiles_name: "profiles.json",
                profile_name: "one",
                secret: SECRET_A,
                web: addrs[0],
                admin: addrs[1],
                hostname: "example.com",
            },
        );
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config_ep2.json",
                profiles_name: "profiles_ep2.json",
                profile_name: "two",
                secret: SECRET_B,
                web: addrs[2],
                admin: addrs[3],
                hostname: "second.example.com",
            },
        );
        let primary = load_endpoint(dir.path(), "config.json");
        let secondary = load_endpoint(dir.path(), "config_ep2.json");
        let mut service = RelayService::new();
        service.apply(&[primary, secondary]).unwrap();
        assert_eq!(
            service.manager("primary").unwrap().profiles()[0].name,
            "one"
        );
        assert_eq!(service.manager("ep2").unwrap().profiles()[0].name, "two");

        assert!(
            !service
                .dispatch("primary", TproxyListenerRole::Web)
                .unwrap()
        );
        let client = TcpStream::connect(addrs[0]).unwrap();
        assert!(
            service
                .dispatch("primary", TproxyListenerRole::Web)
                .unwrap()
        );
        assert!(
            !service
                .dispatch("primary", TproxyListenerRole::Web)
                .unwrap()
        );
        let admin_client = TcpStream::connect(addrs[1]).unwrap();
        assert!(
            service
                .dispatch("primary", TproxyListenerRole::Admin)
                .unwrap()
        );
        assert!(!service.dispatch("ep2", TproxyListenerRole::Web).unwrap());

        service.stop();
        drop(client);
        drop(admin_client);
        assert!(service.manager("primary").is_none());
        assert!(service.manager("ep2").is_none());
        assert!(
            service
                .dispatch("primary", TproxyListenerRole::Web)
                .is_err()
        );
    }

    #[test]
    fn applying_no_files_removes_endpoints_and_restarts_fresh() {
        let _guard = serial();
        let dir = TestDir::new();
        let addrs = free_addrs(2);
        write_default_key(dir.path(), 0x66);
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config.json",
                profiles_name: "profiles.json",
                profile_name: "alpha",
                secret: SECRET_A,
                web: addrs[0],
                admin: addrs[1],
                hostname: "example.com",
            },
        );
        let mut service = RelayService::new();
        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();
        let first = Arc::clone(service.manager("primary").unwrap());

        service.apply(&[]).unwrap();
        assert!(service.manager("primary").is_none());
        assert!(
            service
                .dispatch("primary", TproxyListenerRole::Web)
                .is_err()
        );

        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();
        let second = Arc::clone(service.manager("primary").unwrap());
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(second.profiles()[0].name, "alpha");
    }

    #[cfg(unix)]
    #[test]
    fn exposes_borrowed_primary_listener_descriptors() {
        let _guard = serial();
        let dir = TestDir::new();
        let addrs = free_addrs(2);
        write_default_key(dir.path(), 0x77);
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config.json",
                profiles_name: "profiles.json",
                profile_name: "alpha",
                secret: SECRET_A,
                web: addrs[0],
                admin: addrs[1],
                hostname: "example.com",
            },
        );
        let mut service = RelayService::new();
        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();

        use std::os::fd::AsRawFd;
        let web_fd = service
            .listener_fd("primary", TproxyListenerRole::Web)
            .expect("web listener descriptor")
            .as_raw_fd();
        let admin_fd = service
            .listener_fd("primary", TproxyListenerRole::Admin)
            .expect("admin listener descriptor")
            .as_raw_fd();
        assert!(web_fd >= 0 && admin_fd >= 0 && web_fd != admin_fd);
        assert!(
            service
                .listener_fd("missing", TproxyListenerRole::Web)
                .is_none()
        );

        service.stop();
        assert!(
            service
                .listener_fd("primary", TproxyListenerRole::Web)
                .is_none()
        );
    }

    #[test]
    fn worker_exit_releases_cloned_descriptor_and_closes_client() {
        let _guard = serial();
        let dir = TestDir::new();
        let addrs = free_addrs(2);
        write_default_key(dir.path(), 0x88);
        write_endpoint(
            dir.path(),
            EndpointSpec {
                config_name: "config.json",
                profiles_name: "profiles.json",
                profile_name: "alpha",
                secret: SECRET_A,
                web: addrs[0],
                admin: addrs[1],
                hostname: "example.com",
            },
        );
        let mut service = RelayService::new();
        service
            .apply(&[load_endpoint(dir.path(), "config.json")])
            .unwrap();

        let mut client = TcpStream::connect(addrs[0]).unwrap();
        assert!(
            service
                .dispatch("primary", TproxyListenerRole::Web)
                .unwrap()
        );
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
            .unwrap();
        client.flush().unwrap();

        let worker = service.workers.remove(0);
        worker.join.join().unwrap();
        let released = worker
            .cancel_stream
            .cloned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none();
        assert!(released);

        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        assert!(response.starts_with(b"HTTP/1.1 200 OK\r\n"));
    }
}
