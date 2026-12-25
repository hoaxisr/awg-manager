//! Модуль Telegram для AWG Manager 3.0.
//!
//! Содержит чистую валидацию и отрисовку конфигураций MTProto и веб-прокси Telegram,
//! модель пользователей и статистики, исходящие каналы (egress), политики адресов,
//! разбор и генерацию WAN-файрвола, поэтапную оркестрацию применения кандидата,
//! восстановления последнего рабочего состояния и исполнимую событийную оркестрацию
//! со свежими снимками ядра (`startup`, `connected`, `iface.changed`, `tunnel.changed`,
//! `tunnel.deleted`), разделение прав и публичных представлений статуса от явной выдачи
//! клиентских ссылок с защитой от утечки секретов.
//!
//! Библиотека включает TCP, SOCKS5, загрузку файлов и HTTP-ретранслятор
//! TProxy с клиентскими сессиями и WebSocket. TLS завершается перед модулем.
//! Интеграция с core.sock, awgm-store и публикациями KeenDNS выполняется отдельно.

pub mod api;
pub mod executor;
pub mod log;
pub mod module;
pub mod service;

pub mod address;
pub mod candidate;
pub mod config;
pub mod egress;
pub mod events;
pub mod ports;
pub mod procport;
pub mod secret;
pub mod users;
pub mod views;
pub mod wan_firewall;
pub mod wizard;

pub use address::{
    AddressError, AddressFinding, AddressFindingCode, DEFAULT_EFFECTIVE_TLS_DOMAIN, DirectHost,
    KeenDnsPolicyContext, MAX_BASE_PATH_LENGTH, PolicySeverity, effective_tls_domain,
    evaluate_direct_host_policy, is_cloud_keendns_host, is_keendns_cloud_hostname,
    is_private_or_cgnat_ip, is_private_or_cgnat_ip_str, is_same_loopback_upstream,
    parse_loopback_http_upstream, parse_loopback_socket_addr, split_public_hostnames,
    validate_base_path, validate_direct_host, validate_public_hostnames, validate_tls_domain,
    validate_tproxy_hostname, wire_base,
};
pub use candidate::{
    CandidateApplyReport, CandidateError, CandidateHandle, CandidateStagePhase, FactoryResetReport,
    MAX_CANDIDATE_TX_ID_LEN, MAX_ENDPOINT_ID_LEN, OrchestratorOptions, PartialEffects,
    RecoveryReport, RenderedEndpointArtifact, RollbackReport, RuntimeRunningState,
    StagedCandidateSummary, StagedWebArtifacts, StartConvergenceReport, TelegramOrchestrator,
    TelegramRuntimeActions, UserEditReport, default_reset_config, is_valid_candidate_tx_id,
    redact_secrets_from_message,
};
pub use config::{
    CURRENT_SCHEMA_VERSION, CarrierMode, ConfigError, ConfigPatch, DEFAULT_BACKEND,
    LOW_RAM_THRESHOLD_MB, MAX_CARRIER_BATCH_BYTES, MAX_FRAME_PAYLOAD_BYTES,
    MIN_CARRIER_BATCH_BYTES, NetworkPreset, PresetSpec, ProfileLimits, RenderedLimitsOverride,
    RenderedMtProtoConfig, RenderedProfileEntry, RenderedProfilesDocument, RenderedTimeouts,
    RenderedTproxyConfig, Scenario, TelegramConfig, TproxyLimits, TproxyTimeouts,
    ValidatedTproxyConfig, ValidatedTproxyProfile, WebProxyEndpoint, apply_config_patch,
    constrain_tproxy_limits_for_ram_mb, effective_endpoint_carrier_mode, infer_endpoint_preset,
    render_endpoint_profiles, render_endpoint_profiles_json, render_endpoint_tproxy_config,
    render_endpoint_tproxy_config_json, render_mtproto_config, resolve_preset_spec,
    validate_tproxy_config_json, validate_tproxy_profiles_json,
};
pub use egress::{
    EgressError, EgressOption, EgressOptionKind, EgressOptionState, FIRC_ROUTER_RETIRED_MESSAGE,
    LEGACY_EGRESS_LABEL, MAX_UPSTREAM_DEVICE_LEN, PublicUpstreamSpec, ResolvedEgress,
    TunnelSnapshot, UpstreamHealthStatus, UpstreamKind, UpstreamProbeOutcome, UpstreamSpec,
    classify_upstream_health, is_firc_router_egress, is_legacy_egress, list_egress_options,
    normalize_upstreams, preserve_upstream_passwords, resolve_egress,
    should_validate_egress_on_transition, validate_enabled_upstreams_reachability,
    validate_upstreams,
};
pub use events::{
    CoreCandidateApplyReport, CoreDependency, CoreEvent, CoreEventError, CoreEventOutcome,
    CoreEventReport, CoreExecutionEnv, CoreFactoryResetReport, CoreIngressError,
    CoreInterfaceSnapshot, CoreRecoveryReport, CoreResourceInvalidation, CoreStartOutcome,
    CoreStartReport, CoreTunnelView, CoreUninstallReport, ExplicitIngressRevokeReason,
    FetchValidationContext, FetchedCoreState, IfaceHookKind, LocalFetchToken,
    ResolvedEgressSnapshot, StaleFetchReason, TelegramCoreBridge, TelegramResourceKey,
    resolve_upstreams_from_fetched, validate_fetched_core_state,
    validate_tunnel_interface_linkage,
};
pub use ports::{
    DEFAULT_ADMIN_PORT, DEFAULT_DIRECT_PORT, DEFAULT_ENDPOINT_LISTEN_PORT, DEFAULT_LISTEN_PORT,
    DEFAULT_RAW_PORT, DIRECT_PORT_MAX, DIRECT_PORT_MIN, PortError, PortPolicy, ReservedPort,
    opens_direct_wan_anew, validate_direct_port, validate_direct_port_transition,
    validate_ports_and_upstreams,
};
pub use procport::{
    AddrMatch, DEFAULT_PROC_ROOT, PortOccupancy, PortOwner, ProcPortError, ProcPortProbe,
    ProcfsPortProbe, SocketProto, collect_listener_inodes, parse_listen_host_port,
};
pub use secret::{
    MtProtoSecret, SecretError, SecretString, mask_secret, validate_dummy_secret,
    validate_tproxy_profile_secret,
};
pub use users::{
    DEFAULT_LEGACY_GRACE_SECS, EntropySource, MAX_USER_ID_LEN, PublicTelegramUser, TelegramUser,
    UpdateUserOptions, UserError, create_user, delete_user, format_rfc3339_utc, is_legacy_expired,
    parse_rfc3339_utc, reconcile_expired_legacy, revoke_legacy_secret, rotate_secret, update_user,
    validate_user_id,
};
pub use views::{
    BridgeCapabilityProvider, ExplicitRevealGrant, IngressRouteClaim, ModuleCapability,
    MtProtoStats, OperationKind, OperationSecurityPolicy, PublicConfig, REVEAL_CACHE_CONTROL,
    REVEAL_PRAGMA, RevealError, RevealResponse, RuntimeSnapshot, TelegramStatus,
    TproxyMetricsSnapshot, TrafficStats, UserReveal, WebProxyLink, WebProxyStatusLink,
    build_status_web_proxy_links, desired_ingress_route_claims, required_core_capabilities,
    resolve_reveal_target, reveal_user_links, security_policy_for,
};
pub use wan_firewall::{
    CommandOutput, DEFAULT_DIRECT_WAN_HOOK_NAME, DEFAULT_IPTABLES_BIN, DEFAULT_NETFILTER_DIR,
    DIRECT_WAN_HOOK_MARKER, DIRECT_WAN_RULE_LABEL, DIRECT_WAN_SYNC_ENV, DirectCommand,
    DirectPortTransitionError, DirectPortTransitionReport, DirectRuntimeController,
    DirectRuntimeState, DirectWanFirewallState, NO_CHAIN_ADVICE_MESSAGE,
    SystemCommandRunner, WanCommandRunner, WanFirewallError, WanFirewallLayout,
    WanFirewallManager, WanFirewallProbeInput, WanFirewallSync, WanFirewallSyncOutcome,
    apply_direct_port_transition, converge_direct_on_start, desired_direct_wan_target,
    direct_chain_accepts_tcp_port, inspect_wan_firewall_state, is_allowed_direct_wan_interface,
    is_iptables_no_such_chain, is_owned_direct_wan_hook_content, is_owned_direct_wan_hook_name,
    parse_public_wan_ifaces, plan_wan_rule_deletions, reconcile_direct_wan,
    render_direct_wan_hook, teardown_direct_wan,
};
pub use wizard::{
    CdnProfile, CdnProfileId, DesiredTelegramConfig, DnsRecordSuggestion, MAX_WIZARD_BODY_BYTES,
    VerificationCheck, VerificationStatus, WizardDesiredRequest, WizardError,
    WizardPreflightContext, WizardPreflightReport, evaluate_direct_host_verify_checks,
    evaluate_direct_wan_preflight_check, evaluate_wan_firewall_verify_check,
    evaluate_wizard_preflight, list_cdn_profiles, overall_verification_status, suggest_dns_record,
    validate_wizard_desired,
};
pub mod tproxy_files;
pub mod dial;
pub mod network;
pub mod tproxy_runtime;
pub mod relay_frame;
pub mod relay_http;
pub mod relay_manager;
pub mod relay_service;
pub mod relay_session;
pub mod relay_token;
pub mod relay_types;
pub mod mtproto_spec;
pub mod relay_web;
pub mod relay_ws;
