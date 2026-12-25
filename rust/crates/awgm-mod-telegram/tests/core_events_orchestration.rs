//! Детерминированные офлайн-тесты исполнимой оркестрации событий ядра (`startup`, `connected`,
//! `iface.changed`, `tunnel.changed`, `tunnel.deleted`, `module.changed`, `viewers`) в интеграции
//! с `TelegramOrchestrator`, изолированным `WanFirewallManager` и семантическим мостом ядра.
//!
//! Покрывает пункты `B11`, `B12`, `B23`, `B34`, `B36`, `B37`, `B42`–`B44`, `B46`, `B48`,
//! `B50`, `B51`, `B85`–`B89`, `B92`, `B93`, `B106`–`B110`, а также `MODULES.md §1–§4`:
//! - локальное поколение запроса (`request_generation`) и эпоха подключения (`connection_epoch`)
//!   без вымышленного `snapshot_seq` или номеров событий со стороны ядра;
//! - два отдельных неатомарных чтения `GET /tunnels` и `GET /ndms/interfaces` с подтверждением
//!   `instance_id` подключения до, между и после запросов;
//! - инвалидация устаревших чтений при переподключении (`connected`) и перекрытии новым запросом;
//! - отклонение дублирующихся и противоречивых связок туннель ↔ интерфейс;
//! - сохранение публикаций под управлением ядра при остановке, падении, блокировке и потере
//!   выхода в отличие от явного отзыва (`WebDisabledByConfig`, `FactoryReset`, `ModuleUninstall`).
//!
//! Все тесты строго офлайн: без сети, без таймеров, без внешних процессов, без реальных
//! сокетов и без доступа к путям хоста.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_mod_telegram::*;

const NOW_UNIX: i64 = 1_795_000_000;
const DUMMY_HEX: &str = "deadbeefcafebabe0123456789abcdef";
const SECRET_A: &str = "00112233445566778899aabbccddeeff";
const LEGACY_HEX: &str = "ffeeddccbbaa99887766554433221100";
const SOCKS_PASS: &str = "S0cks-Ev3nt-Pass-9142";

fn dummy_secret() -> MtProtoSecret {
    MtProtoSecret::normalize(DUMMY_HEX).unwrap()
}

fn secret_a() -> MtProtoSecret {
    MtProtoSecret::normalize(SECRET_A).unwrap()
}

fn legacy_secret() -> MtProtoSecret {
    MtProtoSecret::normalize(LEGACY_HEX).unwrap()
}

fn sample_user(id: &str, secret: MtProtoSecret) -> TelegramUser {
    TelegramUser {
        id: id.to_owned(),
        remark: format!("User {id}"),
        secret,
        enabled: true,
        created_at: format_rfc3339_utc(NOW_UNIX),
    }
}

fn sample_endpoint(id: &str, host: &str) -> WebProxyEndpoint {
    WebProxyEndpoint {
        id: id.to_owned(),
        hostname: host.to_owned(),
        listen_port: DEFAULT_ENDPOINT_LISTEN_PORT,
        admin_port: DEFAULT_ADMIN_PORT,
        description: String::new(),
        preset: Some(NetworkPreset::CdnStatic),
        carrier_mode: Some(CarrierMode::HttpsLanes),
        is_cdn: true,
        enabled: true,
        external_backend: false,
        public_upstream: String::new(),
        base_path: String::new(),
    }
}

fn dual_tunnel_config(tunnel_ref: &str, host: &str) -> TelegramConfig {
    let sec = secret_a();
    TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        public_hostname: host.to_owned(),
        direct_host: "203.0.113.10".to_owned(),
        direct_port: DEFAULT_DIRECT_PORT,
        secret: Some(sec.clone()),
        upstream_device: tunnel_ref.to_owned(),
        endpoints: vec![sample_endpoint("primary", host)],
        users: vec![sample_user("u1", sec)],
        ..TelegramConfig::default()
    }
}

fn tunnel_entry(id: &str, iface: &str, kernel: &str, available: bool) -> TunnelSnapshot {
    TunnelSnapshot {
        id: id.to_owned(),
        name: format!("Tunnel {id}"),
        kind: "kernel".to_owned(),
        iface: iface.to_owned(),
        kernel_iface: Some(kernel.to_owned()),
        is_server: false,
        available,
        status: if available {
            "running".to_owned()
        } else {
            "stopped".to_owned()
        },
        kernel_link_up: Some(available),
    }
}

fn fresh_tunnel(id: &str, iface: &str, kernel: &str, available: bool) -> CoreTunnelView {
    CoreTunnelView::fresh(tunnel_entry(id, iface, kernel, available))
}

fn error_tunnel(id: &str, iface: &str, kernel: &str, reason: &str) -> CoreTunnelView {
    let mut t = tunnel_entry(id, iface, kernel, true);
    t.status = "error".to_owned();
    CoreTunnelView {
        tunnel: t,
        stale: false,
        error_reason: Some(reason.to_owned()),
    }
}

fn iface_entry(id: &str, kernel: &str, link_up: bool, addr: &str) -> CoreInterfaceSnapshot {
    CoreInterfaceSnapshot {
        id: id.to_owned(),
        kind: "OpkgTun".to_owned(),
        description: String::new(),
        state: if link_up { "up" } else { "down" }.to_owned(),
        link_up,
        conf: if link_up { "running" } else { "disabled" }.to_owned(),
        address: addr.to_owned(),
        kernel: Some(kernel.to_owned()),
    }
}

struct FixedEntropy([u8; 16]);

impl EntropySource for FixedEntropy {
    fn next_secret_bytes(&mut self) -> Result<[u8; 16], String> {
        Ok(self.0)
    }
}

/// Управляемая офлайн-реализация [`TelegramRuntimeActions`], записывающая фактические
/// параметры, переданные в `apply_mtg`, `apply_tproxy`, `start_mux` и `persist_config`.
#[derive(Default)]
struct RecordingRuntime {
    calls: Vec<String>,
    state: RuntimeRunningState,
    artifacts: BTreeMap<String, String>,
    persisted_config: Option<TelegramConfig>,
    applied_mtg_upstreams: Vec<Vec<UpstreamSpec>>,
    egress_failures: BTreeMap<String, String>,
    apply_mtg_err: Option<String>,
}

impl RecordingRuntime {
    fn with_persisted(cfg: TelegramConfig) -> Self {
        Self {
            persisted_config: Some(cfg),
            ..Self::default()
        }
    }

    fn last_mtg_devices(&self) -> Vec<String> {
        self.applied_mtg_upstreams
            .last()
            .map(|list| list.iter().map(|u| u.device.clone()).collect())
            .unwrap_or_default()
    }
}

impl TelegramRuntimeActions for RecordingRuntime {
    fn capture_running_state(&self) -> RuntimeRunningState {
        self.state
    }

    fn check_egress_device(&mut self, device: &str) -> Result<(), String> {
        self.calls.push(format!("egress.check:{device}"));
        if let Some(err) = self.egress_failures.get(device) {
            return Err(err.clone());
        }
        Ok(())
    }

    fn apply_web_artifacts(&mut self, artifacts: &StagedWebArtifacts) -> Result<(), String> {
        self.calls.push("artifacts.apply".to_owned());
        for ep in &artifacts.endpoints {
            self.artifacts
                .insert(ep.config_file_name.clone(), ep.config_json.clone());
            self.artifacts
                .insert(ep.profiles_file_name.clone(), ep.profiles_json.clone());
        }
        for obsolete in &artifacts.obsolete_file_names {
            self.artifacts.remove(obsolete);
        }
        Ok(())
    }

    fn restore_web_artifacts(&mut self, previous: &StagedWebArtifacts) -> Result<(), String> {
        self.calls.push("artifacts.restore".to_owned());
        self.artifacts.clear();
        for ep in &previous.endpoints {
            self.artifacts
                .insert(ep.config_file_name.clone(), ep.config_json.clone());
            self.artifacts
                .insert(ep.profiles_file_name.clone(), ep.profiles_json.clone());
        }
        Ok(())
    }

    fn clear_web_artifacts(&mut self) -> Result<(), String> {
        self.calls.push("artifacts.clear".to_owned());
        self.artifacts.clear();
        Ok(())
    }

    fn apply_mtg(
        &mut self,
        cfg: &TelegramConfig,
        rendered: &RenderedMtProtoConfig,
    ) -> Result<(), String> {
        let devs: Vec<&str> = rendered
            .enabled_upstreams
            .iter()
            .map(|u| {
                if u.device.is_empty() {
                    "<direct>"
                } else {
                    u.device.as_str()
                }
            })
            .collect();
        self.calls.push(format!(
            "mtg.apply:{}:{}",
            cfg.effective_direct_port(),
            devs.join(",")
        ));
        if let Some(err) = &self.apply_mtg_err {
            return Err(err.clone());
        }
        self.applied_mtg_upstreams
            .push(rendered.enabled_upstreams.clone());
        self.state.workers.direct_running = rendered.direct_enabled;
        self.state.workers.raw_running = rendered.raw_enabled;
        Ok(())
    }

    fn stop_mtg(&mut self) -> Result<(), String> {
        self.calls.push("mtg.stop".to_owned());
        self.state.workers.direct_running = false;
        self.state.workers.raw_running = false;
        Ok(())
    }

    fn apply_tproxy(
        &mut self,
        cfg: &TelegramConfig,
        _artifacts: &StagedWebArtifacts,
        restart_required: bool,
    ) -> Result<(), String> {
        self.calls
            .push(format!("tproxy.apply:restart={restart_required}"));
        self.state.workers.web_running = cfg.is_web_enabled();
        Ok(())
    }

    fn stop_tproxy(&mut self) -> Result<(), String> {
        self.calls.push("tproxy.stop".to_owned());
        self.state.workers.web_running = false;
        Ok(())
    }

    fn check_web_readiness(&self, _cfg: &TelegramConfig) -> Result<(), String> {
        Ok(())
    }

    fn start_mux(
        &mut self,
        listen_port: u16,
        _endpoints: &[WebProxyEndpoint],
        _active_secrets: &[MtProtoSecret],
    ) -> Result<(), String> {
        self.calls.push(format!("mux.start:{listen_port}"));
        self.state.mux_running = true;
        self.state.mux_port = Some(listen_port);
        Ok(())
    }

    fn stop_mux(&mut self) -> Result<(), String> {
        self.calls.push("mux.stop".to_owned());
        self.state.mux_running = false;
        self.state.mux_port = None;
        Ok(())
    }

    fn persist_config(&mut self, cfg: &TelegramConfig) -> Result<(), String> {
        self.calls.push("config.persist".to_owned());
        self.persisted_config = Some(cfg.clone());
        Ok(())
    }

    fn load_last_good_config(&self) -> Result<TelegramConfig, String> {
        self.persisted_config
            .clone()
            .ok_or_else(|| "конфигурация не найдена".to_owned())
    }
}

/// Управляемый семантический мост ядра с отдельными очередями `GET /tunnels` и
/// `GET /ndms/interfaces`, сменой `instance_id` и раздельной записью `sync` vs `revoke`.
struct RecordingCore {
    connection_instance: Option<String>,
    /// Если задано, `list_tunnels()` переключит `connection_instance` на это значение сразу после
    /// первого GET (имитация переподключения ядра между двумя неатомарными GET-запросами).
    switch_instance_after_tunnels: Option<Option<String>>,
    tunnels_replies: VecDeque<Result<Vec<CoreTunnelView>, String>>,
    ifaces_replies: VecDeque<Result<Vec<CoreInterfaceSnapshot>, String>>,
    tunnels_fetch_count: usize,
    ifaces_fetch_count: usize,
    ingress_routes: Vec<IngressRouteClaim>,
    ingress_sync_calls: Vec<Vec<IngressRouteClaim>>,
    ingress_revoke_calls: Vec<ExplicitIngressRevokeReason>,
    next_ingress_err: Option<CoreIngressError>,
    invalidations: Vec<CoreResourceInvalidation>,
    blocked_reports: Vec<CoreDependency>,
    owned_iface_reports: Vec<Vec<String>>,
}

impl RecordingCore {
    fn connected(instance_id: &str) -> Self {
        Self {
            connection_instance: Some(instance_id.to_owned()),
            switch_instance_after_tunnels: None,
            tunnels_replies: VecDeque::new(),
            ifaces_replies: VecDeque::new(),
            tunnels_fetch_count: 0,
            ifaces_fetch_count: 0,
            ingress_routes: Vec::new(),
            ingress_sync_calls: Vec::new(),
            ingress_revoke_calls: Vec::new(),
            next_ingress_err: None,
            invalidations: Vec::new(),
            blocked_reports: Vec::new(),
            owned_iface_reports: Vec::new(),
        }
    }

    fn push_reads(
        &mut self,
        tunnels: Vec<CoreTunnelView>,
        interfaces: Vec<CoreInterfaceSnapshot>,
    ) {
        self.tunnels_replies.push_back(Ok(tunnels));
        self.ifaces_replies.push_back(Ok(interfaces));
    }

    fn push_tunnels_err(&mut self, err: impl Into<String>) {
        self.tunnels_replies.push_back(Err(err.into()));
    }

    fn push_ifaces_err(&mut self, tunnels: Vec<CoreTunnelView>, err: impl Into<String>) {
        self.tunnels_replies.push_back(Ok(tunnels));
        self.ifaces_replies.push_back(Err(err.into()));
    }
}

impl TelegramCoreBridge for RecordingCore {
    fn active_connection_instance(&self) -> Option<&str> {
        self.connection_instance.as_deref()
    }

    fn list_tunnels(&mut self) -> Result<Vec<CoreTunnelView>, String> {
        self.tunnels_fetch_count += 1;
        let res = self
            .tunnels_replies
            .pop_front()
            .unwrap_or_else(|| Err("нет ответа GET /tunnels".to_owned()));
        if let Some(next_inst) = self.switch_instance_after_tunnels.take() {
            self.connection_instance = next_inst;
        }
        res
    }

    fn list_interfaces(&mut self) -> Result<Vec<CoreInterfaceSnapshot>, String> {
        self.ifaces_fetch_count += 1;
        self.ifaces_replies
            .pop_front()
            .unwrap_or_else(|| Err("нет ответа GET /ndms/interfaces".to_owned()))
    }

    fn sync_ingress_routes(&mut self, routes: &[IngressRouteClaim]) -> Result<(), CoreIngressError> {
        self.ingress_sync_calls.push(routes.to_vec());
        if let Some(err) = self.next_ingress_err.take() {
            return Err(err);
        }
        self.ingress_routes = routes.to_vec();
        Ok(())
    }

    fn revoke_ingress_routes(
        &mut self,
        reason: ExplicitIngressRevokeReason,
    ) -> Result<(), CoreIngressError> {
        self.ingress_revoke_calls.push(reason);
        if let Some(err) = self.next_ingress_err.take() {
            return Err(err);
        }
        self.ingress_routes.clear();
        Ok(())
    }

    fn publish_invalidation(&mut self, event: CoreResourceInvalidation) {
        self.invalidations.push(event);
    }

    fn report_blocked(&mut self, dep: &CoreDependency) {
        self.blocked_reports.push(dep.clone());
    }

    fn report_owned_interfaces(&mut self, owned_interfaces: &[String]) {
        self.owned_iface_reports.push(owned_interfaces.to_vec());
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        #[cfg(unix)]
        let base =
            fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        #[cfg(not(unix))]
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = base.join(format!("awgm-tg-ev-{tag}-{pid}-{ts}-{n}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("не удалось создать временный каталог {}: {err}", dir.display()),
            }
        }
        panic!("не удалось подобрать уникальный временный каталог");
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Детерминированная модель таблиц `iptables` и прямого запуска netfilter-хука для
/// проверки фактических побочных эффектов реального [`WanFirewallManager`].
struct SimulatedIptablesState {
    ndm_input_rules: String,
    ndm_ip_public_rules: Vec<String>,
    input_rules: Vec<String>,
    hook_execs: usize,
}

impl SimulatedIptablesState {
    fn with_wan_ifaces(ifaces: &[&str]) -> Self {
        let mut ndm_input = String::from("-N _NDM_INPUT\n");
        for ifc in ifaces {
            ndm_input.push_str(&format!(
                "-A _NDM_INPUT -i {ifc} -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC\n"
            ));
        }
        Self {
            ndm_input_rules: ndm_input,
            ndm_ip_public_rules: vec![
                "-A _NDM_IP_PUBLIC -i eth3 -p tcp -m tcp --dport 443 -m comment --comment AWGM_FOREIGN_RULE -j ACCEPT"
                    .to_owned(),
            ],
            input_rules: Vec::new(),
            hook_execs: 0,
        }
    }

    fn has_owned_rule(&self, iface: &str, port: u16) -> bool {
        let needle = format!(
            "-A _NDM_IP_PUBLIC -i {iface} -p tcp -m tcp --dport {port} -m comment --comment {DIRECT_WAN_RULE_LABEL} -j ACCEPT"
        );
        self.ndm_ip_public_rules.iter().any(|r| r == &needle)
    }

    fn has_any_owned_rule(&self) -> bool {
        self.ndm_ip_public_rules
            .iter()
            .chain(self.input_rules.iter())
            .any(|r| r.contains(DIRECT_WAN_RULE_LABEL))
    }

    fn has_foreign_rule(&self) -> bool {
        self.ndm_ip_public_rules
            .iter()
            .any(|r| r.contains("AWGM_FOREIGN_RULE"))
    }
}

struct SimulatedWanRunner {
    state: Rc<RefCell<SimulatedIptablesState>>,
}

impl SimulatedWanRunner {
    fn new(state: Rc<RefCell<SimulatedIptablesState>>) -> Self {
        Self { state }
    }
}

impl WanCommandRunner for SimulatedWanRunner {
    fn run(&self, cmd: &DirectCommand) -> Result<CommandOutput, String> {
        let mut st = self.state.borrow_mut();

        if cmd.program == Path::new("/bin/sh") {
            st.hook_execs += 1;
            let hook_path = cmd.args.first().expect("путь к хуку");
            let content = fs::read_to_string(hook_path).expect("хук обязан существовать на диске");
            assert!(is_owned_direct_wan_hook_content(&content));
            assert!(
                cmd.env_overrides
                    .iter()
                    .any(|(k, v)| k == DIRECT_WAN_SYNC_ENV && v == "1")
            );

            let port: u16 = content
                .lines()
                .find_map(|l| l.strip_prefix("PORT=\"")?.strip_suffix('"'))
                .and_then(|s| s.parse().ok())
                .expect("порт в тексте хука");

            let wan_ifaces = parse_public_wan_ifaces(&st.ndm_input_rules);
            if wan_ifaces.is_empty() {
                return Ok(CommandOutput {
                    success: false,
                    exit_code: Some(1),
                    stdout: format!(
                        "нет активного WAN-интерфейса: порт tcp/{port} открывать не на чем\n"
                    ),
                    stderr: String::new(),
                });
            }
            for ifc in wan_ifaces {
                let rule = format!(
                    "-A _NDM_IP_PUBLIC -i {ifc} -p tcp -m tcp --dport {port} -m comment --comment {DIRECT_WAN_RULE_LABEL} -j ACCEPT"
                );
                if !st.ndm_ip_public_rules.contains(&rule) {
                    st.ndm_ip_public_rules.insert(0, rule);
                }
            }
            return Ok(CommandOutput {
                success: true,
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            });
        }

        let effective: Vec<&str> = match cmd.args.as_slice() {
            [w, n, rest @ ..] if w == "-w" && n == "5" => {
                rest.iter().map(String::as_str).collect()
            }
            [w, rest @ ..] if w == "-w" => rest.iter().map(String::as_str).collect(),
            rest => rest.iter().map(String::as_str).collect(),
        };

        match effective.as_slice() {
            ["-S", "_NDM_INPUT"] => Ok(CommandOutput {
                success: true,
                exit_code: Some(0),
                stdout: st.ndm_input_rules.clone(),
                stderr: String::new(),
            }),
            ["-S", "_NDM_IP_PUBLIC"] => Ok(CommandOutput {
                success: true,
                exit_code: Some(0),
                stdout: format!("-N _NDM_IP_PUBLIC\n{}\n", st.ndm_ip_public_rules.join("\n")),
                stderr: String::new(),
            }),
            ["-S", "INPUT"] => Ok(CommandOutput {
                success: true,
                exit_code: Some(0),
                stdout: format!("-P INPUT DROP\n{}\n", st.input_rules.join("\n")),
                stderr: String::new(),
            }),
            ["-D", chain, rest @ ..] => {
                let target = format!("-A {chain} {}", rest.join(" "));
                let rules = if *chain == "_NDM_IP_PUBLIC" {
                    &mut st.ndm_ip_public_rules
                } else {
                    &mut st.input_rules
                };
                if let Some(pos) = rules.iter().position(|r| r == &target) {
                    rules.remove(pos);
                }
                Ok(CommandOutput {
                    success: true,
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
            other => Err(format!("неожиданная команда iptables: {other:?}")),
        }
    }
}

fn isolated_wan_manager(
    tmp: &TempDir,
    ipt_state: Rc<RefCell<SimulatedIptablesState>>,
) -> WanFirewallManager<SimulatedWanRunner> {
    let nf_dir = tmp.path().join("netfilter.d");
    fs::create_dir_all(&nf_dir).unwrap();
    let layout = WanFirewallLayout::isolated(
        nf_dir,
        DEFAULT_DIRECT_WAN_HOOK_NAME,
        tmp.path().join("iptables"),
    )
    .unwrap();
    WanFirewallManager::new(layout, SimulatedWanRunner::new(ipt_state), PortPolicy::default())
}

// B34, B37, B42, B44, B85, B106: стартовая сходимость через отдельные GET /tunnels и
// GET /ndms/interfaces, подтверждение instance_id, отклонение stale-туннеля и блокировка без отката на WAN.
#[test]
fn b34_b37_b42_b44_b85_b106_startup_separate_reads_instance_confirm_and_no_wan_fallback() {
    let tmp = TempDir::new("startup");
    let ipt_state = Rc::new(RefCell::new(SimulatedIptablesState::with_wan_ifaces(&["eth3"])));
    let mut firewall = isolated_wan_manager(&tmp, Rc::clone(&ipt_state));
    let hook_path = firewall.layout().hook_path();

    let cfg = dual_tunnel_config("t-work", "tg.example.com");
    let mut runtime = RecordingRuntime::with_persisted(cfg);
    let mut core = RecordingCore::connected("core-inst-1");
    let mut orch = TelegramOrchestrator::new(
        TelegramConfig::default(),
        OrchestratorOptions::new(dummy_secret()),
    );

    // 1. Неподтверждённый instance_id на старте: нет запуска, нет экспозиции WAN и нет отзыва публикаций ядра.
    core.connection_instance = None;
    let err = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap_err();
    assert!(matches!(
        err,
        CoreEventError::StaleFetch { reason } if *reason == StaleFetchReason::UnconfirmedConnectionInstance
    ));
    assert_eq!(core.owned_iface_reports, vec![Vec::<String>::new()]);
    assert!(!runtime.state.any_running());
    assert!(!hook_path.exists());
    assert!(core.ingress_revoke_calls.is_empty());

    // 2. Сбой второго неатомарного GET (`/ndms/interfaces`): нет запуска и нет экспозиции.
    core.connection_instance = Some("core-inst-1".to_owned());
    core.push_ifaces_err(
        vec![fresh_tunnel("t-work", "OpkgTun3", "opkgtun3", true)],
        "ndms interfaces unavailable",
    );
    let err = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap_err();
    assert!(matches!(err, CoreEventError::FetchUnavailable { .. }));
    assert!(!runtime.state.any_running());
    assert!(!hook_path.exists());
    assert!(core.ingress_routes.is_empty());
    assert!(core.ingress_revoke_calls.is_empty());

    // 3. Запись туннеля помечена ядром `stale = true` (`MODULES.md §1`): отказ без экспозиции.
    let mut stale_t = fresh_tunnel("t-work", "OpkgTun3", "opkgtun3", true);
    stale_t.stale = true;
    core.push_reads(
        vec![stale_t],
        vec![iface_entry("OpkgTun3", "opkgtun3", true, "10.8.0.3")],
    );
    let err = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap_err();
    assert!(matches!(
        err,
        CoreEventError::StaleFetch { reason }
            if *reason == StaleFetchReason::TunnelMarkedStale { tunnel_id: "t-work".to_owned() }
    ));
    assert!(!runtime.state.any_running());
    assert!(!hook_path.exists());
    assert!(core.ingress_revoke_calls.is_empty());

    // 4. Свежие чтения без настроенного туннеля: Blocked (`POST /blocked`), без отката на прямой WAN
    //    и без явного отзыва публикаций ядра.
    core.push_reads(
        Vec::new(),
        vec![iface_entry("PPPoE0", "ppp0", true, "203.0.113.10")],
    );
    let blocked_rep = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(
        blocked_rep.outcome,
        CoreStartOutcome::Blocked {
            dependency: Some(CoreDependency::Tunnel { ref id }),
            ..
        } if id == "t-work"
    ));
    assert!(orch.is_suspended_for_egress());
    assert_eq!(orch.last_upstream_status(), UpstreamHealthStatus::InterfaceDown);
    assert!(runtime.applied_mtg_upstreams.is_empty());
    assert!(!hook_path.exists());
    assert!(core.ingress_revoke_calls.is_empty());
    assert_eq!(
        core.blocked_reports,
        vec![CoreDependency::Tunnel {
            id: "t-work".to_owned()
        }]
    );

    // 5. Свежие раздельные чтения с поднятым `t-work -> opkgtun3`: строгий порядок B42,
    //    локальное поколение запроса выросло, маршрут зарегистрирован, собственный WAN-хук открыт.
    runtime.calls.clear();
    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun3", "opkgtun3", true)],
        vec![iface_entry("OpkgTun3", "opkgtun3", true, "10.8.0.3")],
    );
    let start_rep = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(start_rep.outcome, CoreStartOutcome::Started);
    assert!(start_rep.local_fetch_generation.is_some());
    assert_eq!(
        start_rep.local_fetch_generation,
        Some(orch.last_applied_fetch_generation())
    );
    assert_eq!(runtime.last_mtg_devices(), vec!["opkgtun3"]);
    assert_eq!(orch.active_config_copy().upstream_device, "t-work");

    let mtg_pos = runtime
        .calls
        .iter()
        .position(|c| c.starts_with("mtg.apply:"))
        .unwrap();
    let tproxy_pos = runtime
        .calls
        .iter()
        .position(|c| c.starts_with("tproxy.apply:"))
        .unwrap();
    let mux_pos = runtime
        .calls
        .iter()
        .position(|c| c.starts_with("mux.start:"))
        .unwrap();
    assert!(mtg_pos < tproxy_pos && tproxy_pos < mux_pos);

    assert_eq!(core.ingress_routes.len(), 1);
    assert_eq!(core.ingress_routes[0].host, "tg.example.com");
    assert_eq!(core.ingress_sync_calls.len(), 1);
    assert!(runtime.artifacts.contains_key("config.json"));
    assert!(
        core.invalidations
            .iter()
            .any(|inv| inv.resource == TelegramResourceKey::Status
                && inv.reason == "start_converged")
    );
    assert!(hook_path.exists());
    assert!(ipt_state.borrow().has_owned_rule("eth3", DEFAULT_DIRECT_PORT));
    assert!(ipt_state.borrow().has_foreign_rule());
}

// Инвалидация устаревших чтений при переподключении (`connected`), смене `instance_id` между
// неатомарными GET и всех видах конфликтующей/дублирующейся связки туннель ↔ интерфейс.
#[test]
fn b37_b106_b110_reconnect_invalidates_old_fetches_and_rejects_conflicting_linkage() {
    let tmp = TempDir::new("stale-and-linkage");
    let ipt_state = Rc::new(RefCell::new(SimulatedIptablesState::with_wan_ifaces(&["eth3"])));
    let mut firewall = isolated_wan_manager(&tmp, Rc::clone(&ipt_state));
    let hook_path = firewall.layout().hook_path();

    let cfg = dual_tunnel_config("t-work", "tg.example.com");
    let mut runtime = RecordingRuntime::with_persisted(cfg);
    let mut core = RecordingCore::connected("core-inst-1");
    let mut orch = TelegramOrchestrator::new(
        TelegramConfig::default(),
        OrchestratorOptions::new(dummy_secret()),
    );

    // Старт на `opkgtun3`.
    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun3", "opkgtun3", true)],
        vec![iface_entry("OpkgTun3", "opkgtun3", true, "10.8.0.3")],
    );
    let start = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(start.outcome, CoreStartOutcome::Started);
    assert_eq!(runtime.last_mtg_devices(), vec!["opkgtun3"]);

    // 1. Старый незавершённый снимок, начатый ДО переподключения `connected` (даже с тем же
    //    `instance_id`, после обрыва и немедленного переподключения потока событий!):
    //    `connected` увеличивает локальную эпоху подключения и инвалидирует старый маркер.
    let pre_reconnect_token = orch.begin_core_fetch(core.active_connection_instance());
    let old_fetched = FetchedCoreState {
        token: pre_reconnect_token,
        tunnels: vec![fresh_tunnel("t-work", "OpkgTun9", "opkgtun9", true)],
        interfaces: vec![iface_entry("OpkgTun9", "opkgtun9", true, "10.8.0.9")],
        observed_instance_after: Some("core-inst-1".to_owned()),
    };

    // Происходит переподключение `connected` (тот же `core-inst-1`, новая эпоха подключения!).
    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun4", "opkgtun4", true)],
        vec![iface_entry("OpkgTun4", "opkgtun4", true, "10.8.0.4")],
    );
    let conn_rep = orch
        .handle_core_event(
            &CoreEvent::Connected {
                core_version: "3.0.0".to_owned(),
                instance_id: "core-inst-1".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(conn_rep.outcome, CoreEventOutcome::Reconciled { egress_rebound: true, .. }));
    assert_eq!(runtime.last_mtg_devices(), vec!["opkgtun4"]);

    // Позднее прибытие `old_fetched` от прежней эпохи подключения обязано быть отклонено!
    let mtg_calls_before = runtime.applied_mtg_upstreams.len();
    let rejected_old = orch
        .apply_fetched_for_core_event(
            &CoreEvent::TunnelChanged {
                id: "t-work".to_owned(),
            },
            old_fetched,
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(
        rejected_old.outcome,
        CoreEventOutcome::PreservedLastGoodOnStaleFetch { reason }
            if matches!(
                *reason,
                StaleFetchReason::SupersededRequestGeneration { .. }
                    | StaleFetchReason::StaleConnectionEpoch { .. }
            )
    ));
    assert_eq!(runtime.applied_mtg_upstreams.len(), mtg_calls_before);
    assert_eq!(runtime.last_mtg_devices(), vec!["opkgtun4"]);

    // 2. Смена `instance_id` ПРЯМО МЕЖДУ двумя неатомарными GET (`GET /tunnels` и `GET /ndms/interfaces`):
    //    чтение отбрасывается без вызова `GET /ndms/interfaces` и без мутации last-good/WAN.
    let ifaces_count_before = core.ifaces_fetch_count;
    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun8", "opkgtun8", true)],
        vec![iface_entry("OpkgTun8", "opkgtun8", true, "10.8.0.8")],
    );
    core.switch_instance_after_tunnels = Some(Some("core-inst-2".to_owned()));
    let mid_switch = orch
        .handle_core_event(
            &CoreEvent::TunnelChanged {
                id: "t-work".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(
        mid_switch.outcome,
        CoreEventOutcome::PreservedLastGoodOnStaleFetch { reason }
            if matches!(*reason, StaleFetchReason::ConnectionInstanceMismatch { .. })
    ));
    assert_eq!(core.ifaces_fetch_count, ifaces_count_before);
    assert_eq!(runtime.last_mtg_devices(), vec!["opkgtun4"]);
    assert!(hook_path.exists());
    // Очистим неиспользованный ответ из очереди после досрочного обрыва и восстановим instance.
    core.ifaces_replies.clear();
    core.connection_instance = Some("core-inst-1".to_owned());

    // 3. Разорванное неатомарное чтение: противоречивая связка `tunnels` vs `interfaces`
    //    (`OpkgTun4` указывает `opkgtun4` в `GET /tunnels`, но `opkgtun5` в `GET /ndms/interfaces`).
    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun4", "opkgtun4", true)],
        vec![iface_entry("OpkgTun4", "opkgtun5", true, "10.8.0.5")],
    );
    let mismatch_rep = orch
        .handle_core_event(
            &CoreEvent::TunnelChanged {
                id: "t-work".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(
        mismatch_rep.outcome,
        CoreEventOutcome::PreservedLastGoodOnStaleFetch { reason }
            if matches!(*reason, StaleFetchReason::ConflictingTunnelInterfaceLinkage { .. })
    ));
    assert_eq!(runtime.last_mtg_devices(), vec!["opkgtun4"]);

    // 4. Дублирующаяся связка туннелей: два разных туннеля претендуют на один `opkgtun6`.
    core.push_reads(
        vec![
            fresh_tunnel("t-work", "OpkgTun6", "opkgtun6", true),
            fresh_tunnel("t-other", "OpkgTun7", "opkgtun6", true),
        ],
        vec![iface_entry("OpkgTun6", "opkgtun6", true, "10.8.0.6")],
    );
    let dup_tun = orch
        .handle_core_event(
            &CoreEvent::TunnelChanged {
                id: "t-work".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(
        dup_tun.outcome,
        CoreEventOutcome::PreservedLastGoodOnStaleFetch { reason }
            if matches!(*reason, StaleFetchReason::ConflictingDuplicateTunnelLinkage { .. })
    ));

    // 5. Дублирующееся имя ядра в `GET /ndms/interfaces` (`OpkgTun6` и `OpkgTun7` оба -> `opkgtun6`).
    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun6", "opkgtun6", true)],
        vec![
            iface_entry("OpkgTun6", "opkgtun6", true, "10.8.0.6"),
            iface_entry("OpkgTun7", "opkgtun6", true, "10.8.0.7"),
        ],
    );
    let dup_kern = orch
        .handle_core_event(
            &CoreEvent::IfaceChanged {
                id: "OpkgTun6".to_owned(),
                hook: IfaceHookKind::LayerChanged,
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(
        dup_kern.outcome,
        CoreEventOutcome::PreservedLastGoodOnStaleFetch { reason }
            if matches!(*reason, StaleFetchReason::DuplicateKernelInterface { .. })
    ));

    // 6. Прямая проверка `validate_tunnel_interface_linkage` на дублирующиеся `tunnel.id` и `iface.id`.
    assert!(matches!(
        validate_tunnel_interface_linkage(
            &[
                fresh_tunnel("t-dup", "OpkgTun1", "opkgtun1", true),
                fresh_tunnel("t-dup", "OpkgTun2", "opkgtun2", true),
            ],
            &[]
        ),
        Err(StaleFetchReason::DuplicateTunnelId { .. })
    ));
    assert!(matches!(
        validate_tunnel_interface_linkage(
            &[],
            &[
                iface_entry("OpkgTun1", "opkgtun1", true, "10.0.0.1"),
                iface_entry("OpkgTun1", "opkgtun2", true, "10.0.0.2"),
            ]
        ),
        Err(StaleFetchReason::DuplicateInterfaceId { .. })
    ));
}

// B36, B37, B44, B48, B51, B108, B110: перепривязка по `tunnel.changed`, отклонение устаревшего
// чтения после `tunnel.deleted`, приостановка без отката на прямой WAN и без отзыва публикаций
// ядра, затем автоматическое восстановление и реакция на `state = "error"` туннеля (общий PingCheck).
#[test]
fn b36_b37_b44_b48_b51_b108_b110_tunnel_lifecycle_core_error_state_and_recovery() {
    let tmp = TempDir::new("tunnel-lifecycle");
    let ipt_state = Rc::new(RefCell::new(SimulatedIptablesState::with_wan_ifaces(&["eth3"])));
    let mut firewall = isolated_wan_manager(&tmp, Rc::clone(&ipt_state));
    let hook_path = firewall.layout().hook_path();

    let sec = secret_a();
    let cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        public_hostname: "tg.example.com".to_owned(),
        direct_host: "203.0.113.10".to_owned(),
        direct_port: DEFAULT_DIRECT_PORT,
        secret: Some(sec.clone()),
        endpoints: vec![sample_endpoint("primary", "tg.example.com")],
        users: vec![sample_user("u1", sec)],
        upstreams: vec![
            UpstreamSpec {
                id: "up-1".to_owned(),
                kind: UpstreamKind::Direct,
                device: "t-primary".to_owned(),
                address: String::new(),
                username: String::new(),
                password: None,
                weight: 5,
                enabled: true,
            },
            UpstreamSpec {
                id: "up-2".to_owned(),
                kind: UpstreamKind::Direct,
                device: "t-backup".to_owned(),
                address: String::new(),
                username: String::new(),
                password: None,
                weight: 1,
                enabled: true,
            },
        ],
        ..TelegramConfig::default()
    };

    let mut runtime = RecordingRuntime::with_persisted(cfg);
    let mut core = RecordingCore::connected("core-inst-1");
    let mut orch = TelegramOrchestrator::new(
        TelegramConfig::default(),
        OrchestratorOptions::new(dummy_secret()),
    );

    // Старт с двумя здоровыми туннелями.
    core.push_reads(
        vec![
            fresh_tunnel("t-primary", "Wireguard1", "nwg1", true),
            fresh_tunnel("t-backup", "Wireguard2", "nwg2", true),
        ],
        vec![
            iface_entry("Wireguard1", "nwg1", true, "10.1.0.2"),
            iface_entry("Wireguard2", "nwg2", true, "10.2.0.2"),
        ],
    );
    let start = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(start.outcome, CoreStartOutcome::Started);
    assert_eq!(runtime.last_mtg_devices(), vec!["nwg1", "nwg2"]);

    // 1. Ядро перевело `t-primary` в `state = "error"` (`reason = "pingcheck timeout"`):
    //    переключаемся на настроенный `t-backup` без отдельного запроса PingCheck и без WAN fallback.
    core.push_reads(
        vec![
            error_tunnel("t-primary", "Wireguard1", "nwg1", "pingcheck timeout"),
            fresh_tunnel("t-backup", "Wireguard2", "nwg2", true),
        ],
        vec![
            iface_entry("Wireguard1", "nwg1", true, "10.1.0.2"),
            iface_entry("Wireguard2", "nwg2", true, "10.2.0.2"),
        ],
    );
    let degraded = orch
        .handle_core_event(
            &CoreEvent::TunnelChanged {
                id: "t-primary".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(degraded.upstream_status, UpstreamHealthStatus::Degraded);
    assert_eq!(runtime.last_mtg_devices(), vec!["nwg2"]);

    // 2. `tunnel.deleted` для `t-backup` с устаревшим чтением, где `t-backup` всё ещё в списке:
    //    отклонено как stale, last-good сохранён.
    core.push_reads(
        vec![
            error_tunnel("t-primary", "Wireguard1", "nwg1", "pingcheck timeout"),
            fresh_tunnel("t-backup", "Wireguard2", "nwg2", true),
        ],
        vec![
            iface_entry("Wireguard1", "nwg1", true, "10.1.0.2"),
            iface_entry("Wireguard2", "nwg2", true, "10.2.0.2"),
        ],
    );
    let stale_del = orch
        .handle_core_event(
            &CoreEvent::TunnelDeleted {
                id: "t-backup".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(
        stale_del.outcome,
        CoreEventOutcome::PreservedLastGoodOnStaleFetch { reason }
            if *reason == StaleFetchReason::DeletedTunnelStillPresent { tunnel_id: "t-backup".to_owned() }
    ));

    // 3. Свежее `tunnel.deleted` — оба туннеля отсутствуют:
    //    нет отката на WAN, исполнители остановлены, собственный WAN-хук/правило сняты
    //    (чужое правило цело!), но публикации в ядре СОХРАНЕНЫ (ни одного вызова `revoke_ingress_routes`).
    let mtg_calls_before = runtime.applied_mtg_upstreams.len();
    core.push_reads(
        Vec::new(),
        vec![iface_entry("PPPoE0", "ppp0", true, "203.0.113.10")],
    );
    let suspended = orch
        .handle_core_event(
            &CoreEvent::TunnelDeleted {
                id: "t-backup".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(matches!(
        suspended.outcome,
        CoreEventOutcome::SuspendedForUnavailableEgress { .. }
    ));
    assert_eq!(runtime.applied_mtg_upstreams.len(), mtg_calls_before);
    assert!(!runtime.state.any_running());
    assert!(!hook_path.exists());
    assert!(!ipt_state.borrow().has_any_owned_rule());
    assert!(ipt_state.borrow().has_foreign_rule());
    assert!(core.ingress_revoke_calls.is_empty());
    assert_eq!(core.ingress_routes.len(), 1);
    assert!(orch.active_config_copy().enabled);

    // 4. Восстановление по свежему `tunnel.changed` с переиндексированным `nwg7`.
    core.push_reads(
        vec![fresh_tunnel("t-primary", "Wireguard7", "nwg7", true)],
        vec![iface_entry("Wireguard7", "nwg7", true, "10.7.0.2")],
    );
    let recovered = orch
        .handle_core_event(
            &CoreEvent::TunnelChanged {
                id: "t-primary".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(
        recovered.outcome,
        CoreEventOutcome::RecoveredFromEgressSuspension
    );
    assert_eq!(recovered.upstream_status, UpstreamHealthStatus::Degraded);
    assert_eq!(runtime.last_mtg_devices(), vec!["nwg7"]);
    assert!(hook_path.exists());
    assert!(ipt_state.borrow().has_owned_rule("eth3", DEFAULT_DIRECT_PORT));
}

// B44, B46, B51, B93, B108, B109, B110: сохранение публикаций ядра при мягкой остановке (SIGTERM)
// и сбоях в отличие от явного отзыва при отключении веб-прокси, сбросе и удалении модуля.
#[test]
fn b44_b51_b93_b108_b109_preserve_core_publications_on_stop_and_distinguish_explicit_revoke() {
    let tmp = TempDir::new("preserve-vs-revoke");
    let ipt_state = Rc::new(RefCell::new(SimulatedIptablesState::with_wan_ifaces(&[])));
    let mut firewall = isolated_wan_manager(&tmp, Rc::clone(&ipt_state));
    let hook_path = firewall.layout().hook_path();

    let cfg = dual_tunnel_config("direct", "tg.example.com");
    let mut runtime = RecordingRuntime::with_persisted(cfg.clone());
    let mut core = RecordingCore::connected("core-inst-1");
    let mut orch = TelegramOrchestrator::new(
        TelegramConfig::default(),
        OrchestratorOptions::new(dummy_secret()),
    );

    // 1. Старт до поднятия WAN: маршрут зарегистрирован, `direct_wan_error` заполнен (`B51`).
    core.push_reads(Vec::new(), vec![iface_entry("PPPoE0", "ppp0", false, "")]);
    let start = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(start.outcome, CoreStartOutcome::Started);
    assert!(start.direct_wan_error.is_some());
    assert_eq!(core.ingress_routes.len(), 1);
    assert!(core.ingress_revoke_calls.is_empty());

    // 2. Событие `iface.changed(ifipchanged)` после появления `ppp0`: WAN открывается без таймеров.
    ipt_state.borrow_mut().ndm_input_rules =
        "-N _NDM_INPUT\n-A _NDM_INPUT -i ppp0 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC\n"
            .to_owned();
    core.push_reads(
        Vec::new(),
        vec![iface_entry("PPPoE0", "ppp0", true, "203.0.113.10")],
    );
    let wan_ok = orch
        .handle_core_event(
            &CoreEvent::IfaceChanged {
                id: "PPPoE0".to_owned(),
                hook: IfaceHookKind::IpChanged,
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(wan_ok.direct_wan_error.is_none());
    assert!(hook_path.exists());
    assert!(ipt_state.borrow().has_owned_rule("ppp0", DEFAULT_DIRECT_PORT));

    // 3. Мягкая остановка (`SIGTERM`, `B108`): исполнители остановлены, но публикации ядра и WAN-хук
    //    СОХРАНЕНЫ (ни одного вызова `revoke_ingress_routes` и без лишних вызовов `sync_ingress_routes`).
    let syncs_before_shutdown = core.ingress_sync_calls.len();
    orch.shutdown_runtime(&mut runtime).unwrap();
    assert!(!runtime.state.any_running());
    assert!(hook_path.exists());
    assert_eq!(core.ingress_sync_calls.len(), syncs_before_shutdown);
    assert!(core.ingress_revoke_calls.is_empty());
    assert_eq!(core.ingress_routes.len(), 1);

    // 4. `connected` от нового `core-inst-2` возобновляет доставку и пересинхронизирует маршрут.
    core.connection_instance = Some("core-inst-2".to_owned());
    core.push_reads(
        Vec::new(),
        vec![iface_entry("PPPoE0", "ppp0", true, "203.0.113.10")],
    );
    let resumed = orch
        .handle_core_event(
            &CoreEvent::Connected {
                core_version: "3.0.0".to_owned(),
                instance_id: "core-inst-2".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(
        resumed.outcome,
        CoreEventOutcome::RecoveredFromEgressSuspension
    );
    assert_eq!(orch.core_instance_id(), Some("core-inst-2"));
    assert_eq!(core.ingress_sync_calls.len(), syncs_before_shutdown + 1);
    assert!(core.ingress_revoke_calls.is_empty());

    // 5. Явное отключение веб-прокси (переход `Dual -> DirectFakeTls`): вызывается явный отзыв
    //    `ExplicitIngressRevokeReason::WebDisabledByConfig`.
    let mut direct_only = cfg;
    direct_only.scenario = Scenario::DirectFakeTls;
    core.push_reads(
        Vec::new(),
        vec![iface_entry("PPPoE0", "ppp0", true, "203.0.113.10")],
    );
    let direct_rep = orch
        .apply_candidate_with_core(
            "tx-direct-only",
            direct_only,
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(direct_rep.synced_ingress_routes.is_empty());
    assert_eq!(
        core.ingress_revoke_calls,
        vec![ExplicitIngressRevokeReason::WebDisabledByConfig]
    );

    // 6. Явное удаление модуля (`uninstall_with_core`, `B109`): снимает исполнителей, артефакты,
    //    WAN-хук и вызывает `ExplicitIngressRevokeReason::ModuleUninstall`.
    let uninstall_rep = orch.uninstall_with_core(&mut CoreExecutionEnv::new(
        &mut runtime,
        &mut firewall,
        &mut core,
    ));
    assert!(uninstall_rep.wan_closed);
    assert!(uninstall_rep.ingress_revoked);
    assert!(runtime.artifacts.is_empty());
    assert!(!hook_path.exists());
    assert!(!ipt_state.borrow().has_any_owned_rule());
    assert_eq!(
        core.ingress_revoke_calls,
        vec![
            ExplicitIngressRevokeReason::WebDisabledByConfig,
            ExplicitIngressRevokeReason::ModuleUninstall,
        ]
    );
}

// B12, B23, B51, B85–B89, B92, B93: откат кандидата при конфликте общего входа ядра (без отзыва
// прежних публикаций), защита `recovery_required`, восстановление и фабричный сброс (`FactoryReset`)
// с полной очисткой секретов.
#[test]
fn b12_b23_b51_b85_b89_b92_b93_ingress_conflict_recovery_reset_and_secret_redaction() {
    let tmp = TempDir::new("conflict-recovery");
    let ipt_state = Rc::new(RefCell::new(SimulatedIptablesState::with_wan_ifaces(&["eth3"])));
    let mut firewall = isolated_wan_manager(&tmp, Rc::clone(&ipt_state));
    let hook_path = firewall.layout().hook_path();

    let mut initial = dual_tunnel_config("t-work", "tg.example.com");
    initial.legacy_secret = Some(legacy_secret());
    initial.upstreams = vec![
        UpstreamSpec {
            id: "up-tun".to_owned(),
            kind: UpstreamKind::Direct,
            device: "t-work".to_owned(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight: 5,
            enabled: true,
        },
        UpstreamSpec {
            id: "up-socks".to_owned(),
            kind: UpstreamKind::Socks5,
            device: String::new(),
            address: "10.0.0.2:1080".to_owned(),
            username: "tguser".to_owned(),
            password: Some(SecretString::new(SOCKS_PASS)),
            weight: 1,
            enabled: true,
        },
    ];

    let mut runtime = RecordingRuntime::with_persisted(initial.clone());
    let mut core = RecordingCore::connected("core-inst-1");
    let mut orch = TelegramOrchestrator::new(
        TelegramConfig::default(),
        OrchestratorOptions::new(dummy_secret()),
    );

    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun3", "opkgtun3", true)],
        vec![iface_entry("OpkgTun3", "opkgtun3", true, "10.8.0.3")],
    );
    let start = orch
        .converge_on_start_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(start.outcome, CoreStartOutcome::Started);

    // 1a. Сбой чтения `GET /tunnels` при применении кандидата: секреты прежней и новой
    //     конфигураций вычищены из ошибки, active_config, WAN и публикации ядра не затронуты.
    let mut next_cfg = initial.clone();
    next_cfg.public_hostname = "taken.example.com".to_owned();
    next_cfg.endpoints = vec![sample_endpoint("primary", "taken.example.com")];
    next_cfg.direct_port = 9443;

    core.push_tunnels_err(format!("tunnels read error {SECRET_A} {SOCKS_PASS}"));
    let fetch_err = orch
        .apply_candidate_with_core(
            "tx-fetch-err",
            next_cfg.clone(),
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap_err();
    assert!(matches!(fetch_err, CoreEventError::FetchUnavailable { .. }));
    let fetch_err_text = fetch_err.to_string();
    assert!(!fetch_err_text.contains(SECRET_A));
    assert!(!fetch_err_text.contains(SOCKS_PASS));
    assert_eq!(orch.active_config_copy().direct_port, DEFAULT_DIRECT_PORT);
    assert_eq!(core.ingress_routes[0].host, "tg.example.com");

    // 1b. Конфликт регистрации в общем входе ядра: полный откат кандидата, прежняя публикация
    //     сохранена (`revoke_ingress_routes` не вызывался!), секреты вычищены из ошибки.
    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun3", "opkgtun3", true)],
        vec![iface_entry("OpkgTun3", "opkgtun3", true, "10.8.0.3")],
    );
    core.next_ingress_err = Some(CoreIngressError::Conflict {
        reason: format!(
            "host occupied; leaked {SECRET_A} {LEGACY_HEX} {DUMMY_HEX} {SOCKS_PASS} ?bridge=Tok123"
        ),
    });

    let conflict_err = orch
        .apply_candidate_with_core(
            "tx-conflict",
            next_cfg,
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap_err();
    assert!(matches!(
        conflict_err,
        CoreEventError::IngressSync {
            entered_recovery: false,
            ..
        }
    ));
    let err_text = conflict_err.to_string();
    for secret in [SECRET_A, LEGACY_HEX, DUMMY_HEX, SOCKS_PASS, "Tok123"] {
        assert!(!err_text.contains(secret), "утечка '{secret}' в ошибке: {err_text}");
    }
    assert!(core.ingress_revoke_calls.is_empty());
    assert_eq!(core.ingress_routes[0].host, "tg.example.com");
    assert_eq!(orch.active_config_copy().direct_port, DEFAULT_DIRECT_PORT);
    assert!(ipt_state.borrow().has_owned_rule("eth3", DEFAULT_DIRECT_PORT));
    assert!(!ipt_state.borrow().has_owned_rule("eth3", 9443));

    // 2. В `recovery_required` события игнорируются, а сбой чтения при восстановлении
    //    сохраняет `recovery_required`, работающих исполнителей, WAN и публикации ядра.
    let mut rec_orch = TelegramOrchestrator::new_in_recovery(
        initial.clone(),
        OrchestratorOptions::new(dummy_secret()),
        &format!("startup error with {SECRET_A}"),
    );
    assert!(!rec_orch.last_recovery_error().unwrap().contains(SECRET_A));

    let hook_execs_before = ipt_state.borrow().hook_execs;
    let ignored = rec_orch
        .handle_core_event(
            &CoreEvent::IfaceChanged {
                id: "eth3".to_owned(),
                hook: IfaceHookKind::IpChanged,
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(ignored.outcome, CoreEventOutcome::IgnoredInRecovery);
    assert_eq!(ipt_state.borrow().hook_execs, hook_execs_before);

    core.push_tunnels_err(format!("tunnels read timeout {SOCKS_PASS}"));
    let rec_err = rec_orch
        .recover_last_good_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap_err();
    assert!(matches!(rec_err, CoreEventError::FetchUnavailable { .. }));
    assert!(!rec_err.to_string().contains(SOCKS_PASS));
    assert!(rec_orch.recovery_required());
    assert!(runtime.state.any_running());
    assert!(core.ingress_revoke_calls.is_empty());

    // Успешное восстановление по свежим чтениям.
    core.push_reads(
        vec![fresh_tunnel("t-work", "OpkgTun4", "opkgtun4", true)],
        vec![iface_entry("OpkgTun4", "opkgtun4", true, "10.8.0.4")],
    );
    let rec_ok = rec_orch
        .recover_last_good_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert!(rec_ok.was_in_recovery);
    assert!(!rec_orch.recovery_required());
    assert_eq!(
        rec_orch.bound_egress_targets(),
        vec!["opkgtun4", "socks5:10.0.0.2:1080"]
    );

    let debug_dump = format!("{rec_orch:?}");
    for secret in [SECRET_A, LEGACY_HEX, DUMMY_HEX, SOCKS_PASS] {
        assert!(!debug_dump.contains(secret));
    }

    // 3. Фабричный сброс (`B92`, `B93`): снимает собственный WAN-хук/правила (чужое правило цело)
    //    и вызывает явный отзыв `ExplicitIngressRevokeReason::FactoryReset`.
    let mut entropy = FixedEntropy([0x42; 16]);
    let reset_rep = rec_orch
        .factory_reset_with_core(
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            &mut entropy,
        )
        .unwrap();
    assert!(reset_rep.ingress_revoked);
    assert!(runtime.artifacts.is_empty());
    assert!(
        core.invalidations
            .iter()
            .any(|inv| inv.resource == TelegramResourceKey::Config
                && inv.reason == "factory_reset")
    );
    for inv in &core.invalidations {
        for secret in [SECRET_A, LEGACY_HEX, DUMMY_HEX, SOCKS_PASS] {
            assert!(!inv.reason.contains(secret));
        }
    }
    assert_eq!(
        core.ingress_revoke_calls,
        vec![ExplicitIngressRevokeReason::FactoryReset]
    );
    assert!(core.ingress_routes.is_empty());
    assert!(!hook_path.exists());
    assert!(!ipt_state.borrow().has_any_owned_rule());
    assert!(ipt_state.borrow().has_foreign_rule());
}

// B11: активная подготовленная транзакция кандидата не повреждается входящими событиями ядра;
// `module.changed` и `viewers` не выполняют чтений `GET /tunnels` и `GET /ndms/interfaces`.
#[test]
fn b11_staged_transaction_defers_events_and_module_viewers_skip_reads() {
    let tmp = TempDir::new("staged-defer");
    let ipt_state = Rc::new(RefCell::new(SimulatedIptablesState::with_wan_ifaces(&["eth3"])));
    let mut firewall = isolated_wan_manager(&tmp, Rc::clone(&ipt_state));

    let cfg = dual_tunnel_config("direct", "tg.example.com");
    let mut runtime = RecordingRuntime::with_persisted(cfg.clone());
    let mut core = RecordingCore::connected("core-inst-1");
    let mut orch = TelegramOrchestrator::new(cfg.clone(), OrchestratorOptions::new(dummy_secret()));

    let handle = orch
        .stage_candidate("tx-in-flight", cfg, &mut runtime, NOW_UNIX)
        .unwrap();

    let deferred = orch
        .handle_core_event(
            &CoreEvent::TunnelChanged {
                id: "t-any".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(
        deferred.outcome,
        CoreEventOutcome::DeferredDuringStagedTransaction
    );
    assert_eq!(core.tunnels_fetch_count, 0);
    assert_eq!(core.ifaces_fetch_count, 0);

    orch.discard_staged(&handle).unwrap();

    let mod_ev = orch
        .handle_core_event(
            &CoreEvent::ModuleChanged {
                name: "servers".to_owned(),
                state: "running".to_owned(),
            },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(mod_ev.outcome, CoreEventOutcome::NoOp);
    let view_ev = orch
        .handle_core_event(
            &CoreEvent::Viewers { present: true },
            &mut CoreExecutionEnv::new(&mut runtime, &mut firewall, &mut core),
            NOW_UNIX,
        )
        .unwrap();
    assert_eq!(
        view_ev.outcome,
        CoreEventOutcome::ViewersUpdated { present: true }
    );
    assert!(orch.viewers_present());
    assert_eq!(core.tunnels_fetch_count, 0);
    assert_eq!(core.ifaces_fetch_count, 0);
}
