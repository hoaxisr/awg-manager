//! Детерминированные офлайн-тесты поэтапного применения конфигурации-кандидата,
//! отката частичных эффектов, защиты от устаревших операций, правок пользователей,
//! стартовой сходимости, владения WAN-файрволом и восстановления последнего рабочего
//! состояния (`last-good recovery`).
//!
//! Покрывает пункты `B1`–`B4`, `B6`–`B14`, `B19`–`B23`, `B30`, `B32`–`B34`,
//! `B42`–`B44`, `B46`, `B50`–`B51`, `B80`, `B83`, `B85`–`B89`, `B92`, `B106`–`B109`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_mod_telegram::*;

const NOW_UNIX: i64 = 1_790_000_000;
const DUMMY_HEX: &str = "deadbeefcafebabe0123456789abcdef";
const SECRET_A: &str = "00112233445566778899aabbccddeeff";
const SECRET_B: &str = "11223344556677889900aabbccddeeff";
const LEGACY_HEX: &str = "ffeeddccbbaa99887766554433221100";

fn dummy_secret() -> MtProtoSecret {
    MtProtoSecret::normalize(DUMMY_HEX).unwrap()
}

fn secret_a() -> MtProtoSecret {
    MtProtoSecret::normalize(SECRET_A).unwrap()
}

fn secret_b() -> MtProtoSecret {
    MtProtoSecret::normalize(SECRET_B).unwrap()
}

fn legacy_secret() -> MtProtoSecret {
    MtProtoSecret::normalize(LEGACY_HEX).unwrap()
}

fn sample_user(id: &str, remark: &str, secret: MtProtoSecret, enabled: bool) -> TelegramUser {
    TelegramUser {
        id: id.to_owned(),
        remark: remark.to_owned(),
        secret,
        enabled,
        created_at: format_rfc3339_utc(NOW_UNIX),
    }
}

fn sample_endpoint(id: &str, host: &str, listen_port: u16, admin_port: u16) -> WebProxyEndpoint {
    WebProxyEndpoint {
        id: id.to_owned(),
        hostname: host.to_owned(),
        listen_port,
        admin_port,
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

struct FixedEntropy {
    bytes: [u8; 16],
    fail_with: Option<String>,
}

impl FixedEntropy {
    fn ok(bytes: [u8; 16]) -> Self {
        Self {
            bytes,
            fail_with: None,
        }
    }
}

impl EntropySource for FixedEntropy {
    fn next_secret_bytes(&mut self) -> Result<[u8; 16], String> {
        if let Some(err) = &self.fail_with {
            return Err(err.clone());
        }
        Ok(self.bytes)
    }
}

/// Управляемая офлайн-реализация [`TelegramRuntimeActions`] без процессов, сети и сокетов.
#[derive(Default)]
struct FakeRuntime {
    calls: Vec<String>,
    state: RuntimeRunningState,
    artifacts: BTreeMap<String, String>,
    persisted_config: Option<TelegramConfig>,
    last_good_override: Option<Result<TelegramConfig, String>>,
    web_validator_calls: usize,

    // Инъекции отказов для детерминированной проверки отката и восстановления.
    egress_failures: BTreeMap<String, String>,
    web_validator_err: Option<String>,
    apply_artifacts_err: Option<String>,
    restore_artifacts_err: Option<String>,
    apply_mtg_err: Option<String>,
    apply_mtg_err_on_port: Option<(u16, String)>,
    apply_tproxy_err: Option<String>,
    readiness_err: Option<String>,
    start_mux_err: Option<String>,
    start_mux_err_on_port: Option<(u16, String)>,
    mux_unready_after_start: bool,
    persist_err: Option<String>,
    stop_mtg_err: Option<String>,
}

impl FakeRuntime {
    fn with_persisted(cfg: TelegramConfig) -> Self {
        Self {
            persisted_config: Some(cfg),
            ..Self::default()
        }
    }
}

impl TelegramRuntimeActions for FakeRuntime {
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

    fn validate_staged_web_artifacts(&mut self, _artifacts: &StagedWebArtifacts) -> Result<(), String> {
        self.web_validator_calls += 1;
        self.calls.push("web.validate".to_owned());
        if let Some(err) = &self.web_validator_err {
            return Err(err.clone());
        }
        Ok(())
    }

    fn apply_web_artifacts(&mut self, artifacts: &StagedWebArtifacts) -> Result<(), String> {
        self.calls.push("artifacts.apply".to_owned());
        if let Some(err) = &self.apply_artifacts_err {
            return Err(err.clone());
        }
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
        if let Some(err) = &self.restore_artifacts_err {
            return Err(err.clone());
        }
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
        self.calls
            .push(format!("mtg.apply:{}", cfg.effective_direct_port()));
        if let Some((bad_port, err)) = &self.apply_mtg_err_on_port
            && cfg.effective_direct_port() == *bad_port
        {
            return Err(err.clone());
        }
        if let Some(err) = &self.apply_mtg_err {
            return Err(err.clone());
        }
        self.state.workers.direct_running = rendered.direct_enabled;
        self.state.workers.raw_running = rendered.raw_enabled;
        Ok(())
    }

    fn stop_mtg(&mut self) -> Result<(), String> {
        self.calls.push("mtg.stop".to_owned());
        if let Some(err) = &self.stop_mtg_err {
            return Err(err.clone());
        }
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
        if let Some(err) = &self.apply_tproxy_err {
            return Err(err.clone());
        }
        self.state.workers.web_running = cfg.is_web_enabled();
        Ok(())
    }

    fn stop_tproxy(&mut self) -> Result<(), String> {
        self.calls.push("tproxy.stop".to_owned());
        self.state.workers.web_running = false;
        Ok(())
    }

    fn check_web_readiness(&self, _cfg: &TelegramConfig) -> Result<(), String> {
        if let Some(err) = &self.readiness_err {
            return Err(err.clone());
        }
        Ok(())
    }

    fn start_mux(
        &mut self,
        listen_port: u16,
        _endpoints: &[WebProxyEndpoint],
        _active_secrets: &[MtProtoSecret],
    ) -> Result<(), String> {
        self.calls.push(format!("mux.start:{listen_port}"));
        if let Some((bad_port, err)) = &self.start_mux_err_on_port
            && listen_port == *bad_port
        {
            return Err(err.clone());
        }
        if let Some(err) = &self.start_mux_err {
            return Err(err.clone());
        }
        if self.mux_unready_after_start {
            self.state.mux_running = false;
            self.state.mux_port = None;
        } else {
            self.state.mux_running = true;
            self.state.mux_port = Some(listen_port);
        }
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
        if let Some(err) = &self.persist_err {
            return Err(err.clone());
        }
        self.persisted_config = Some(cfg.clone());
        Ok(())
    }

    fn load_last_good_config(&self) -> Result<TelegramConfig, String> {
        if let Some(res) = &self.last_good_override {
            return res.clone();
        }
        self.persisted_config
            .clone()
            .ok_or_else(|| "конфигурация не найдена".to_owned())
    }
}

/// Управляемый fake для [`WanFirewallSync`].
#[derive(Default)]
struct FakeFirewall {
    calls: Vec<(u16, bool)>,
    fail_on_open: Option<WanFirewallError>,
    fail_on_close: Option<WanFirewallError>,
    fail_all: Option<WanFirewallError>,
}

impl WanFirewallSync for FakeFirewall {
    fn sync_direct_wan(
        &mut self,
        port: u16,
        enabled: bool,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        self.calls.push((port, enabled));
        if let Some(err) = &self.fail_all {
            return Err(err.clone());
        }
        if enabled {
            if let Some(err) = &self.fail_on_open {
                return Err(err.clone());
            }
            Ok(WanFirewallSyncOutcome::Opened { port })
        } else {
            if let Some(err) = &self.fail_on_close {
                return Err(err.clone());
            }
            Ok(WanFirewallSyncOutcome::Closed)
        }
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        #[cfg(unix)]
        let base = fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        #[cfg(not(unix))]
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = base.join(format!("awgm-tg-cand-{tag}-{pid}-{ts}-{n}"));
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

type RunnerHandler = Box<dyn FnMut(&DirectCommand) -> Result<CommandOutput, String>>;

struct FakeWanRunner {
    handler: RefCell<RunnerHandler>,
}

impl FakeWanRunner {
    fn new<F>(handler: F) -> Self
    where
        F: FnMut(&DirectCommand) -> Result<CommandOutput, String> + 'static,
    {
        Self {
            handler: RefCell::new(Box::new(handler)),
        }
    }
}

impl WanCommandRunner for FakeWanRunner {
    fn run(&self, cmd: &DirectCommand) -> Result<CommandOutput, String> {
        (self.handler.borrow_mut())(cmd)
    }
}

fn ok_cmd(stdout: &str) -> Result<CommandOutput, String> {
    Ok(CommandOutput {
        success: true,
        exit_code: Some(0),
        stdout: stdout.to_owned(),
        stderr: String::new(),
    })
}

fn fail_cmd(stderr: &str) -> Result<CommandOutput, String> {
    Ok(CommandOutput {
        success: false,
        exit_code: Some(1),
        stdout: String::new(),
        stderr: stderr.to_owned(),
    })
}

// B1, B2, B42: direct_fake_tls пропускает валидатор веб-прокси и строит заглушку direct-only.invalid,
// dual вызывает валидатор; соблюдается порядок запуска mtg -> tproxy -> mux и обратный порядок остановки.
// Соответствует Go: TestPrepareCandidate_DirectFakeTLS_ValidatorAndConfigGen, TestTelegramScenariosAppliedCorrectly.
#[test]
fn b1_b2_b42_staged_candidate_direct_fake_tls_and_worker_ordering() {
    let mut orch =
        TelegramOrchestrator::new(TelegramConfig::default(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::default();
    let mut fw = FakeFirewall::default();

    // Включаем падающий веб-валидатор: для direct_fake_tls он НЕ должен вызываться.
    rt.web_validator_err = Some("веб-валидатор не должен вызываться в direct_fake_tls".to_owned());

    let direct_cand = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        public_hostname: String::new(),
        tls_domain: "ya.ru".to_owned(),
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };

    let h_direct = orch
        .stage_candidate("tx-direct-1", direct_cand, &mut rt, NOW_UNIX)
        .unwrap();
    assert_eq!(rt.web_validator_calls, 0);

    // Финализация до коммита запрещена (service_candidate.go:600).
    assert!(matches!(
        orch.finalize_staged(&h_direct),
        Err(CandidateError::NotCommitted { .. })
    ));

    let report = orch
        .commit_staged(&h_direct, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert!(!report.already_committed);
    assert_eq!(report.generation, 1);
    assert_eq!(report.wan_outcome, Some(WanFirewallSyncOutcome::Opened { port: 8443 }));
    assert!(report.runtime_state.workers.direct_running);
    assert!(!report.runtime_state.workers.raw_running);
    assert!(!report.runtime_state.workers.web_running);
    assert!(!report.runtime_state.mux_running);
    assert!(report.desired_ingress_routes.is_empty());

    // В config.json подставлена заглушка direct-only.invalid.
    let cfg_json = rt.artifacts.get("config.json").unwrap();
    assert!(cfg_json.contains("direct-only.invalid"));

    // Повторный коммит того же ещё не финализированного дескриптора идемпотентен.
    let idemp = orch
        .commit_staged(&h_direct, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert!(idemp.already_committed);
    assert_eq!(idemp.generation, 1);
    orch.finalize_staged(&h_direct).unwrap();

    // Для сценария Dual веб-валидатор вызывается и отклоняет кандидата до любых эффектов.
    let dual_cand = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        public_hostname: "edge.example.com".to_owned(),
        endpoints: vec![sample_endpoint("ep-1", "edge.example.com", 8084, 8086)],
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };
    assert!(matches!(
        orch.stage_candidate("tx-dual-fail", dual_cand.clone(), &mut rt, NOW_UNIX),
        Err(CandidateError::WebValidationFailed { .. })
    ));
    assert_eq!(rt.web_validator_calls, 1);

    // С исправным веб-валидатором проверяем порядок запуска mtg -> tproxy -> mux.
    rt.web_validator_err = None;
    rt.calls.clear();
    let dual_rep = orch
        .apply_candidate("tx-dual-ok", dual_cand, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert!(dual_rep.runtime_state.workers.direct_running);
    assert!(dual_rep.runtime_state.workers.raw_running);
    assert!(dual_rep.runtime_state.workers.web_running);
    assert!(dual_rep.runtime_state.mux_running);
    assert_eq!(dual_rep.desired_ingress_routes.len(), 1);

    let mtg_pos = rt.calls.iter().position(|c| c.starts_with("mtg.apply")).unwrap();
    let tproxy_pos = rt.calls.iter().position(|c| c.starts_with("tproxy.apply")).unwrap();
    let mux_pos = rt.calls.iter().position(|c| c.starts_with("mux.start")).unwrap();
    assert!(mtg_pos < tproxy_pos && tproxy_pos < mux_pos, "calls: {:?}", rt.calls);

    // Остановка: строгий обратный порядок mux -> tproxy -> mtg (B42).
    rt.calls.clear();
    let stop_rep = orch.stop("tx-stop", &mut rt, &mut fw, NOW_UNIX).unwrap();
    assert!(!stop_rep.runtime_state.any_running());
    let stop_mux = rt.calls.iter().position(|c| c == "mux.stop").unwrap();
    let stop_tproxy = rt.calls.iter().position(|c| c == "tproxy.stop").unwrap();
    let stop_mtg = rt.calls.iter().position(|c| c == "mtg.stop").unwrap();
    assert!(
        stop_mux < stop_tproxy && stop_tproxy < stop_mtg,
        "stop order: {:?}",
        rt.calls
    );
}

// B11, B12: защита от параллельных мутаций (409 conflict), валидация tx_id и отсечение устаревших операций.
// Соответствует Go: TestConcurrentMutations_Conflict409, service_candidate.go:23-33.
#[test]
fn b11_b12_stale_operations_and_concurrent_mutation_conflict() {
    let mut orch =
        TelegramOrchestrator::new(TelegramConfig::default(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::default();
    let mut fw = FakeFirewall::default();

    // Невалидные tx_id отклоняются до любых эффектов.
    for bad in ["", ".", "..", "a..b", "a/b", "tx 1", &"x".repeat(129)] {
        assert!(
            matches!(
                orch.stage_candidate(bad, TelegramConfig::default(), &mut rt, NOW_UNIX),
                Err(CandidateError::InvalidTxId { .. })
            ),
            "bad tx_id: {bad:?}"
        );
    }

    let cand1 = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };
    let h1 = orch
        .stage_candidate("tx-1", cand1.clone(), &mut rt, NOW_UNIX)
        .unwrap();

    // Параллельная подготовка или правка пользователей при активной стадии отклоняется с OperationInProgress (B11).
    assert!(matches!(
        orch.stage_candidate("tx-2", cand1.clone(), &mut rt, NOW_UNIX),
        Err(CandidateError::OperationInProgress { ref active_tx_id }) if active_tx_id == "tx-1"
    ));
    assert!(matches!(
        orch.apply_user_edit(cand1.clone(), &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::OperationInProgress { .. })
    ));

    // Поддельный или несовпадающий дескриптор отклоняется как StaleOperation.
    let wrong_gen = CandidateHandle {
        tx_id: "tx-1".to_owned(),
        base_generation: 99,
    };
    assert!(matches!(
        orch.commit_staged(&wrong_gen, &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::StaleOperation { .. })
    ));

    // Отмена подготовленного кандидата (discard_staged) освобождает слот; повторный коммит — StaleOperation.
    orch.discard_staged(&h1).unwrap();
    assert!(matches!(
        orch.commit_staged(&h1, &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::StaleOperation { .. })
    ));

    // Фиксация tx-1 и tx-2: попытка откатить старый h1 после финализации и новой транзакции отклоняется без эффектов.
    let h1_new = orch
        .stage_candidate("tx-1b", cand1.clone(), &mut rt, NOW_UNIX)
        .unwrap();
    orch.commit_staged(&h1_new, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    orch.finalize_staged(&h1_new).unwrap();

    let mut cand2 = cand1;
    cand2.direct_port = 9443;
    orch.apply_candidate("tx-2", cand2, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();

    let calls_before = rt.calls.len();
    let fw_before = fw.calls.len();
    assert!(matches!(
        orch.rollback_staged(&h1_new, &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::StaleOperation { .. })
    ));
    assert!(matches!(
        orch.commit_staged(&h1_new, &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::StaleOperation { .. })
    ));
    assert_eq!(rt.calls.len(), calls_before);
    assert_eq!(fw.calls.len(), fw_before);
    assert_eq!(orch.active_config_copy().direct_port, 9443);
}

// B12, B13, B43, B83, B86: откат частичных эффектов на сбоях готовности, mux и записи,
// сохранение ранее остановленного исполнителя остановленным, независимость восстановления
// соседнего исполнителя и точность сохранённого running-состояния.
// Соответствует Go: TestRestoreConfig_KeepsStoppedWorkerStopped, TestService_ApplyConfigMuxBindFailureRollsBackTransaction,
// TestService_RollbackFailureSetsRecoveryRequired.
#[test]
fn b12_b13_b43_b83_partial_effect_rollback_and_accurate_prior_running_state() {
    let base_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        listen_port: 8085,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        public_hostname: "good.example.com".to_owned(),
        endpoints: vec![sample_endpoint("ep-1", "good.example.com", 8084, 8086)],
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };

    // Случай А: до операции tproxy и mux работали, а mtg был остановлен (B13).
    // Сбой готовности веб-прокси обязан откатить артефакты и НЕ запускать mtg.
    let mut orch =
        TelegramOrchestrator::new(base_cfg.clone(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::with_persisted(base_cfg.clone());
    rt.state = RuntimeRunningState {
        workers: DirectRuntimeState {
            direct_running: false,
            raw_running: false,
            web_running: true,
        },
        mux_running: true,
        mux_port: Some(8085),
    };
    rt.readiness_err = Some("tproxy admin probe 503".to_owned());
    let mut fw = FakeFirewall::default();

    let mut next_cfg = base_cfg.clone();
    next_cfg.direct_port = 9443;
    let err = orch
        .apply_candidate("tx-ready-fail", next_cfg, &mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert!(matches!(
        err,
        CandidateError::ReadinessFailed {
            entered_recovery: false,
            ..
        }
    ));
    assert!(err.rollback_errors().is_empty());
    // WAN-файрвол и диск не затрагивались на отказе готовности.
    assert!(fw.calls.is_empty());
    assert_eq!(rt.persisted_config.as_ref().unwrap().direct_port, 8443);
    // Остановленный до операции mtg остался остановленным, а tproxy и mux — работающими!
    assert_eq!(
        orch.last_observed_runtime(),
        RuntimeRunningState {
            workers: DirectRuntimeState {
                direct_running: false,
                raw_running: false,
                web_running: true,
            },
            mux_running: true,
            mux_port: Some(8085),
        }
    );
    assert!(rt.calls.contains(&"mtg.stop".to_owned()));

    // Случай Б: отказ перепривязки mux на занятый порт откатывает артефакты, воркеров и возвращает mux на 8085 (B83).
    rt.readiness_err = None;
    rt.state = RuntimeRunningState {
        workers: DirectRuntimeState {
            direct_running: true,
            raw_running: true,
            web_running: true,
        },
        mux_running: true,
        mux_port: Some(8085),
    };
    rt.start_mux_err_on_port = Some((18085, "address already in use".to_owned()));
    let mut mux_bad_cfg = base_cfg.clone();
    mux_bad_cfg.listen_port = 18085;
    mux_bad_cfg.public_hostname = "broken.example.com".to_owned();
    mux_bad_cfg.endpoints[0].hostname = "broken.example.com".to_owned();
    let err = orch
        .apply_candidate("tx-mux-busy", mux_bad_cfg, &mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert!(matches!(
        err,
        CandidateError::MuxApply {
            entered_recovery: false,
            ..
        }
    ));
    assert_eq!(orch.active_config_copy().listen_port, 8085);
    assert_eq!(orch.active_config_copy().public_hostname, "good.example.com");
    assert!(orch.last_observed_runtime().mux_running);
    assert_eq!(orch.last_observed_runtime().mux_port, Some(8085));

    // Случай В: отказ записи конфига (persist) после WAN-файрвола откатывает И воркеров, И WAN-файрвол (B12).
    rt.start_mux_err_on_port = None;
    rt.persist_err = Some("no space left on flash".to_owned());
    fw.calls.clear();
    let mut port_change = base_cfg.clone();
    port_change.direct_port = 9443;
    let err = orch
        .apply_candidate("tx-persist-fail", port_change, &mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert!(matches!(
        err,
        CandidateError::PersistFailed {
            entered_recovery: false,
            ..
        }
    ));
    assert_eq!(fw.calls, vec![(9443, true), (8443, true)]);
    assert_eq!(orch.active_config_copy().direct_port, 8443);

    // Случай Г: сбой восстановления mtg при откате НЕ мешает восстановить tproxy и mux,
    // но переводит оркестратор в recovery_required с точным фактическим состоянием исполнителей (B13, B86).
    rt.persist_err = None;
    rt.readiness_err = Some("readiness fail".to_owned());
    rt.apply_mtg_err_on_port = Some((8443, "old direct port busy on rollback".to_owned()));
    let mut port_change_2 = base_cfg;
    port_change_2.direct_port = 9443;
    // Сбрасываем mtg в остановленное при сбое восстановления, чтобы проверить честный снимок.
    rt.state.workers.direct_running = true;
    rt.state.workers.raw_running = true;
    let err = orch
        .apply_candidate("tx-rb-partial-fail", port_change_2, &mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert!(err.entered_recovery());
    assert!(orch.recovery_required());
    assert!(
        err.rollback_errors()
            .iter()
            .any(|m| m.contains("восстановление mtg"))
    );
    // Соседние tproxy и mux всё равно восстановились!
    assert!(orch.last_observed_runtime().web_running());
    assert!(orch.last_observed_runtime().mux_running);
}

// B12, B80: коммит и последующий явный откат восстанавливают файлы доп. эндпоинтов,
// удаляют новые незафиксированные файлы и пропускают external_backend без генерации tproxy-файлов.
// Соответствует Go: TestRollbackRestoresExtraEndpoints, TestTelegramPrepareCommitAndRollbackCandidate,
// TestService_ExternalBackendEndpointNoWorkerContentionAndHostOnlyMux.
#[test]
fn b12_b80_commit_and_explicit_rollback_restores_extra_endpoints_and_skips_external() {
    let mut ext_ep = sample_endpoint("ep-ext", "ext.example.com", 19090, 0);
    ext_ep.external_backend = true;

    let orig_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        listen_port: 8085,
        public_hostname: "old.example.com".to_owned(),
        endpoints: vec![
            sample_endpoint("ep-1", "old.example.com", 8084, 8086),
            sample_endpoint("ep-2", "old-extra.example.com", 18084, 18086),
            ext_ep.clone(),
        ],
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };

    let mut orch =
        TelegramOrchestrator::new(orig_cfg.clone(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::with_persisted(orig_cfg.clone());
    rt.state = RuntimeRunningState {
        workers: DirectRuntimeState {
            direct_running: false,
            raw_running: true,
            web_running: true,
        },
        mux_running: true,
        mux_port: Some(8085),
    };
    let mut fw = FakeFirewall::default();

    let mut cand = orig_cfg;
    cand.public_hostname = "new.example.com".to_owned();
    cand.endpoints = vec![
        sample_endpoint("ep-1", "new.example.com", 8084, 8086),
        sample_endpoint("ep-3", "new-extra.example.com", 18087, 18089),
        ext_ep,
    ];

    let h = orch
        .stage_candidate("tx-extra-rb", cand, &mut rt, NOW_UNIX)
        .unwrap();
    let summary = orch.staged_summary().unwrap();
    assert!(summary.managed_artifact_files.contains(&"config_ep-3.json".to_owned()));
    assert!(
        !summary
            .managed_artifact_files
            .iter()
            .any(|f| f.contains("ep-ext")),
        "для external_backend не должно быть файлов tproxy: {:?}",
        summary.managed_artifact_files
    );

    orch.commit_staged(&h, &mut rt, &mut fw, NOW_UNIX).unwrap();
    assert!(!rt.artifacts.contains_key("config_ep-2.json"));
    assert!(rt.artifacts.contains_key("config_ep-3.json"));
    assert!(!rt.artifacts.contains_key("config_ep-ext.json"));
    // Пользовательский порт external_backend сохранён без перезаписи.
    assert_eq!(orch.active_config_copy().endpoints[2].listen_port, 19090);

    // Явный откат восстанавливает ep-2 и удаляет незафиксированный ep-3.
    let rb = orch
        .rollback_staged(&h, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert!(rb.rolled_back_effects.config_persisted);
    assert!(rb.rolled_back_effects.web_artifacts_applied);
    assert!(rt.artifacts.contains_key("config_ep-2.json"));
    assert!(rt.artifacts.contains_key("profiles_ep-2.json"));
    assert!(!rt.artifacts.contains_key("config_ep-3.json"));
    assert!(!rt.artifacts.contains_key("profiles_ep-3.json"));
    assert_eq!(orch.active_config_copy().public_hostname, "old.example.com");
    assert_eq!(
        rt.persisted_config.as_ref().unwrap().public_hostname,
        "old.example.com"
    );
    // Повторный откат того же дескриптора невозможен (StaleOperation).
    assert!(matches!(
        orch.rollback_staged(&h, &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::StaleOperation { .. })
    ));
}

// B19, B30: удаление последнего пользователя и кандидат с пустыми users не чеканят новый секрет;
// исполнители получают постоянный ненулевой dummy_secret.
// Соответствует Go: TestPrepareCandidate_DoesNotMintSecret, TestDeleteLastUser_SurvivesCandidateStopStartAndReload.
#[test]
fn b19_b30_candidate_does_not_mint_secret_with_empty_users() {
    let mut cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        secret: Some(secret_a()),
        users: vec![sample_user("default", "Default", secret_a(), true)],
        ..TelegramConfig::default()
    };

    let mut orch = TelegramOrchestrator::new(cfg.clone(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::with_persisted(cfg.clone());
    let mut fw = FakeFirewall::default();

    // Удаляем последнего пользователя через существующий users::delete_user.
    cfg = delete_user(&cfg, "default").unwrap();
    assert!(cfg.users.is_empty());
    assert!(cfg.secret.is_none());

    orch.apply_user_edit(cfg, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert!(orch.active_config_copy().users.is_empty());
    assert!(orch.active_config_copy().secret.is_none());

    // Остановка и повторный запуск через staged candidate не воскрешают пользователя и секрет.
    orch.stop("tx-stop-empty", &mut rt, &mut fw, NOW_UNIX).unwrap();
    orch.start("tx-start-empty", &mut rt, &mut fw, NOW_UNIX).unwrap();
    let active = orch.active_config_copy();
    assert!(active.users.is_empty());
    assert!(active.secret.is_none());
    assert!(active.active_secrets(NOW_UNIX).is_empty());

    // Профили получили dummy_secret, а не пустую строку и не старый секрет.
    let profiles = rt.artifacts.get("profiles.json").unwrap();
    assert!(profiles.contains(DUMMY_HEX));
    assert!(!profiles.contains(SECRET_A));
}

// B6, B7, B8, B33, B34: проверка egress только при включении или смене выходов,
// переходы прямого порта, сохранение пароля SOCKS5 и запрет петли cover_upstream.
// Соответствует Go: TestEgressValidation_OnlyOnEnableOrChange, TestLegacyDirectPort_StartRefusesWithHint,
// TestLegacyDirectPort_AddingDirectHostRefused, TestValidatePortsAndUpstreams_RejectsCollisionsAndSelfLoops.
#[test]
fn b6_b7_b8_b33_b34_candidate_prechecks_egress_ports_and_socks5_passwords() {
    let mut init_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_host: String::new(),
        direct_port: 443, // ранее сохранённый недопустимый порт (B7)
        public_hostname: "edge.example.com".to_owned(),
        endpoints: vec![sample_endpoint("ep-1", "edge.example.com", 8084, 8086)],
        upstream_device: "nwg0".to_owned(),
        upstreams: vec![
            UpstreamSpec {
                id: "up-1".to_owned(),
                kind: UpstreamKind::Direct,
                device: "nwg0".to_owned(),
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
                address: "127.0.0.1:1080".to_owned(),
                username: "tg".to_owned(),
                password: Some(SecretString::new("keep-me-pass")),
                weight: 1,
                enabled: false,
            },
        ],
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };

    let mut orch =
        TelegramOrchestrator::new(init_cfg.clone(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::with_persisted(init_cfg.clone());
    rt.egress_failures
        .insert("nwg0".to_owned(), "интерфейс опущен".to_owned());
    rt.egress_failures
        .insert("nwg1".to_owned(), "интерфейс не найден".to_owned());
    let mut fw = FakeFirewall::default();

    // 1. Правка без смены выхода и без включения проходит даже при упавшем nwg0 и старом порте 443!
    let mut same_egress = init_cfg.clone();
    same_egress.tls_domain = "www.example.net".to_owned();
    // Подаём пустой пароль для того же SOCKS5-канала — старый пароль обязан сохраниться (B33).
    same_egress.upstreams[1].password = None;
    orch.apply_candidate("tx-same-egress", same_egress, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert_eq!(
        orch.active_config_copy().upstreams[1]
            .password
            .as_ref()
            .map(SecretString::expose),
        Some("keep-me-pass")
    );

    // 2. Смена выхода на упавший nwg1 отклоняется до staging (B34).
    let mut new_egress = orch.active_config_copy();
    new_egress.upstreams[0].device = "nwg1".to_owned();
    assert!(matches!(
        orch.stage_candidate("tx-bad-egress", new_egress, &mut rt, NOW_UNIX),
        Err(CandidateError::Egress(ref e)) if matches!(**e, EgressError::AllUpstreamsUnavailable { .. })
    ));

    // 3. Добавление direct_host при сохранённом порте 443 отклоняется (B6).
    let mut add_host = orch.active_config_copy();
    add_host.direct_host = "203.0.113.10".to_owned();
    assert!(matches!(
        orch.stage_candidate("tx-legacy-port", add_host, &mut rt, NOW_UNIX),
        Err(CandidateError::Port(ref e)) if matches!(**e, PortError::StoredInvalidDirectPort { .. })
    ));

    // 4. Петля cover_upstream на порт мультиплексора 8085 отклоняется до staging (B8).
    let mut loop_cfg = orch.active_config_copy();
    loop_cfg.cover_upstream = "http://127.0.0.1:8085".to_owned();
    assert!(matches!(
        orch.stage_candidate("tx-loop", loop_cfg, &mut rt, NOW_UNIX),
        Err(CandidateError::Port(ref e)) if matches!(**e, PortError::CoverUpstreamLoop { .. })
    ));

    // 5. Остановка проходит даже при упавшем nwg0 и старом порте 443 (B7, B34), а повторный start — отказывает (B6).
    orch.stop("tx-stop-down", &mut rt, &mut fw, NOW_UNIX).unwrap();
    assert!(matches!(
        orch.start("tx-start-443", &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::Port(ref e)) if matches!(**e, PortError::StoredInvalidDirectPort { .. })
    ));

    // С корректным портом 8443, но упавшим nwg0 включение отклоняется на проверке egress (B34).
    init_cfg.direct_port = 8443;
    init_cfg.enabled = true;
    assert!(matches!(
        orch.stage_candidate("tx-start-bad-egress", init_cfg, &mut rt, NOW_UNIX),
        Err(CandidateError::Egress(ref e)) if matches!(**e, EgressError::AllUpstreamsUnavailable { .. })
    ));
}

// B44, B46, B50, B51: интеграция с реальным WanFirewallManager (изолированная раскладка):
// чужой хук в netfilter.d срывает первичное открытие WAN и откатывает кандидата полностью;
// сбой закрытия WAN не блокирует переход на cdn_http/stop и очищается событийной сверкой.
// Соответствует Go: TestService_FirewallFailureOnOpeningRollsBack, TestService_FirewallFailureDoesNotBlockClosing.
#[test]
fn b44_b46_b50_b51_wan_ownership_checks_and_open_vs_close_semantics() {
    let tmp = TempDir::new("wan-orch");
    let nf_dir = tmp.path().join("netfilter.d");
    fs::create_dir_all(&nf_dir).unwrap();
    let layout =
        WanFirewallLayout::isolated(&nf_dir, DEFAULT_DIRECT_WAN_HOOK_NAME, "/fake/iptables")
            .unwrap();
    let hook_path = layout.hook_path();

    // Кладём чужой файл по пути хука: проверка владения WAN обязана отклонить открытие!
    let foreign_hook = "#!/bin/sh\necho admin-foreign-script\n";
    fs::write(&hook_path, foreign_hook).unwrap();

    let fail_close_flag = std::rc::Rc::new(RefCell::new(false));
    let fail_close_ref = fail_close_flag.clone();
    let mut fw_mgr = WanFirewallManager::new(
        layout,
        FakeWanRunner::new(move |cmd| {
            if cmd.program == Path::new("/bin/sh") {
                return ok_cmd("");
            }
            if *fail_close_ref.borrow() {
                return fail_cmd("xtables lock timeout");
            }
            if cmd.args.iter().any(|a| a == "_NDM_INPUT") {
                return ok_cmd("-A _NDM_INPUT -i eth3 -j _NDM_IP_PUBLIC\n");
            }
            ok_cmd("-P _NDM_IP_PUBLIC RETURN\n")
        }),
        PortPolicy::default(),
    );

    let initial = TelegramConfig {
        enabled: false,
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };
    let mut orch =
        TelegramOrchestrator::new(initial.clone(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::with_persisted(initial);

    // 1. Первичное открытие WAN при чужом файле хука откатывает операцию целиком (B46, B50).
    let err = orch
        .start("tx-open-foreign", &mut rt, &mut fw_mgr, NOW_UNIX)
        .unwrap_err();
    assert!(matches!(
        err,
        CandidateError::WanFirewallOpen {
            port: 8443,
            ref cause,
            entered_recovery: false,
            ..
        } if matches!(**cause, WanFirewallError::ForeignHookFile { .. })
    ));
    assert!(!orch.active_config_copy().enabled);
    assert!(!orch.last_observed_runtime().any_running());
    assert!(!rt.persisted_config.as_ref().unwrap().enabled);
    assert_eq!(fs::read_to_string(&hook_path).unwrap(), foreign_hook);

    // 2. Убираем чужой файл -> открытие проходит, хук установлен с маркерами владения.
    fs::remove_file(&hook_path).unwrap();
    let rep = orch
        .start("tx-open-ok", &mut rt, &mut fw_mgr, NOW_UNIX)
        .unwrap();
    assert_eq!(rep.wan_outcome, Some(WanFirewallSyncOutcome::Opened { port: 8443 }));
    assert!(orch.direct_wan_error().is_none());
    assert!(is_owned_direct_wan_hook_content(
        &fs::read_to_string(&hook_path).unwrap()
    ));

    // 3. Сбой iptables на закрытии WAN при stop НЕ блокирует остановку (B51),
    // ошибка отражается в direct_wan_error и снимается событийной сверкой после починки.
    *fail_close_flag.borrow_mut() = true;
    let stop_rep = orch
        .stop("tx-close-fw-err", &mut rt, &mut fw_mgr, NOW_UNIX)
        .unwrap();
    assert!(!orch.active_config_copy().enabled);
    assert!(!stop_rep.runtime_state.any_running());
    assert!(
        stop_rep
            .direct_wan_error
            .as_deref()
            .is_some_and(|e| e.contains("xtables lock timeout"))
    );

    *fail_close_flag.borrow_mut() = false;
    let rec = orch.reconcile_wan_on_event(&mut fw_mgr).unwrap();
    assert_eq!(rec.wan_outcome, Some(WanFirewallSyncOutcome::Closed));
    assert!(rec.direct_wan_error.is_none());
    assert!(orch.direct_wan_error().is_none());
}

// B21, B22: правка пользователей/секретов проходит при остановленном слушателе (не запуская его),
// а при отказе работающего исполнителя немедленно останавливает его, сохраняя работу соседа.
// Соответствует Go: TestUserEdits_PassWhenListenerCannotStart, TestApplyToRunning_StopsWorkerThatRejectsEdit.
#[test]
fn b21_b22_user_edit_applies_only_to_running_and_stops_rejecting_worker() {
    let base_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        public_hostname: "edge.example.com".to_owned(),
        endpoints: vec![sample_endpoint("ep-1", "edge.example.com", 8084, 8086)],
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };

    // 1. Все исполнители остановлены, apply_mtg сломан (порт занят): правка пользователя проходит и никого не запускает.
    let mut orch =
        TelegramOrchestrator::new(base_cfg.clone(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::with_persisted(base_cfg.clone());
    rt.apply_mtg_err = Some("port busy".to_owned());
    let mut fw = FakeFirewall::default();

    let mut entropy = FixedEntropy::ok([0x22; 16]);
    let with_bob = create_user(
        &base_cfg,
        "u2",
        "Bob",
        Some(SECRET_B),
        NOW_UNIX,
        &mut entropy,
    )
    .unwrap();
    let edit_rep = orch
        .apply_user_edit(with_bob.clone(), &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert!(edit_rep.stopped_rejecting_workers.is_empty());
    assert!(!edit_rep.runtime_state.any_running());
    assert_eq!(orch.active_config_copy().users.len(), 2);

    // 2. Оба исполнителя работают, mtg отвергает отзыв пользователя -> mtg немедленно остановлен,
    //    tproxy и mux продолжают работу с обновлёнными секретами (B22).
    rt.state = RuntimeRunningState {
        workers: DirectRuntimeState {
            direct_running: true,
            raw_running: true,
            web_running: true,
        },
        mux_running: true,
        mux_port: Some(8085),
    };
    let after_del = delete_user(&with_bob, "u2").unwrap();
    let del_rep = orch
        .apply_user_edit(after_del.clone(), &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert_eq!(del_rep.stopped_rejecting_workers, vec!["mtg"]);
    assert!(!del_rep.runtime_state.mtg_running());
    assert!(del_rep.runtime_state.web_running());
    assert!(del_rep.runtime_state.mux_running);

    // 3. Теперь tproxy отвергает ротацию секрета -> tproxy остановлен, mtg продолжает работу (B22).
    rt.apply_mtg_err = None;
    rt.apply_tproxy_err = Some("tproxy rejected reload".to_owned());
    rt.state.workers.direct_running = true;
    rt.state.workers.raw_running = true;
    let rotated = rotate_secret(&after_del, NOW_UNIX, &mut entropy).unwrap();
    let rot_rep = orch
        .apply_user_edit(rotated, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert_eq!(rot_rep.stopped_rejecting_workers, vec!["tproxy"]);
    assert!(rot_rep.runtime_state.mtg_running());
    assert!(!rot_rep.runtime_state.web_running());
}

// B51, B86, B88, B89, B92: режим восстановления блокирует мутации и не трогает WAN,
// неуспешный recover_last_good сохраняет работающих воркеров, успешный восстанавливает
// пользователей и секреты; factory_reset полностью очищает состояние и снимает recovery.
// Соответствует Go: TestRetryRecovery_FailureKeepsRecovery, TestRetryRecovery_FailureKeepsWorkersRunning,
// TestDirectWANFirewall_UntouchedUnderRecovery, TestService_FactoryReset_WipesState.
#[test]
fn b51_b86_b88_b89_b92_last_good_recovery_and_factory_reset() {
    let last_good = TelegramConfig {
        enabled: true,
        scenario: Scenario::DirectFakeTls,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        tls_domain: "www.example.com".to_owned(),
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };

    let mut orch = TelegramOrchestrator::new_in_recovery(
        last_good.clone(),
        OrchestratorOptions::new(dummy_secret()),
        "rollback failed earlier",
    );
    let mut rt = FakeRuntime::with_persisted(last_good.clone());
    rt.state = RuntimeRunningState {
        workers: DirectRuntimeState {
            direct_running: true,
            raw_running: false,
            web_running: false,
        },
        mux_running: false,
        mux_port: None,
    };
    let mut fw = FakeFirewall::default();

    // Под recovery все мутации отклоняются с RecoveryRequired, а WAN не трогается (B51, B87).
    assert!(matches!(
        orch.start("tx-blocked", &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::RecoveryRequired { .. })
    ));
    assert!(matches!(
        orch.apply_user_edit(last_good.clone(), &mut rt, &mut fw, NOW_UNIX),
        Err(CandidateError::RecoveryRequired { .. })
    ));
    orch.reconcile_wan_on_event(&mut fw).unwrap();
    assert!(fw.calls.is_empty());

    // Неудавшийся recover_last_good (битый файл данных) НЕ гасит работающий mtg (B89)!
    rt.last_good_override = Some(Err("corrupt json at line 1 col 2".to_owned()));
    let rec_err = orch
        .recover_last_good(&mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert!(matches!(rec_err, CandidateError::RecoveryRequired { .. }));
    assert!(orch.recovery_required());
    assert!(orch.last_recovery_error().unwrap().contains("corrupt json"));
    assert!(rt.state.workers.direct_running);
    assert!(!rt.calls.contains(&"mtg.stop".to_owned()));

    // Исправляем чтение последней рабочей конфигурации -> recover_last_good снимает recovery
    // и сохраняет всех пользователей и секреты (B88).
    rt.last_good_override = None;
    let rec_ok = orch.recover_last_good(&mut rt, &mut fw, NOW_UNIX).unwrap();
    assert!(rec_ok.was_in_recovery);
    assert!(!orch.recovery_required());
    assert!(orch.last_recovery_error().is_none());
    let restored = orch.active_config_copy();
    assert_eq!(restored.users, last_good.users);
    assert_eq!(restored.secret, last_good.secret);
    assert_eq!(restored.direct_port, 8443);

    // После восстановления правки снова проходят.
    let mut updated = restored;
    updated.tls_domain = "www.example.org".to_owned();
    orch.apply_candidate("tx-after-rec", updated, &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert_eq!(orch.active_config_copy().tls_domain, "www.example.org");

    // FactoryReset работает даже из recovery_required: гасит воркеров, чистит артефакты и WAN,
    // выдаёт свежий секрет и сбрасывает настройки к значениям по умолчанию (B92).
    let mut orch_rec = TelegramOrchestrator::new_in_recovery(
        last_good,
        OrchestratorOptions::new(dummy_secret()),
        "startup error",
    );
    let mut entropy = FixedEntropy::ok([0x77; 16]);
    let reset_rep = orch_rec
        .factory_reset(&mut rt, &mut fw, &mut entropy)
        .unwrap();
    assert!(!orch_rec.recovery_required());
    assert!(!reset_rep.runtime_state.any_running());
    assert!(rt.artifacts.is_empty());
    let reset_cfg = orch_rec.active_config_copy();
    assert!(!reset_cfg.enabled);
    assert_eq!(reset_cfg.scenario, Scenario::Dual);
    assert_eq!(reset_cfg.direct_port, DEFAULT_DIRECT_PORT);
    assert_eq!(reset_cfg.listen_port, DEFAULT_LISTEN_PORT);
    assert!(reset_cfg.users.is_empty());
    assert!(reset_cfg.endpoints.is_empty());
    assert_eq!(
        reset_cfg.secret.as_ref().map(MtProtoSecret::expose_hex),
        Some("77777777777777777777777777777777")
    );
    assert_eq!(fw.calls.last(), Some(&(0, false)));
}

// B14, B106, B107, B108: стартовая сходимость (выключенный снимает WAN, сбой готовности
// останавливает воркеров и сохраняет enabled=true), мягкая остановка не меняет enabled,
// быстрая последовательность stop -> start оставляет сервис включённым.
// Соответствует Go: TestStartConfigured_DisabledClosesDirectWAN, TestStartConfigured_ReadinessFailureRollsBackWorkers,
// TestWiringServer_ShutdownHookPreservesEnabledState, TestTgWebProxy_RapidStopStartKeepsEnabled.
#[test]
fn b14_b106_b107_b108_start_convergence_shutdown_and_rapid_stop_start() {
    // 1. Выключенный сервис на старте закрывает WAN и не поднимает воркеров (B106).
    let disabled_cfg = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        ..TelegramConfig::default()
    };
    let mut orch =
        TelegramOrchestrator::new(TelegramConfig::default(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::with_persisted(disabled_cfg);
    let mut fw = FakeFirewall::default();

    let conv_off = orch.converge_on_start(&mut rt, &mut fw, NOW_UNIX).unwrap();
    assert!(!conv_off.enabled);
    assert!(!conv_off.runtime_state.any_running());
    assert_eq!(fw.calls, vec![(0, false)]);

    // 2. Включённый сервис со сбоем готовности на старте откатывает воркеров и WAN,
    //    но сохраняет active_config.enabled == true (B107).
    let enabled_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        public_hostname: "edge.example.com".to_owned(),
        endpoints: vec![sample_endpoint("ep-1", "edge.example.com", 8084, 8086)],
        secret: Some(secret_a()),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        ..TelegramConfig::default()
    };
    rt.persisted_config = Some(enabled_cfg);
    rt.readiness_err = Some("connection refused".to_owned());
    fw.calls.clear();

    let err = orch
        .converge_on_start(&mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert!(matches!(err, CandidateError::ReadinessFailed { .. }));
    assert!(!orch.last_observed_runtime().any_running());
    assert_eq!(fw.calls.last(), Some(&(0, false)));
    assert!(orch.active_config_copy().enabled);

    // 3. Исправляем готовность -> успешный старт; мягкая остановка (SIGTERM) гасит воркеров
    //    идемпотентно, не меняя enabled и не снимая WAN-хук (B108).
    rt.readiness_err = None;
    let conv_on = orch.converge_on_start(&mut rt, &mut fw, NOW_UNIX).unwrap();
    assert!(conv_on.enabled);
    assert!(conv_on.runtime_state.workers.direct_running);
    assert!(conv_on.runtime_state.workers.web_running);
    assert!(conv_on.runtime_state.mux_running);

    let fw_count_before_shutdown = fw.calls.len();
    let s1 = orch.shutdown_runtime(&mut rt).unwrap();
    let s2 = orch.shutdown_runtime(&mut rt).unwrap();
    assert!(!s1.any_running());
    assert!(!s2.any_running());
    assert!(orch.active_config_copy().enabled);
    assert_eq!(fw.calls.len(), fw_count_before_shutdown);

    // 4. Быстрая последовательность stop -> start оставляет сервис включённым со всеми слушателями (B14).
    orch.stop("tx-rapid-stop", &mut rt, &mut fw, NOW_UNIX).unwrap();
    assert!(!orch.active_config_copy().enabled);
    let rep_start = orch
        .start("tx-rapid-start", &mut rt, &mut fw, NOW_UNIX)
        .unwrap();
    assert!(orch.active_config_copy().enabled);
    assert!(rep_start.runtime_state.workers.direct_running);
    assert!(rep_start.runtime_state.workers.raw_running);
    assert!(rep_start.runtime_state.workers.web_running);
    assert!(rep_start.runtime_state.mux_running);
}

// B23, MODULES.md §8: сбой на любом этапе (egress, web-валидатор, артефакты, воркеры, mux,
// WAN-файрвол, persist, rollback, recovery) НИКОГДА не раскрывает секреты пользователей,
// legacy_secret, dummy_secret, пароли SOCKS5 или bridge-токены ни в ошибках, ни в Debug, ни в статусе.
// Соответствует Go: TestNegativeSerialization_NoSecretLeak.
#[test]
fn b23_failure_never_leaks_secret_data_across_all_error_and_status_paths() {
    let socks_pass = "SuperSecretSocks5Pass!9876";
    let bridge_tok = "AbCdEf0123456789_SecretBridgeTokenXYZ";
    let cfg = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        public_hostname: "edge.example.com".to_owned(),
        endpoints: vec![sample_endpoint("ep-1", "edge.example.com", 8084, 8086)],
        upstreams: vec![
            UpstreamSpec {
                id: "up-direct".to_owned(),
                kind: UpstreamKind::Direct,
                device: "nwg0".to_owned(),
                address: String::new(),
                username: String::new(),
                password: None,
                weight: 1,
                enabled: true,
            },
            UpstreamSpec {
                id: "up-socks".to_owned(),
                kind: UpstreamKind::Socks5,
                device: String::new(),
                address: "127.0.0.1:1080".to_owned(),
                username: "tguser".to_owned(),
                password: Some(SecretString::new(socks_pass)),
                weight: 1,
                enabled: false,
            },
        ],
        secret: Some(secret_a()),
        legacy_secret: Some(legacy_secret()),
        legacy_expires_at: Some(format_rfc3339_utc(NOW_UNIX + 3600)),
        users: vec![
            sample_user("u1", "Alice", secret_a(), true),
            sample_user("u2", "Bob", secret_b(), true),
        ],
        ..TelegramConfig::default()
    };

    let secret_a_upper = SECRET_A.to_ascii_uppercase();
    let leak_payload = format!(
        "boom secret={SECRET_A} upper={secret_a_upper} b={SECRET_B} legacy={LEGACY_HEX} dummy={DUMMY_HEX} pass={socks_pass} url=https://edge.example.com/?bridge={bridge_tok}",
    );

    let assert_no_secrets = |label: &str, text: &str| {
        for forbidden in [
            SECRET_A,
            secret_a_upper.as_str(),
            SECRET_B,
            LEGACY_HEX,
            DUMMY_HEX,
            socks_pass,
            bridge_tok,
        ] {
            assert!(
                !text.contains(forbidden),
                "УТЕЧКА СЕКРЕТА в {label}: найдено {forbidden:?} внутри {text:?}"
            );
        }
    };

    let mut orch = TelegramOrchestrator::new(cfg.clone(), OrchestratorOptions::new(dummy_secret()));
    let mut rt = FakeRuntime::with_persisted(cfg.clone());
    let mut fw = FakeFirewall::default();

    let mut enabled_cand = cfg;
    enabled_cand.enabled = true;

    // 1. Утечка из check_egress_device.
    rt.egress_failures
        .insert("nwg0".to_owned(), leak_payload.clone());
    let e1 = orch
        .stage_candidate("tx-leak-egress", enabled_cand.clone(), &mut rt, NOW_UNIX)
        .unwrap_err();
    assert_no_secrets("egress Display", &e1.to_string());
    assert_no_secrets("egress Debug", &format!("{e1:?}"));
    rt.egress_failures.clear();

    // 2. Утечка из web-валидатора.
    rt.web_validator_err = Some(leak_payload.clone());
    let e2 = orch
        .stage_candidate("tx-leak-webval", enabled_cand.clone(), &mut rt, NOW_UNIX)
        .unwrap_err();
    assert_no_secrets("webval Display", &e2.to_string());
    assert_no_secrets("webval Debug", &format!("{e2:?}"));
    rt.web_validator_err = None;

    // 3. Утечка из WAN-файрвола на открытии + ошибка отката.
    fw.fail_on_open = Some(WanFirewallError::HookExecFailed {
        reason: leak_payload.clone(),
        rollback_error: Some(leak_payload.clone()),
    });
    rt.stop_mtg_err = Some(leak_payload.clone());
    let e3 = orch
        .apply_candidate("tx-leak-wan", enabled_cand, &mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert_no_secrets("wan Display", &e3.to_string());
    assert_no_secrets("wan Debug", &format!("{e3:?}"));
    assert!(orch.recovery_required());
    assert_no_secrets(
        "last_recovery_error",
        orch.last_recovery_error().unwrap_or_default(),
    );

    // 4. Утечка из load_last_good_config при recover_last_good.
    rt.last_good_override = Some(Err(leak_payload));
    let e4 = orch
        .recover_last_good(&mut rt, &mut fw, NOW_UNIX)
        .unwrap_err();
    assert_no_secrets("recovery Display", &e4.to_string());
    assert_no_secrets("recovery Debug", &format!("{e4:?}"));
    assert_no_secrets(
        "last_recovery_error after retry",
        orch.last_recovery_error().unwrap_or_default(),
    );

    // 5. Debug оркестратора, PublicConfig JSON и TelegramStatus JSON не содержат секретов.
    assert_no_secrets("Orchestrator Debug", &format!("{orch:?}"));
    let pub_json = serde_json::to_string(&orch.public_config()).unwrap();
    assert_no_secrets("PublicConfig JSON", &pub_json);
    let status_json = serde_json::to_string(&orch.status_snapshot(
        UpstreamHealthStatus::Ok,
        TrafficStats::default(),
        NOW_UNIX,
    ))
    .unwrap();
    assert_no_secrets("TelegramStatus JSON", &status_json);
}

// B3, B80, #1443, #1489: websocket-lanes считается не-CDN при выводе network_preset,
// а выключенные дополнительные эндпоинты не генерируют артефакты tproxy.
#[test]
fn b3_b80_websocket_lanes_non_cdn_inference_and_disabled_secondary_skipped() {
    let mut rt = FakeRuntime::with_persisted(TelegramConfig::default());
    let mut orch = TelegramOrchestrator::new(
        TelegramConfig::default(),
        OrchestratorOptions::new(dummy_secret()),
    );

    let mut primary = sample_endpoint("ep-1", "myrouter.keenetic.pro", 8084, 8086);
    primary.preset = None;
    primary.carrier_mode = Some(CarrierMode::WebSocketLanes);
    primary.is_cdn = false;

    let mut disabled_extra = sample_endpoint("ep-2", "off.example.com", 18084, 18086);
    disabled_extra.enabled = false;

    let cand = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        network_preset: None,
        carrier_mode: CarrierMode::WebSocketLanes,
        public_hostname: "myrouter.keenetic.pro".to_owned(),
        users: vec![sample_user("u1", "Alice", secret_a(), true)],
        endpoints: vec![primary, disabled_extra],
        ..TelegramConfig::default()
    };

    let mut fw = FakeFirewall::default();
    orch.apply_candidate("tx-wslanes", cand, &mut rt, &mut fw, NOW_UNIX)
        .expect("кандидат должен примениться");
    assert_eq!(orch.public_config().network_preset, Some(NetworkPreset::KeenDns));
    assert!(rt.artifacts.contains_key("config.json"));
    assert!(
        !rt.artifacts.contains_key("config_ep-2.json"),
        "выключенный второй эндпоинт не должен генерировать config_ep-2.json: {:?}",
        rt.artifacts.keys().collect::<Vec<_>>()
    );
}
