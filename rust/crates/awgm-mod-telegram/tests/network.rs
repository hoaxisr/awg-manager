//! Детерминированные офлайн-тесты сетевого runtime исходящих каналов (exec10):
//! диагностика `B36` на сценарных пробах и оркестрация пула `B35` на сценарных
//! подключениях. Сеть, процессы, таймеры и живые фикстуры не используются.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use awgm_mod_telegram::egress::{
    UPSTREAM_COOLDOWN_SECS, UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS,
    UPSTREAM_SINGLE_ATTEMPT_TIMEOUT_SECS, UpstreamSelectionPool,
};
use awgm_mod_telegram::network::{
    HealthProbes, PoolDialError, SystemProbes, TELEGRAM_DC_ADDR, UPSTREAM_HEALTH_TIMEOUT,
    check_upstream_health, dial_pool, dial_through_pool, parse_interface_flags,
    parse_literal_endpoint,
};
use awgm_mod_telegram::{
    SecretString, TelegramConfig, UpstreamHealthStatus, UpstreamKind, UpstreamSpec,
};

const SYNTH_PASSWORD: &str = "exec10-synthetic-password";

fn direct_spec(id: &str, device: &str, weight: u32, enabled: bool) -> UpstreamSpec {
    UpstreamSpec {
        id: id.to_owned(),
        kind: UpstreamKind::Direct,
        device: device.to_owned(),
        address: String::new(),
        username: String::new(),
        password: None,
        weight,
        enabled,
    }
}

fn socks5_spec(
    id: &str,
    address: &str,
    username: &str,
    password: Option<&str>,
    weight: u32,
    enabled: bool,
) -> UpstreamSpec {
    UpstreamSpec {
        id: id.to_owned(),
        kind: UpstreamKind::Socks5,
        device: String::new(),
        address: address.to_owned(),
        username: username.to_owned(),
        password: password.map(SecretString::new),
        weight,
        enabled,
    }
}

fn config_with_upstreams(upstreams: Vec<UpstreamSpec>) -> TelegramConfig {
    TelegramConfig {
        upstreams,
        ..TelegramConfig::default()
    }
}

fn test_target() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 10), 443))
}

#[derive(Default)]
struct ScriptedProbes {
    interface: BTreeMap<String, bool>,
    socks_endpoint: BTreeMap<String, bool>,
    dc: BTreeMap<String, bool>,
    calls: Vec<String>,
}

impl ScriptedProbes {
    fn new() -> Self {
        Self::default()
    }

    fn interface(mut self, device: &str, up: bool) -> Self {
        self.interface.insert(device.to_owned(), up);
        self
    }

    fn socks_endpoint(mut self, id: &str, up: bool) -> Self {
        self.socks_endpoint.insert(id.to_owned(), up);
        self
    }

    fn dc(mut self, id: &str, reachable: bool) -> Self {
        self.dc.insert(id.to_owned(), reachable);
        self
    }
}

impl HealthProbes for ScriptedProbes {
    fn interface_up(&mut self, device: &str) -> bool {
        self.calls.push(format!("interface:{device}"));
        self.interface.get(device).copied().unwrap_or(false)
    }

    fn socks_endpoint_up(&mut self, spec: &UpstreamSpec) -> bool {
        self.calls.push(format!("socks:{}", spec.id));
        self.socks_endpoint.get(&spec.id).copied().unwrap_or(false)
    }

    fn dc_reachable(&mut self, spec: &UpstreamSpec) -> bool {
        let kind = match spec.kind {
            UpstreamKind::Direct => "direct",
            UpstreamKind::Socks5 => "socks5",
        };
        self.calls
            .push(format!("dc:{}:{kind}:{}", spec.id, spec.device));
        self.dc.get(&spec.id).copied().unwrap_or(false)
    }
}

// Детерминированный разбор sysfs-флагов Linux (`0x1003`) и литеральных адресов без DNS.
#[test]
fn exec10_network_parses_prefixed_interface_flags_and_literal_endpoints() {
    assert_eq!(parse_interface_flags("0x1003"), Some(0x1003));
    assert_eq!(parse_interface_flags("0x1003\n"), Some(0x1003));
    assert_eq!(parse_interface_flags(" 0X1003 "), Some(0x1003));
    assert_eq!(parse_interface_flags("1003"), Some(0x1003));
    assert_eq!(parse_interface_flags("0x1002").map(|flags| flags & 0x1 != 0), Some(false));
    assert_eq!(parse_interface_flags("0x1043").map(|flags| flags & 0x1 != 0), Some(true));
    assert_eq!(parse_interface_flags("0x"), None);
    assert_eq!(parse_interface_flags(""), None);
    assert_eq!(parse_interface_flags("not-hex"), None);

    assert_eq!(
        parse_literal_endpoint(" 10.0.0.2:1080 "),
        Some("10.0.0.2:1080".parse().unwrap())
    );
    assert_eq!(
        parse_literal_endpoint("[::1]:1080"),
        Some("[::1]:1080".parse().unwrap())
    );
    assert_eq!(parse_literal_endpoint("proxy.example:1080"), None);
    assert_eq!(parse_literal_endpoint("localhost:1080"), None);
    assert_eq!(parse_literal_endpoint("10.0.0.2"), None);
    assert_eq!(parse_literal_endpoint(""), None);

    // Фабрика с целевым DC сохраняет прежний DC по умолчанию и допускает loopback-цель.
    assert_eq!(SystemProbes::default(), SystemProbes::with_target(TELEGRAM_DC_ADDR));
    let loopback: SocketAddr = "127.0.0.1:443".parse().unwrap();
    assert_ne!(SystemProbes::default(), SystemProbes::with_target(loopback));
}

// Пара к Go TestExec10Health_ConstantsAndRecovery: константы B36 и пропуск проверки в recovery.
#[test]
fn exec10_health_constants_and_recovery_preserve_cached_status() {
    assert_eq!(UPSTREAM_HEALTH_TIMEOUT, Duration::from_secs(2));
    assert_eq!(TELEGRAM_DC_ADDR.to_string(), "149.154.175.50:443");

    // Боевой адаптер отсекает некорректное имя интерфейса без обращения к сети/ФС.
    let mut system = SystemProbes::default();
    assert!(!system.interface_up("bad/name"));

    let cfg = config_with_upstreams(vec![direct_spec("u-ok", "nwg_ok", 1, true)]);
    let mut cached = UpstreamHealthStatus::Degraded;
    let mut probes = ScriptedProbes::new()
        .interface("nwg_ok", true)
        .dc("u-ok", true);

    assert_eq!(check_upstream_health(&cfg, true, &mut probes), None);
    assert_eq!(cached, UpstreamHealthStatus::Degraded);
    assert!(probes.calls.is_empty());

    if let Some(next) = check_upstream_health(&cfg, false, &mut probes) {
        cached = next;
    }
    assert_eq!(cached, UpstreamHealthStatus::Ok);
    assert_eq!(
        probes.calls,
        ["interface:nwg_ok", "dc:u-ok:direct:nwg_ok"]
    );
}

// Пара к Go TestExec10Health_DirectProbesAndClassification: direct-каналы, отказы DC/интерфейсов
// и отсутствие неявного прямого WAN при отказе настроенного интерфейса.
#[test]
fn exec10_health_direct_probes_and_classification() {
    let mixed = config_with_upstreams(vec![
        direct_spec("u-wan", "direct", 1, true),
        direct_spec("u-tun", "nwg_ok", 1, true),
    ]);

    let mut all_ok = ScriptedProbes::new()
        .interface("nwg_ok", true)
        .dc("u-wan", true)
        .dc("u-tun", true);
    assert_eq!(
        check_upstream_health(&mixed, false, &mut all_ok),
        Some(UpstreamHealthStatus::Ok)
    );
    assert_eq!(
        all_ok.calls,
        [
            "dc:u-wan:direct:",
            "interface:nwg_ok",
            "dc:u-tun:direct:nwg_ok"
        ]
    );

    let mut dc_fail = ScriptedProbes::new()
        .interface("nwg_ok", true)
        .dc("u-wan", true)
        .dc("u-tun", false);
    assert_eq!(
        check_upstream_health(&mixed, false, &mut dc_fail),
        Some(UpstreamHealthStatus::Degraded)
    );
    assert_eq!(
        dc_fail.calls,
        [
            "dc:u-wan:direct:",
            "interface:nwg_ok",
            "dc:u-tun:direct:nwg_ok"
        ]
    );

    // Отказ интерфейса пропускает проверку DC для этого канала и даёт degraded при живом соседе.
    let mut iface_fail = ScriptedProbes::new()
        .interface("nwg_ok", false)
        .dc("u-wan", true)
        .dc("u-tun", true);
    assert_eq!(
        check_upstream_health(&mixed, false, &mut iface_fail),
        Some(UpstreamHealthStatus::Degraded)
    );
    assert_eq!(
        iface_fail.calls,
        ["dc:u-wan:direct:", "interface:nwg_ok"]
    );

    // Единственный настроенный direct с лежащим интерфейсом: interface_down, никакого
    // неявного прямого WAN и вызова DC-пробы для отказавшего канала.
    let only_dev = config_with_upstreams(vec![direct_spec("u-tun", "nwg_bad", 1, true)]);
    let mut only_dev_fail = ScriptedProbes::new()
        .interface("nwg_bad", false)
        .dc("u-tun", true);
    assert_eq!(
        check_upstream_health(&only_dev, false, &mut only_dev_fail),
        Some(UpstreamHealthStatus::InterfaceDown)
    );
    assert_eq!(only_dev_fail.calls, ["interface:nwg_bad"]);

    // Единственный direct WAN: интерфейс исправен, но DC недоступен -> degraded, не interface_down.
    let only_wan = config_with_upstreams(vec![direct_spec("u-wan", "", 1, true)]);
    let mut wan_dc_fail = ScriptedProbes::new().dc("u-wan", false);
    assert_eq!(
        check_upstream_health(&only_wan, false, &mut wan_dc_fail),
        Some(UpstreamHealthStatus::Degraded)
    );
    assert_eq!(wan_dc_fail.calls, ["dc:u-wan:direct:"]);
}

// Пара к Go TestExec10Health_ConfigDefaultsAndDisabledUpstreams: пустой список upstreams
// берёт устройство из upstream_device, выключенные записи не пробуются.
#[test]
fn exec10_health_config_defaults_and_disabled_upstreams() {
    let default_dev = TelegramConfig {
        upstream_device: " nwg_ok ".to_owned(),
        ..TelegramConfig::default()
    };
    let mut probes = ScriptedProbes::new()
        .interface("nwg_ok", true)
        .dc("up-1", true);
    assert_eq!(
        check_upstream_health(&default_dev, false, &mut probes),
        Some(UpstreamHealthStatus::Ok)
    );
    assert_eq!(
        probes.calls,
        ["interface:nwg_ok", "dc:up-1:direct:nwg_ok"]
    );

    let default_wan = TelegramConfig {
        upstream_device: " direct ".to_owned(),
        ..TelegramConfig::default()
    };
    let mut probes = ScriptedProbes::new().dc("up-1", true);
    assert_eq!(
        check_upstream_health(&default_wan, false, &mut probes),
        Some(UpstreamHealthStatus::Ok)
    );
    assert_eq!(probes.calls, ["dc:up-1:direct:"]);

    let disabled = config_with_upstreams(vec![
        direct_spec("u-off", "nwg_off", 1, false),
        socks5_spec(
            "s-off",
            "10.0.0.2:1080",
            "tguser",
            Some(SYNTH_PASSWORD),
            1,
            false,
        ),
    ]);
    let mut probes = ScriptedProbes::new();
    assert_eq!(
        check_upstream_health(&disabled, false, &mut probes),
        Some(UpstreamHealthStatus::Ok)
    );
    assert!(probes.calls.is_empty());

    // Выключенный SOCKS5 не пробуется и не маскирует включённый direct.
    let mixed = config_with_upstreams(vec![
        socks5_spec(
            "s-off",
            "10.0.0.2:1080",
            "tguser",
            Some(SYNTH_PASSWORD),
            1,
            false,
        ),
        direct_spec("u-ok", "", 1, true),
    ]);
    let mut probes = ScriptedProbes::new().dc("u-ok", true);
    assert_eq!(
        check_upstream_health(&mixed, false, &mut probes),
        Some(UpstreamHealthStatus::Ok)
    );
    assert_eq!(probes.calls, ["dc:u-ok:direct:"]);
}

// Пара к Go TestExec10Health_DirectProbesAndClassification (SOCKS5-часть на сценарных пробах):
// SOCKS5 проверяется сначала по TCP-эндпоинту, затем по DC через этот же канал; прямого
// WAN вместо отказавшего SOCKS5 нет.
#[test]
fn exec10_health_socks_endpoint_and_dc_failures_never_fall_back_to_direct() {
    let socks_cfg = config_with_upstreams(vec![socks5_spec(
        "s5",
        "10.0.0.2:1080",
        "tguser",
        Some(SYNTH_PASSWORD),
        1,
        true,
    )]);

    let mut endpoint_down = ScriptedProbes::new()
        .socks_endpoint("s5", false)
        .dc("s5", true);
    assert_eq!(
        check_upstream_health(&socks_cfg, false, &mut endpoint_down),
        Some(UpstreamHealthStatus::InterfaceDown)
    );
    assert_eq!(endpoint_down.calls, ["socks:s5"]);

    let mut ok = ScriptedProbes::new()
        .socks_endpoint("s5", true)
        .dc("s5", true);
    assert_eq!(
        check_upstream_health(&socks_cfg, false, &mut ok),
        Some(UpstreamHealthStatus::Ok)
    );
    assert_eq!(ok.calls, ["socks:s5", "dc:s5:socks5:"]);

    let mut dc_down = ScriptedProbes::new()
        .socks_endpoint("s5", true)
        .dc("s5", false);
    assert_eq!(
        check_upstream_health(&socks_cfg, false, &mut dc_down),
        Some(UpstreamHealthStatus::Degraded)
    );
    assert_eq!(dc_down.calls, ["socks:s5", "dc:s5:socks5:"]);

    // Смешанный список: живой SOCKS5 и direct с лежащим интерфейсом -> degraded.
    let mixed_cfg = config_with_upstreams(vec![
        socks5_spec("s5-ok", "10.0.0.2:1080", "", None, 1, true),
        direct_spec("u-bad", "nwg_bad", 1, true),
    ]);
    let mut mixed = ScriptedProbes::new()
        .socks_endpoint("s5-ok", true)
        .dc("s5-ok", true)
        .interface("nwg_bad", false)
        .dc("u-bad", true);
    assert_eq!(
        check_upstream_health(&mixed_cfg, false, &mut mixed),
        Some(UpstreamHealthStatus::Degraded)
    );
    assert_eq!(
        mixed.calls,
        ["socks:s5-ok", "dc:s5-ok:socks5:", "interface:nwg_bad"]
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScriptedFailure;

#[derive(Default)]
struct ScriptedDial {
    results: BTreeMap<String, bool>,
    attempts: Vec<(String, SocketAddr, Duration)>,
}

impl ScriptedDial {
    fn new() -> Self {
        Self::default()
    }

    fn fail(mut self, id: &str) -> Self {
        self.results.insert(id.to_owned(), false);
        self
    }

    fn succeed(mut self, id: &str) -> Self {
        self.results.insert(id.to_owned(), true);
        self
    }

    fn attempt(
        &mut self,
        spec: &UpstreamSpec,
        target: SocketAddr,
        timeout: Duration,
    ) -> Result<String, ScriptedFailure> {
        self.attempts.push((spec.id.clone(), target, timeout));
        if self.results.get(&spec.id).copied().unwrap_or(false) {
            Ok(format!("connected:{}", spec.id))
        } else {
            Err(ScriptedFailure)
        }
    }

    fn attempted_ids(&self) -> Vec<&str> {
        self.attempts
            .iter()
            .map(|(id, _, _)| id.as_str())
            .collect()
    }
}

// Пара к Go TestExec10Dial_ContextCancellationBudgetAndNoFallback (Rust-эффекты попыток):
// упорядоченные попытки без повторов, бюджет 5 с/10 с, охлаждение после ошибок,
// сброс охлаждения успехом и отсутствие добавочного прямого WAN.
#[test]
fn exec10_dial_ordered_attempts_budget_failures_and_no_implicit_direct_fallback() {
    let now = 1_795_000_000i64;
    let target = test_target();
    let upstreams = vec![
        direct_spec("u1", "direct", 1, true),
        socks5_spec(
            "u2",
            "10.0.0.2:1080",
            "tguser",
            Some(SYNTH_PASSWORD),
            1,
            true,
        ),
        direct_spec("u3", "nwg_ok", 1, true),
        direct_spec("u-off", "nwg_off", 1, false),
    ];
    let mut pool = UpstreamSelectionPool::new(&upstreams);
    assert_eq!(pool.len(), 3);
    assert_eq!(
        pool.per_attempt_timeout_secs(),
        UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS
    );

    let mut dial = ScriptedDial::new().fail("u1").fail("u2").succeed("u3");
    let result = dial_through_pool(
        &mut pool,
        target,
        now,
        |_| 0,
        || false,
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    );
    assert_eq!(result, Ok("connected:u3".to_owned()));
    assert_eq!(dial.attempted_ids(), ["u1", "u2", "u3"]);
    assert!(dial.attempts.iter().all(|(_, addr, timeout)| {
        *addr == target && *timeout == Duration::from_secs(UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS)
    }));
    assert_eq!(
        pool.entries()[0].cooldown_until_secs(),
        Some(now + UPSTREAM_COOLDOWN_SECS)
    );
    assert_eq!(
        pool.entries()[1].cooldown_until_secs(),
        Some(now + UPSTREAM_COOLDOWN_SECS)
    );
    assert_eq!(pool.entries()[2].cooldown_until_secs(), None);

    // Все SOCKS5-каналы недоступны: ошибка без попытки прямого канала up-1/direct.
    let socks_only = vec![
        socks5_spec(
            "s1",
            "10.0.0.2:1080",
            "tguser",
            Some(SYNTH_PASSWORD),
            1,
            true,
        ),
        socks5_spec(
            "s2",
            "10.0.0.3:1080",
            "tguser",
            Some(SYNTH_PASSWORD),
            1,
            true,
        ),
    ];
    let mut pool = UpstreamSelectionPool::new(&socks_only);
    let mut dial = ScriptedDial::new()
        .fail("s1")
        .fail("s2")
        .succeed("up-1")
        .succeed("direct");
    let err = dial_through_pool(
        &mut pool,
        target,
        now,
        |_| 0,
        || false,
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    )
    .expect_err("все SOCKS5-каналы должны завершиться ошибкой");
    assert_eq!(
        err,
        PoolDialError::AllAttemptsFailed {
            attempts: 2,
            last_upstream_id: "s2".to_owned(),
        }
    );
    assert_eq!(dial.attempted_ids(), ["s1", "s2"]);
    assert_eq!(
        pool.entries()[0].cooldown_until_secs(),
        Some(now + UPSTREAM_COOLDOWN_SECS)
    );
    assert_eq!(
        pool.entries()[1].cooldown_until_secs(),
        Some(now + UPSTREAM_COOLDOWN_SECS)
    );
    let text = err.to_string();
    assert!(!text.contains(SYNTH_PASSWORD));
    assert!(!text.contains("tguser"));

    // Один канал: бюджет попытки 10 с.
    let mut single = UpstreamSelectionPool::new(&[direct_spec("only", "", 1, true)]);
    let mut dial = ScriptedDial::new().fail("only");
    let err = dial_through_pool(
        &mut single,
        target,
        now,
        |_| 0,
        || false,
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    )
    .expect_err("единственный канал недоступен");
    assert_eq!(
        err,
        PoolDialError::AllAttemptsFailed {
            attempts: 1,
            last_upstream_id: "only".to_owned(),
        }
    );
    assert_eq!(
        dial.attempts[0].2,
        Duration::from_secs(UPSTREAM_SINGLE_ATTEMPT_TIMEOUT_SECS)
    );
    assert_eq!(dial.attempted_ids(), ["only"]);
}

// Низкоуровневый слой не разрешает имя SOCKS5-хоста (вне бюджета попытки) и не
// подставляет прямой канал: такой канал сразу считается неуспешной попыткой.
#[test]
fn exec10_dial_rejects_non_literal_socks_proxy_without_dns_or_fallback() {
    let now = 1_795_000_000i64;
    let mut pool = UpstreamSelectionPool::new(&[socks5_spec(
        "s-host",
        "proxy.invalid:1080",
        "tguser",
        Some(SYNTH_PASSWORD),
        1,
        true,
    )]);
    let err = dial_pool(&mut pool, test_target(), now, |_| 0)
        .expect_err("имя хоста SOCKS5 обязано отклоняться без DNS");
    assert_eq!(
        err,
        PoolDialError::AllAttemptsFailed {
            attempts: 1,
            last_upstream_id: "s-host".to_owned(),
        }
    );
    assert_eq!(
        pool.entries()[0].cooldown_until_secs(),
        Some(now + UPSTREAM_COOLDOWN_SECS)
    );
    assert!(!err.to_string().contains(SYNTH_PASSWORD));
}

// Взвешенный порядок из egress.rs передаётся в попытки без изменений.
#[test]
fn exec10_dial_uses_weighted_order_from_selection_pool() {
    let now = 1_795_000_000i64;
    let target = test_target();
    let mut pool = UpstreamSelectionPool::new(&[
        direct_spec("light", "", 1, true),
        direct_spec("heavy", "", 3, true),
    ]);
    let mut picks = [2u64, 0].into_iter();
    let mut seen_totals = Vec::new();
    let mut dial = ScriptedDial::new().fail("heavy").succeed("light");
    let result = dial_through_pool(
        &mut pool,
        target,
        now,
        |total| {
            seen_totals.push(total);
            picks.next().unwrap_or(0)
        },
        || false,
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    );
    assert_eq!(result, Ok("connected:light".to_owned()));
    assert_eq!(seen_totals, [4, 1]);
    assert_eq!(dial.attempted_ids(), ["heavy", "light"]);
    assert_eq!(
        pool.entries()[1].cooldown_until_secs(),
        Some(now + UPSTREAM_COOLDOWN_SECS)
    );
    assert_eq!(pool.entries()[0].cooldown_until_secs(), None);
}

// Охлаждение сохраняется между вызовами пула: исправный канал идёт раньше охлаждающегося,
// успех сбрасывает охлаждение, истекшее охлаждение возвращает канал в исправные.
#[test]
fn exec10_dial_cooldown_orders_healthy_first_and_recovers_on_success() {
    let now = 1_795_000_000i64;
    let target = test_target();
    let mut pool = UpstreamSelectionPool::new(&[
        direct_spec("u1", "", 1, true),
        direct_spec("u2", "nwg_ok", 1, true),
        direct_spec("u-off", "nwg_off", 1, false),
    ]);
    assert_eq!(pool.len(), 2);

    let mut dial = ScriptedDial::new().fail("u1").succeed("u2");
    let result = dial_through_pool(
        &mut pool,
        target,
        now,
        |_| 0,
        || false,
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    );
    assert_eq!(result, Ok("connected:u2".to_owned()));
    assert_eq!(dial.attempted_ids(), ["u1", "u2"]);
    assert_eq!(
        pool.entries()[0].cooldown_until_secs(),
        Some(now + UPSTREAM_COOLDOWN_SECS)
    );
    assert_eq!(pool.entries()[1].cooldown_until_secs(), None);

    // Второй вызов: исправный u2 первым, охлаждающийся u1 — после него; успех u1 сбрасывает ожидание.
    let mut dial = ScriptedDial::new().fail("u2").succeed("u1");
    let result = dial_through_pool(
        &mut pool,
        target,
        now + 5,
        |_| 0,
        || false,
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    );
    assert_eq!(result, Ok("connected:u1".to_owned()));
    assert_eq!(dial.attempted_ids(), ["u2", "u1"]);
    assert_eq!(pool.entries()[0].cooldown_until_secs(), None);
    assert_eq!(
        pool.entries()[1].cooldown_until_secs(),
        Some(now + 5 + UPSTREAM_COOLDOWN_SECS)
    );

    // При now+20 охлаждение u1 истекло, а u2 ещё охлаждается до now+25.
    let mut dial = ScriptedDial::new().succeed("u1");
    let result = dial_through_pool(
        &mut pool,
        target,
        now + 20,
        |_| 0,
        || false,
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    );
    assert_eq!(result, Ok("connected:u1".to_owned()));
    assert_eq!(dial.attempted_ids(), ["u1"]);
    assert_eq!(pool.entries()[0].cooldown_until_secs(), None);
    assert_eq!(
        pool.entries()[1].cooldown_until_secs(),
        Some(now + 5 + UPSTREAM_COOLDOWN_SECS)
    );
}

// Отмена до первой попытки, после ошибки и между попытками: без сети и без охлаждения
// отменённой попытки, с возвратом последней ошибки как в Go DialContext.
#[test]
fn exec10_dial_cancellation_before_attempts_and_after_failure() {
    let now = 1_795_000_000i64;
    let target = test_target();
    let upstreams = [direct_spec("u1", "", 1, true), direct_spec("u2", "", 1, true)];

    let mut pool = UpstreamSelectionPool::new(&upstreams);
    let mut dial = ScriptedDial::new().succeed("u1");
    let err = dial_through_pool(
        &mut pool,
        target,
        now,
        |_| 0,
        || true,
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    )
    .expect_err("отмена до попытки обязана вернуть ошибку");
    assert_eq!(err, PoolDialError::Cancelled);
    assert!(dial.attempts.is_empty());
    assert!(
        pool.entries()
            .iter()
            .all(|entry| entry.cooldown_until_secs().is_none())
    );

    // Отмена после ошибки первой попытки: последняя ошибка, охлаждение не ставится.
    let mut pool = UpstreamSelectionPool::new(&upstreams);
    let mut dial = ScriptedDial::new().fail("u1").succeed("u2");
    let mut checks = 0usize;
    let err = dial_through_pool(
        &mut pool,
        target,
        now,
        |_| 0,
        || {
            let call = checks;
            checks += 1;
            call >= 1
        },
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    )
    .expect_err("отмена после ошибки обязана вернуть последнюю ошибку");
    assert_eq!(
        err,
        PoolDialError::AllAttemptsFailed {
            attempts: 1,
            last_upstream_id: "u1".to_owned(),
        }
    );
    assert_eq!(dial.attempted_ids(), ["u1"]);
    assert_eq!(pool.entries()[0].cooldown_until_secs(), None);

    // Отмена между попытками: ошибка u1 уже поставила охлаждение, u2 не пробуется.
    let mut pool = UpstreamSelectionPool::new(&upstreams);
    let mut dial = ScriptedDial::new().fail("u1").succeed("u2");
    let mut checks = 0usize;
    let err = dial_through_pool(
        &mut pool,
        target,
        now,
        |_| 0,
        || {
            let call = checks;
            checks += 1;
            call >= 2
        },
        |spec, addr, timeout| dial.attempt(spec, addr, timeout),
    )
    .expect_err("отмена между попытками обязана вернуть последнюю ошибку");
    assert_eq!(
        err,
        PoolDialError::AllAttemptsFailed {
            attempts: 1,
            last_upstream_id: "u1".to_owned(),
        }
    );
    assert_eq!(dial.attempted_ids(), ["u1"]);
    assert_eq!(
        pool.entries()[0].cooldown_until_secs(),
        Some(now + UPSTREAM_COOLDOWN_SECS)
    );
    assert_eq!(pool.entries()[1].cooldown_until_secs(), None);
}
