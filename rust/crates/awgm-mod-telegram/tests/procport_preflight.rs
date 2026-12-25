//! Тесты read-only `/proc`-адаптера занятости портов (`internal/procport`) и
//! предварительной проверки мастера `evaluate_wizard_preflight` (`B96`, `B97`).
//!
//! Важно: ни один тест в этом файле не обращается к живому системному `/proc` хоста —
//! все файловые проверки выполняются исключительно на синтетических временных фикстурах.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_mod_telegram::*;

// Эталонные таблицы из Go `internal/procport/listener_match_linux_test.go`.
const UDP_V4_LOOPBACK_9000: &str = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
  123: 0100007F:2328 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 30111 2 00000000 0
";

const UDP_V4_WILDCARD_9000: &str = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
  124: 00000000:2328 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 30222 2 00000000 0
";

const UDP6_ANY_9000: &str = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
  125: 00000000000000000000000000000000:2328 00000000000000000000000000000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 30333 2 00000000 0
";

const UDP6_MAPPED_LOOPBACK_9000: &str = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
  126: 0000000000000000FFFF00000100007F:2328 00000000000000000000000000000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 30444 2 00000000 0
";

const TCP_V4_LOOPBACK_9000: &str = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
  1: 0100007F:2328 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 40111 1 00000000 100 0 0 10 0
  2: 0100007F:2329 0100007F:9C40 01 00000000:00000000 00:00000000 00000000     0        0 40112 1 00000000 20 4 30 10 -1
";

const TCP_HEADER: &str =
    "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

struct TempProcDir(PathBuf);

impl TempProcDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = base.join(format!("awgm-tg-proc-{tag}-{pid}-{ts}-{n}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("не удалось создать временный каталог {}: {err}", dir.display()),
            }
        }
        panic!("не удалось подобрать уникальный временный каталог без коллизии");
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempProcDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_table(proc_root: &Path, name: &str, content: &str) {
    let net_dir = proc_root.join("net");
    fs::create_dir_all(&net_dir).unwrap();
    fs::write(net_dir.join(name), content).unwrap();
}

fn tcp_listen_row(slot: u32, hex_ip: &str, port: u16, inode: &str) -> String {
    format!(
        "  {slot}: {hex_ip}:{port:04X} 00000000:0000 0A 00000000:00000000 00:00000000 00000000 0 0 {inode} 1 00000000 100 0 0 10 0\n"
    )
}

#[derive(Default)]
struct RecordingProbe {
    responses: BTreeMap<(String, u16, SocketProto), Result<PortOccupancy, ProcPortError>>,
    calls: Mutex<Vec<(String, u16, SocketProto)>>,
}

impl RecordingProbe {
    fn set_response(
        &mut self,
        host: &str,
        port: u16,
        proto: SocketProto,
        resp: Result<PortOccupancy, ProcPortError>,
    ) {
        self.responses.insert((host.to_owned(), port, proto), resp);
    }

    fn set_free(&mut self, host: &str, port: u16) {
        self.set_response(
            host,
            port,
            SocketProto::Tcp,
            Ok(PortOccupancy {
                proto: SocketProto::Tcp,
                host: host.to_owned(),
                port,
                open: false,
                inodes: Vec::new(),
                owners: Vec::new(),
                unaccounted_inodes: Vec::new(),
            }),
        );
    }

    fn set_occupied(&mut self, host: &str, port: u16, owners: Vec<PortOwner>) {
        self.set_response(
            host,
            port,
            SocketProto::Tcp,
            Ok(PortOccupancy {
                proto: SocketProto::Tcp,
                host: host.to_owned(),
                port,
                open: true,
                inodes: vec![format!("9{port}")],
                owners,
                unaccounted_inodes: Vec::new(),
            }),
        );
    }

    fn recorded_calls(&self) -> Vec<(String, u16, SocketProto)> {
        self.calls.lock().unwrap().clone()
    }
}

impl ProcPortProbe for RecordingProbe {
    fn inspect(
        &self,
        host: &str,
        port: u16,
        proto: SocketProto,
    ) -> Result<PortOccupancy, ProcPortError> {
        self.calls
            .lock()
            .unwrap()
            .push((host.to_owned(), port, proto));
        if let Some(resp) = self.responses.get(&(host.to_owned(), port, proto)) {
            return resp.clone();
        }
        Ok(PortOccupancy {
            proto,
            host: host.to_owned(),
            port,
            open: false,
            inodes: Vec::new(),
            owners: Vec::new(),
            unaccounted_inodes: Vec::new(),
        })
    }
}

fn valid_dual_request() -> WizardDesiredRequest {
    WizardDesiredRequest {
        scenario: Scenario::Dual,
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        tls_domain: "ya.ru".to_owned(),
        listen_port: 8085,
        public_domain: "tg.example.com".to_owned(),
        connection_way: "cdn".to_owned(),
        cdn_profile: Some(CdnProfileId::CdnGet),
        carrier_mode: None,
        upstream_device: String::new(),
        keendns_label: String::new(),
        keendns_mode: String::new(),
    }
}

// B96: эталонные векторы Go `internal/procport` (LE/BE IPv4, IPv6 v4-mapped, wildcard, TCP 0A vs 01, ParseListenHostPort).
#[test]
fn b96_go_parity_addr_match_and_parse_listen_host_port() {
    assert_eq!(
        parse_listen_host_port("127.0.0.1:9000", "127.0.0.1"),
        Some(("127.0.0.1".to_owned(), 9000))
    );
    assert_eq!(
        parse_listen_host_port("0.0.0.0:56002", "0.0.0.0"),
        Some(("0.0.0.0".to_owned(), 56002))
    );
    assert_eq!(
        parse_listen_host_port(":8085", "127.0.0.1"),
        Some(("127.0.0.1".to_owned(), 8085))
    );
    assert_eq!(
        parse_listen_host_port("localhost:2398", "0.0.0.0"),
        Some(("127.0.0.1".to_owned(), 2398))
    );
    assert_eq!(
        parse_listen_host_port("[::]:8443", "127.0.0.1"),
        Some(("::".to_owned(), 8443))
    );
    assert_eq!(parse_listen_host_port("", "127.0.0.1"), None);
    assert_eq!(parse_listen_host_port("127.0.0.1:0", "127.0.0.1"), None);
    assert_eq!(parse_listen_host_port("127.0.0.1:70000", "127.0.0.1"), None);

    assert_eq!(SocketProto::parse("TCP"), Some(SocketProto::Tcp));
    assert_eq!(SocketProto::parse("udp"), Some(SocketProto::Udp));
    assert_eq!(SocketProto::parse("sctp"), None);

    assert_eq!(
        AddrMatch::parse("127.0.0.1", 0),
        Err(ProcPortError::InvalidPort { port: 0 })
    );
    assert!(matches!(
        AddrMatch::parse("fe80::1", 9000),
        Err(ProcPortError::UnsupportedHost { .. })
    ));

    // Векторы `TestCollectListenerInodesFindsLoopbackAndWildcard`.
    let cases = [
        ("v4 loopback", UDP_V4_LOOPBACK_9000, "127.0.0.1", "30111"),
        ("v4 wildcard по запросу loopback", UDP_V4_WILDCARD_9000, "127.0.0.1", "30222"),
        ("v6 :: по запросу loopback", UDP6_ANY_9000, "127.0.0.1", "30333"),
        ("v6 v4-mapped loopback", UDP6_MAPPED_LOOPBACK_9000, "127.0.0.1", "30444"),
        ("v4 loopback по запросу 0.0.0.0", UDP_V4_LOOPBACK_9000, "0.0.0.0", "30111"),
        ("localhost нормализуется в 127.0.0.1", UDP_V4_LOOPBACK_9000, "localhost", "30111"),
    ];
    for (name, table, host, want_inode) in cases {
        let matcher = AddrMatch::parse(host, 9000).unwrap();
        let inodes = collect_listener_inodes(table, SocketProto::Udp, &matcher);
        assert!(
            inodes.contains(want_inode),
            "{name}: ожидался inode {want_inode}, получено {inodes:?}"
        );
    }

    // Векторы `TestCollectListenerInodesSkipsOtherPortsAndStates`.
    let m_other_port = AddrMatch::parse("127.0.0.1", 9001).unwrap();
    assert!(collect_listener_inodes(UDP_V4_LOOPBACK_9000, SocketProto::Udp, &m_other_port).is_empty());

    let m_other_ip = AddrMatch::parse("192.168.1.1", 9000).unwrap();
    assert!(collect_listener_inodes(UDP_V4_LOOPBACK_9000, SocketProto::Udp, &m_other_ip).is_empty());

    // TCP: только 0A (LISTEN); 01 (ESTABLISHED) не считается слушателем.
    assert!(collect_listener_inodes(TCP_V4_LOOPBACK_9000, SocketProto::Tcp, &m_other_port).is_empty());
    let m_tcp_9000 = AddrMatch::parse("127.0.0.1", 9000).unwrap();
    let tcp_inodes = collect_listener_inodes(TCP_V4_LOOPBACK_9000, SocketProto::Tcp, &m_tcp_9000);
    assert_eq!(tcp_inodes.len(), 1);
    assert!(tcp_inodes.contains("40111"));

    // Векторы `TestAddrMatchAcceptsBigEndianForm` (mips).
    assert!(m_tcp_9000.matches("7F000001:2328"));
    assert!(m_tcp_9000.matches("00000000000000000000FFFF7F000001:2328"));
    assert!(m_tcp_9000.matches("0100007f:2328"));
}

// B96: закрытый отказ на отсутствующих/сломанных таблицах и fd, и допустимость отсутствия tcp6/udp6.
#[test]
fn b96_procfs_fixture_fail_closed_and_ipv4_only_tables() {
    assert!(matches!(
        ProcfsPortProbe::with_root(""),
        Err(ProcPortError::InvalidProcRoot { .. })
    ));
    assert!(matches!(
        ProcfsPortProbe::with_root("bad/../proc"),
        Err(ProcPortError::InvalidProcRoot { .. })
    ));

    // Отсутствующий корень procfs -> закрытый отказ.
    let missing_tmp = TempProcDir::new("missing");
    let missing_root = missing_tmp.path().join("does-not-exist");
    let missing_probe = ProcfsPortProbe::with_root(&missing_root).unwrap();
    assert!(matches!(
        missing_probe.inspect("0.0.0.0", 8443, SocketProto::Tcp),
        Err(ProcPortError::ProcReadFailed { .. })
    ));

    // IPv4-only ядро: /proc/net/tcp есть, /proc/net/tcp6 отсутствует -> порт свободен (не ошибка).
    let ipv4_only = TempProcDir::new("ipv4only");
    write_table(ipv4_only.path(), "tcp", TCP_HEADER);
    let ipv4_probe = ProcfsPortProbe::with_root(ipv4_only.path()).unwrap();
    let free = ipv4_probe.inspect("0.0.0.0", 8443, SocketProto::Tcp).unwrap();
    assert!(!free.open);
    assert!(free.inodes.is_empty());
    assert!(free.owners.is_empty());

    // Отсутствие обязательной таблицы udp -> закрытый отказ.
    assert!(matches!(
        ipv4_probe.inspect("0.0.0.0", 8443, SocketProto::Udp),
        Err(ProcPortError::ProcReadFailed { .. })
    ));

    // Сломанная таблица tcp6 (каталог вместо файла) -> закрытый отказ.
    fs::create_dir_all(ipv4_only.path().join("net").join("tcp6")).unwrap();
    assert!(matches!(
        ipv4_probe.inspect("0.0.0.0", 8443, SocketProto::Tcp),
        Err(ProcPortError::ProcReadFailed { .. })
    ));

    // Сломанная таблица tcp (каталог вместо файла) -> закрытый отказ.
    let broken_tcp = TempProcDir::new("broken-tcp");
    fs::create_dir_all(broken_tcp.path().join("net").join("tcp")).unwrap();
    let broken_probe = ProcfsPortProbe::with_root(broken_tcp.path()).unwrap();
    assert!(matches!(
        broken_probe.inspect("0.0.0.0", 8443, SocketProto::Tcp),
        Err(ProcPortError::ProcReadFailed { .. })
    ));

    // Неподдерживаемый адрес (fe80::1) -> закрытый отказ.
    assert!(matches!(
        ipv4_probe.inspect("fe80::1", 8443, SocketProto::Tcp),
        Err(ProcPortError::UnsupportedHost { .. })
    ));

    // Занятый сокет без видимых PID (неизвестный владелец) -> open=true, unaccounted_inodes не пуст.
    let orphan = TempProcDir::new("orphan");
    let mut table = String::from(TCP_HEADER);
    table.push_str(&tcp_listen_row(1, "00000000", 8443, "50001"));
    write_table(orphan.path(), "tcp", &table);
    let orphan_probe = ProcfsPortProbe::with_root(orphan.path()).unwrap();
    let occ = orphan_probe.inspect("0.0.0.0", 8443, SocketProto::Tcp).unwrap();
    assert!(occ.open);
    assert_eq!(occ.inodes, vec!["50001"]);
    assert!(occ.owners.is_empty());
    assert_eq!(occ.unaccounted_inodes, vec!["50001"]);
    assert!(occ.has_unknown_owner());
    assert!(!occ.is_exclusively_owned_by(4242));

    // Сломанный /proc/<pid>/fd (обычный файл вместо каталога, ENOTDIR) -> закрытый отказ.
    let pid_dir = orphan.path().join("777");
    fs::create_dir_all(&pid_dir).unwrap();
    fs::write(pid_dir.join("fd"), "not-a-dir").unwrap();
    assert!(matches!(
        orphan_probe.inspect("0.0.0.0", 8443, SocketProto::Tcp),
        Err(ProcPortError::ProcReadFailed { .. })
    ));

    // Обычный файл внутри /proc/<pid>/fd/3 (не симлинк -> read_link даёт ошибку) -> закрытый отказ.
    fs::remove_file(pid_dir.join("fd")).unwrap();
    fs::create_dir_all(pid_dir.join("fd")).unwrap();
    fs::write(pid_dir.join("fd").join("3"), "not-a-symlink").unwrap();
    assert!(matches!(
        orphan_probe.inspect("0.0.0.0", 8443, SocketProto::Tcp),
        Err(ProcPortError::ProcReadFailed { .. })
    ));
}

// B96 (`TestPreflightEngine_InvalidDirectPortSkipsDuplicateConflict`):
// при невалидном прямом порте /proc-проверка прямого порта не выполняется и конфликт не дублируется.
#[test]
fn b96_preflight_invalid_direct_port_skips_duplicate_conflict() {
    let policy = PortPolicy::module_internal();
    let current = TelegramConfig::default();
    let ctx = WizardPreflightContext::new(&current, 4242, &policy);

    // 1. direct_port = 443 (< 1024), при этом в /proc порт 443 занят чужим PID 9999.
    let mut req_low = valid_dual_request();
    req_low.direct_port = 443;
    let mut probe_low = RecordingProbe::default();
    probe_low.set_occupied(
        "0.0.0.0",
        443,
        vec![PortOwner {
            pid: 9999,
            comm: "nginx".to_owned(),
        }],
    );

    let report_low = evaluate_wizard_preflight(&req_low, &ctx, &probe_low);
    assert!(!report_low.can_proceed);
    assert!(report_low.has_warnings);

    let wan_chk = report_low
        .checks
        .iter()
        .find(|c| c.id == "port_direct_wan")
        .unwrap();
    assert_eq!(wan_chk.status, VerificationStatus::Warning);

    let direct_checks: Vec<&VerificationCheck> = report_low
        .checks
        .iter()
        .filter(|c| c.id == "port_direct")
        .collect();
    assert_eq!(direct_checks.len(), 1);
    assert_eq!(direct_checks[0].status, VerificationStatus::Blocked);
    assert!(
        direct_checks[0].message.contains("1024"),
        "ожидалась ошибка диапазона, а не дублирующий конфликт PID: {}",
        direct_checks[0].message
    );
    assert!(!direct_checks[0].message.contains("9999"));
    assert!(
        !probe_low
            .recorded_calls()
            .iter()
            .any(|(_, port, _)| *port == 443),
        "невалидный direct_port 443 не должен опрашиваться в /proc"
    );

    // 2. direct_port = 8085 (зарезервирован политикой и совпадает с listen_port = 8085):
    // port_direct блокируется как Reserved, port_collision не дублируется, 0.0.0.0:8085 не опрашивается.
    let mut req_reserved = valid_dual_request();
    req_reserved.direct_port = 8085;
    req_reserved.listen_port = 8085;
    let mut probe_res = RecordingProbe::default();
    probe_res.set_free("127.0.0.1", 8085);

    let report_res = evaluate_wizard_preflight(&req_reserved, &ctx, &probe_res);
    assert!(!report_res.can_proceed);
    assert!(
        !report_res.checks.iter().any(|c| c.id == "port_collision"),
        "для уже невалидного direct_port не должен дублироваться port_collision"
    );
    assert!(
        !probe_res
            .recorded_calls()
            .iter()
            .any(|(host, port, _)| host == "0.0.0.0" && *port == 8085),
        "невалидный direct_port 8085 не должен опрашиваться через /proc на 0.0.0.0"
    );
}

// B96, B97: изоляция собственного PID по текущему активному порту роли,
// чужой/совместный/неизвестный владелец, fail-closed, recovery_required, cdn_http и облачный KeenDNS.
#[test]
fn b96_preflight_pid_isolation_ownership_fail_closed_and_scenarios() {
    let policy = PortPolicy::module_internal();
    let own_pid = 4242;

    let active_dual = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_port: 8443,
        listen_port: 8085,
        backend: "127.0.0.1:2398".to_owned(),
        ..TelegramConfig::default()
    };

    // 1. Собственный PID на всех текущих активных портах -> Ok, can_proceed=true.
    let mut own_probe = RecordingProbe::default();
    let own_owner = vec![PortOwner {
        pid: own_pid,
        comm: "awgm-mod-tg".to_owned(),
    }];
    own_probe.set_occupied("0.0.0.0", 8443, own_owner.clone());
    own_probe.set_occupied("127.0.0.1", 8085, own_owner.clone());
    own_probe.set_occupied("127.0.0.1", 8084, own_owner.clone());
    own_probe.set_occupied("127.0.0.1", 2398, own_owner.clone());

    let ctx_active = WizardPreflightContext::new(&active_dual, own_pid, &policy);
    let ok_report = evaluate_wizard_preflight(&valid_dual_request(), &ctx_active, &own_probe);
    assert!(ok_report.can_proceed, "checks: {:?}", ok_report.checks);
    assert!(!ok_report.has_warnings);
    assert_eq!(ok_report.overall_status, VerificationStatus::Ok);

    // 2. Собственный PID на ДРУГОМ порту (9443 != текущий 8443) -> Blocked!
    let mut req_new_direct = valid_dual_request();
    req_new_direct.direct_port = 9443;
    own_probe.set_occupied("0.0.0.0", 9443, own_owner.clone());
    let moved_report = evaluate_wizard_preflight(&req_new_direct, &ctx_active, &own_probe);
    assert!(!moved_report.can_proceed);
    let direct_chk = moved_report
        .checks
        .iter()
        .find(|c| c.id == "port_direct")
        .unwrap();
    assert_eq!(direct_chk.status, VerificationStatus::Blocked);

    // 3. Собственный PID на порту 8443 при выключенном сервисе (enabled=false) -> Blocked!
    let disabled_cfg = TelegramConfig {
        enabled: false,
        scenario: Scenario::Dual,
        direct_port: 8443,
        listen_port: 8085,
        ..TelegramConfig::default()
    };
    let ctx_disabled = WizardPreflightContext::new(&disabled_cfg, own_pid, &policy);
    let disabled_report =
        evaluate_wizard_preflight(&valid_dual_request(), &ctx_disabled, &own_probe);
    assert!(!disabled_report.can_proceed);
    assert_eq!(
        disabled_report
            .checks
            .iter()
            .find(|c| c.id == "port_direct")
            .unwrap()
            .status,
        VerificationStatus::Blocked
    );

    // 4. Собственный PID при переключении из cdn_http в dual (ранее direct был выключен) -> Blocked!
    let active_cdn_only = TelegramConfig {
        enabled: true,
        scenario: Scenario::CdnHttp,
        direct_port: 8443,
        listen_port: 8085,
        ..TelegramConfig::default()
    };
    let ctx_cdn_only = WizardPreflightContext::new(&active_cdn_only, own_pid, &policy);
    let switched_report =
        evaluate_wizard_preflight(&valid_dual_request(), &ctx_cdn_only, &own_probe);
    assert!(!switched_report.can_proceed);
    assert_eq!(
        switched_report
            .checks
            .iter()
            .find(|c| c.id == "port_direct")
            .unwrap()
            .status,
        VerificationStatus::Blocked
    );

    // 5. own_pid == 0 не даёт исключения даже на текущем активном порту.
    let ctx_zero_pid = WizardPreflightContext::new(&active_dual, 0, &policy);
    let zero_pid_report =
        evaluate_wizard_preflight(&valid_dual_request(), &ctx_zero_pid, &own_probe);
    assert!(!zero_pid_report.can_proceed);

    // 6. Совместный сокет (own_pid + чужой PID) -> Blocked!
    let mut shared_probe = RecordingProbe::default();
    shared_probe.set_occupied(
        "0.0.0.0",
        8443,
        vec![
            PortOwner {
                pid: own_pid,
                comm: "awgm-mod-tg".to_owned(),
            },
            PortOwner {
                pid: 7777,
                comm: "foreign-helper".to_owned(),
            },
        ],
    );
    let shared_report =
        evaluate_wizard_preflight(&valid_dual_request(), &ctx_active, &shared_probe);
    assert!(!shared_report.can_proceed);
    let shared_chk = shared_report
        .checks
        .iter()
        .find(|c| c.id == "port_direct")
        .unwrap();
    assert_eq!(shared_chk.status, VerificationStatus::Blocked);
    assert!(shared_chk.message.contains("7777"));

    // 7. Два inode на порту: один принадлежит own_pid, второй без владельца -> Blocked!
    let mut partial_probe = RecordingProbe::default();
    partial_probe.set_response(
        "0.0.0.0",
        8443,
        SocketProto::Tcp,
        Ok(PortOccupancy {
            proto: SocketProto::Tcp,
            host: "0.0.0.0".to_owned(),
            port: 8443,
            open: true,
            inodes: vec!["9001".to_owned(), "9002".to_owned()],
            owners: own_owner,
            unaccounted_inodes: vec!["9002".to_owned()],
        }),
    );
    let partial_report =
        evaluate_wizard_preflight(&valid_dual_request(), &ctx_active, &partial_probe);
    assert!(!partial_report.can_proceed);
    assert_eq!(
        partial_report
            .checks
            .iter()
            .find(|c| c.id == "port_direct")
            .unwrap()
            .status,
        VerificationStatus::Blocked
    );

    // 8. Ошибка чтения /proc -> закрытый отказ (Blocked).
    let mut err_probe = RecordingProbe::default();
    err_probe.set_response(
        "0.0.0.0",
        8443,
        SocketProto::Tcp,
        Err(ProcPortError::ProcReadFailed {
            path: "/fake/proc/net/tcp".to_owned(),
            detail: "permission denied".to_owned(),
        }),
    );
    let err_report = evaluate_wizard_preflight(&valid_dual_request(), &ctx_active, &err_probe);
    assert!(!err_report.can_proceed);
    assert_eq!(
        err_report
            .checks
            .iter()
            .find(|c| c.id == "port_direct")
            .unwrap()
            .status,
        VerificationStatus::Blocked
    );

    // 9. recovery_required -> Blocked.
    let mut ctx_recovery = WizardPreflightContext::new(&active_dual, own_pid, &policy);
    ctx_recovery.recovery_required = true;
    ctx_recovery.recovery_reason = "незавершённый журнал";
    let free_probe = RecordingProbe::default();
    let rec_report = evaluate_wizard_preflight(&valid_dual_request(), &ctx_recovery, &free_probe);
    assert!(!rec_report.can_proceed);
    assert!(rec_report.checks.iter().any(|c| {
        c.id == "recovery_required"
            && c.status == VerificationStatus::Blocked
            && c.message.contains("незавершённый журнал")
    }));

    // 10. CdnHttp: пропускает проверки прямого порта даже при невалидном req.direct_port,
    // и разрешает облачный KeenDNS в public_domain.
    let cdn_req = WizardDesiredRequest {
        scenario: Scenario::CdnHttp,
        direct_port: 443,
        listen_port: 8085,
        public_domain: "tg.myrouter.keenetic.pro".to_owned(),
        connection_way: "cdn".to_owned(),
        cdn_profile: Some(CdnProfileId::CdnGet),
        ..WizardDesiredRequest::default()
    };
    let cdn_probe = RecordingProbe::default();
    let cdn_report = evaluate_wizard_preflight(&cdn_req, &ctx_active, &cdn_probe);
    assert!(cdn_report.can_proceed, "checks: {:?}", cdn_report.checks);
    assert_eq!(
        cdn_report
            .checks
            .iter()
            .find(|c| c.id == "port_direct_wan")
            .unwrap()
            .status,
        VerificationStatus::NotApplicable
    );
    assert!(!cdn_report.checks.iter().any(|c| c.id == "port_direct"));
    assert!(!cdn_probe.recorded_calls().iter().any(|(_, p, _)| *p == 443));

    // 11. Облачный KeenDNS в direct_host блокируется (`B97`), приватный/CGNAT даёт Warning.
    let cloud_kd = KeenDnsPolicyContext {
        state: "supported".to_owned(),
        access_mode: "cloud".to_owned(),
        base_fqdn: "myrouter.keenetic.pro".to_owned(),
        wan_address: "100.64.10.2".to_owned(),
        wan_private: true,
    };
    let addrs: Vec<IpAddr> = vec!["100.64.10.2".parse().unwrap()];
    let mut ctx_cloud = WizardPreflightContext::new(&active_dual, own_pid, &policy);
    ctx_cloud.keendns = Some(&cloud_kd);
    let mut req_cloud_direct = valid_dual_request();
    req_cloud_direct.direct_host = "tg.myrouter.keenetic.pro".to_owned();
    let cloud_report = evaluate_wizard_preflight(&req_cloud_direct, &ctx_cloud, &free_probe);
    assert!(!cloud_report.can_proceed);
    assert!(cloud_report.checks.iter().any(|c| {
        c.id == "CloudKeenDnsForbidden" && c.status == VerificationStatus::Blocked
    }));

    let mut req_cgnat = valid_dual_request();
    req_cgnat.direct_host = "100.64.10.2".to_owned();
    ctx_cloud.direct_host_addrs = &addrs;
    let cgnat_report = evaluate_wizard_preflight(&req_cgnat, &ctx_cloud, &free_probe);
    assert!(cgnat_report.can_proceed);
    assert!(cgnat_report.has_warnings);
    assert_eq!(cgnat_report.overall_status, VerificationStatus::Warning);

    // Отчёт сериализуется в JSON без секретов.
    let json = serde_json::to_string(&cgnat_report).unwrap();
    assert!(!json.contains("secret"));
}

// B96: сквозная проверка реального `ProcfsPortProbe` на изолированной Unix-фикстуре procfs
// с симлинками `/proc/<pid>/fd/* -> socket:[inode]` (без обращения к системному `/proc`).
#[cfg(unix)]
#[test]
fn b96_procfs_unix_fixture_e2e_owners_shared_sockets_and_preflight() {
    use std::os::unix::fs::symlink;

    fn add_proc_socket_fd(proc_root: &Path, pid: u32, comm: &str, fd_num: u32, target: &str) {
        let pid_dir = proc_root.join(pid.to_string());
        let fd_dir = pid_dir.join("fd");
        fs::create_dir_all(&fd_dir).unwrap();
        fs::write(pid_dir.join("comm"), format!("{comm}\n")).unwrap();
        symlink(target, fd_dir.join(fd_num.to_string())).unwrap();
    }

    let tmp = TempProcDir::new("unix-e2e");
    let root = tmp.path();

    // Поддельные таблицы:
    // - 8443 на 0.0.0.0 (inode 60001) — собственный PID 4242
    // - 8085 на 127.0.0.1 LE (inode 60002) — собственный PID 4242
    // - 8084 на 127.0.0.1 BE (inode 60003) — собственный PID 4242
    // - 2398 на :: в tcp6 (inode 60004) — собственный PID 4242
    // - 443  на 0.0.0.0 (inode 60099) — чужой PID 9001 (для проверки отсутствия дубликата при невалидном порту)
    let mut tcp = String::from(TCP_HEADER);
    tcp.push_str(&tcp_listen_row(1, "00000000", 8443, "60001"));
    tcp.push_str(&tcp_listen_row(2, "0100007F", 8085, "60002"));
    tcp.push_str(&tcp_listen_row(3, "7F000001", 8084, "60003"));
    tcp.push_str(&tcp_listen_row(4, "00000000", 443, "60099"));
    // ESTABLISHED (01) на 9443 — не должен считаться занятым слушателем.
    tcp.push_str(
        "  5: 00000000:24E3 0100007F:9C40 01 00000000:00000000 00:00000000 00000000 0 0 60088 1 00000000 20 4 30 10 -1\n",
    );
    write_table(root, "tcp", &tcp);

    let mut tcp6 = String::from(TCP_HEADER);
    tcp6.push_str(&tcp_listen_row(
        1,
        "00000000000000000000000000000000",
        2398,
        "60004",
    ));
    write_table(root, "tcp6", &tcp6);

    add_proc_socket_fd(root, 4242, "awgm-mod-tg", 3, "socket:[60001]");
    add_proc_socket_fd(root, 4242, "awgm-mod-tg", 4, "socket:[60002]");
    add_proc_socket_fd(root, 4242, "awgm-mod-tg", 5, "socket:[60003]");
    add_proc_socket_fd(root, 4242, "awgm-mod-tg", 6, "socket:[60004]");
    add_proc_socket_fd(root, 4242, "awgm-mod-tg", 7, "/dev/null");
    add_proc_socket_fd(root, 9001, "nginx", 3, "socket:[60099]");

    let probe = ProcfsPortProbe::with_root(root).unwrap();

    // ESTABLISHED-строка на 9443 не считается занятым слушателем.
    let free_9443 = probe.inspect("0.0.0.0", 9443, SocketProto::Tcp).unwrap();
    assert!(!free_9443.open);

    // Все 4 активных порта принадлежат исключительно PID 4242.
    let active_cfg = TelegramConfig {
        enabled: true,
        scenario: Scenario::Dual,
        direct_port: 8443,
        listen_port: 8085,
        backend: "127.0.0.1:2398".to_owned(),
        ..TelegramConfig::default()
    };
    let policy = PortPolicy::module_internal();
    let ctx = WizardPreflightContext::new(&active_cfg, 4242, &policy);

    let ok_report = evaluate_wizard_preflight(&valid_dual_request(), &ctx, &probe);
    assert!(ok_report.can_proceed, "checks: {:?}", ok_report.checks);
    assert_eq!(ok_report.overall_status, VerificationStatus::Ok);

    // Невалидный direct_port = 443: несмотря на чужой nginx на 443 в /proc, конфликт не дублируется.
    let mut bad_direct_req = valid_dual_request();
    bad_direct_req.direct_port = 443;
    let bad_direct_report = evaluate_wizard_preflight(&bad_direct_req, &ctx, &probe);
    assert!(!bad_direct_report.can_proceed);
    let port_direct_checks: Vec<&VerificationCheck> = bad_direct_report
        .checks
        .iter()
        .filter(|c| c.id == "port_direct")
        .collect();
    assert_eq!(port_direct_checks.len(), 1);
    assert!(!port_direct_checks[0].message.contains("nginx"));
    assert!(!port_direct_checks[0].message.contains("9001"));

    // Наследованный сокет (fork): чужой PID 5555 делит inode 60001 с own_pid 4242 -> Blocked!
    add_proc_socket_fd(root, 5555, "child-leak", 9, "socket:[60001]");
    let occ_shared = probe.inspect("0.0.0.0", 8443, SocketProto::Tcp).unwrap();
    assert_eq!(occ_shared.owners.len(), 2);
    assert!(!occ_shared.is_exclusively_owned_by(4242));
    let shared_report = evaluate_wizard_preflight(&valid_dual_request(), &ctx, &probe);
    assert!(!shared_report.can_proceed);
    let shared_chk = shared_report
        .checks
        .iter()
        .find(|c| c.id == "port_direct")
        .unwrap();
    assert_eq!(shared_chk.status, VerificationStatus::Blocked);
    assert!(shared_chk.message.contains("5555"));
    assert!(shared_chk.message.contains("child-leak"));

    // Удаляем 5555 и ломаем /proc/8888/fd (файл вместо каталога) -> закрытый отказ,
    // даже несмотря на то что own_pid 4242 держит inode 60001.
    fs::remove_dir_all(root.join("5555")).unwrap();
    let broken_pid_dir = root.join("8888");
    fs::create_dir_all(&broken_pid_dir).unwrap();
    fs::write(broken_pid_dir.join("fd"), "broken").unwrap();

    assert!(matches!(
        probe.inspect("0.0.0.0", 8443, SocketProto::Tcp),
        Err(ProcPortError::ProcReadFailed { .. })
    ));
    let fail_closed_report = evaluate_wizard_preflight(&valid_dual_request(), &ctx, &probe);
    assert!(!fail_closed_report.can_proceed);
    assert_eq!(
        fail_closed_report
            .checks
            .iter()
            .find(|c| c.id == "port_direct")
            .unwrap()
            .status,
        VerificationStatus::Blocked
    );
}
