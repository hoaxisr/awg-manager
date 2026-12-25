//! Офлайн-тесты жизненного цикла слушателей `tproxy` (`B12`, `B23`, `B31`, `B42`,
//! `B43`, `B78`–`B80`, `B83`).
//!
//! Только чистые и in-memory сценарии: реальные сокеты, файловый ввод-вывод,
//! переменные окружения, потоки и таймеры не используются.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::rc::Rc;

use awgm_mod_telegram::tproxy_runtime::{
    PRIMARY_ENDPOINT_ID, SystemTcpIo, TproxyApplyReport, TproxyEndpointInput, TproxyIo,
    TproxyListenerRole, TproxyRuntime, TproxyRuntimeError,
};
use awgm_mod_telegram::{RenderedEndpointArtifact, StagedWebArtifacts};

#[derive(Debug, Clone, PartialEq, Eq)]
struct MemStream {
    payload: String,
}

struct MemListenerState {
    addr: SocketAddr,
    queue: VecDeque<MemStream>,
}

#[derive(Default)]
struct MemState {
    next_id: usize,
    listeners: BTreeMap<usize, MemListenerState>,
    events: Vec<String>,
    failing_binds: BTreeMap<SocketAddr, String>,
}

impl MemState {
    fn open_addrs(&self) -> BTreeSet<SocketAddr> {
        self.listeners.values().map(|l| l.addr).collect()
    }

    fn id_for_addr(&self, addr: SocketAddr) -> Option<usize> {
        self.listeners
            .iter()
            .find_map(|(id, l)| (l.addr == addr).then_some(*id))
    }

    fn push_conn(&mut self, addr: SocketAddr, payload: &str) {
        let id = self.id_for_addr(addr).expect("listener must be open");
        self.listeners
            .get_mut(&id)
            .expect("listener state")
            .queue
            .push_back(MemStream {
                payload: payload.to_owned(),
            });
    }

    fn close_externally(&mut self, addr: SocketAddr) -> bool {
        let Some(id) = self.id_for_addr(addr) else {
            return false;
        };
        self.listeners.remove(&id);
        self.events.push(format!("external-close {addr}"));
        true
    }
}

struct MemListener {
    id: usize,
}

#[derive(Clone, Default)]
struct MemoryIo {
    state: Rc<RefCell<MemState>>,
}

impl MemoryIo {
    fn new() -> Self {
        Self::default()
    }

    fn fail_bind(&self, addr: SocketAddr, reason: &str) {
        self.state
            .borrow_mut()
            .failing_binds
            .insert(addr, reason.to_owned());
    }

    fn clear_fail_bind(&self, addr: SocketAddr) {
        self.state.borrow_mut().failing_binds.remove(&addr);
    }

    fn open_addrs(&self) -> BTreeSet<SocketAddr> {
        self.state.borrow().open_addrs()
    }

    fn events(&self) -> Vec<String> {
        self.state.borrow().events.clone()
    }

    fn push_connection(&self, addr: SocketAddr, payload: &str) {
        self.state.borrow_mut().push_conn(addr, payload);
    }

    fn external_close(&self, addr: SocketAddr) -> bool {
        self.state.borrow_mut().close_externally(addr)
    }
}

impl TproxyIo for MemoryIo {
    type Listener = MemListener;
    type Stream = MemStream;

    fn bind_loopback(&mut self, addr: SocketAddr) -> Result<MemListener, String> {
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err("listener must be a numeric loopback with non-zero port".to_owned());
        }
        let mut state = self.state.borrow_mut();
        if let Some(reason) = state.failing_binds.get(&addr) {
            return Err(reason.clone());
        }
        if state.open_addrs().contains(&addr) {
            return Err("address already in use".to_owned());
        }
        let id = state.next_id;
        state.next_id += 1;
        state.listeners.insert(
            id,
            MemListenerState {
                addr,
                queue: VecDeque::new(),
            },
        );
        state.events.push(format!("bind {addr} #{id}"));
        Ok(MemListener { id })
    }

    fn listener_local_addr(&self, listener: &MemListener) -> Result<SocketAddr, String> {
        self.state
            .borrow()
            .listeners
            .get(&listener.id)
            .map(|l| l.addr)
            .ok_or_else(|| "listener closed".to_owned())
    }

    fn accept(&mut self, listener: &MemListener) -> Result<Option<MemStream>, String> {
        let mut state = self.state.borrow_mut();
        let Some(entry) = state.listeners.get_mut(&listener.id) else {
            return Err("listener closed".to_owned());
        };
        Ok(entry.queue.pop_front())
    }

    fn close(&mut self, listener: MemListener) {
        let mut state = self.state.borrow_mut();
        if state.listeners.remove(&listener.id).is_some() {
            state.events.push(format!("close #{}", listener.id));
        } else {
            state
                .events
                .push(format!("close-missing #{}", listener.id));
        }
    }
}

const KEY_A: [u8; 32] = [0x11; 32];
const KEY_B: [u8; 32] = [0x22; 32];
const KEY_ASCII: &[u8; 32] = b"SECRET-TOKEN-KEY-0123456789ABCDE";

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn ids(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn input(endpoint_id: &str, listen: u16, admin: Option<u16>) -> TproxyEndpointInput {
    TproxyEndpointInput::new(endpoint_id, addr(listen), admin.map(addr), KEY_A)
}

fn artifact(
    endpoint_id: &str,
    is_primary: bool,
    config_json: &str,
    profiles_json: &str,
) -> RenderedEndpointArtifact {
    let (config_file_name, profiles_file_name) = if is_primary {
        ("config.json".to_owned(), "profiles.json".to_owned())
    } else {
        (
            format!("config_{endpoint_id}.json"),
            format!("profiles_{endpoint_id}.json"),
        )
    };
    RenderedEndpointArtifact {
        endpoint_id: endpoint_id.to_owned(),
        is_primary,
        config_file_name,
        profiles_file_name,
        config_json: config_json.to_owned(),
        profiles_json: profiles_json.to_owned(),
    }
}

fn staged(endpoints: Vec<RenderedEndpointArtifact>) -> StagedWebArtifacts {
    StagedWebArtifacts {
        endpoints,
        obsolete_file_names: Vec::new(),
    }
}

fn all_addrs(addresses: &[u16]) -> BTreeSet<SocketAddr> {
    addresses.iter().map(|port| addr(*port)).collect()
}

#[test]
fn b78_b79_b80_apply_binds_primary_and_extra_and_hands_off_streams() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let artifacts = staged(vec![
        artifact("primary", true, "{\"cfg\":\"primary-v1\"}", "{\"profiles\":\"primary-v1\"}"),
        artifact("extra", false, "{\"cfg\":\"extra-v1\"}", "{\"profiles\":\"extra-v1\"}"),
    ]);

    let report = rt.apply(&inputs, &artifacts).expect("apply must succeed");
    assert_eq!(report.started, ids(&["primary", "extra"]));
    assert!(report.restarted.is_empty());
    assert!(report.profiles_updated.is_empty());
    assert!(report.unchanged.is_empty());
    assert!(report.removed.is_empty());
    assert_eq!(rt.generation(), 1);
    assert!(rt.is_primary_running());
    rt.check_primary_ready().expect("primary must be ready");
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081, 18082, 18083]));
    assert_eq!(
        io.events(),
        vec![
            format!("bind {} #0", addr(18080)),
            format!("bind {} #1", addr(18081)),
            format!("bind {} #2", addr(18082)),
            format!("bind {} #3", addr(18083)),
        ]
    );

    let primary = rt.endpoint("primary").expect("primary snapshot");
    assert_eq!(primary.endpoint_id(), PRIMARY_ENDPOINT_ID);
    assert!(primary.is_primary());
    assert_eq!(primary.revision(), 1);
    assert_eq!(primary.listen_addr(), addr(18080));
    assert_eq!(primary.admin_addr(), Some(addr(18081)));
    assert_eq!(primary.config_json(), "{\"cfg\":\"primary-v1\"}");
    assert_eq!(primary.profiles_json(), "{\"profiles\":\"primary-v1\"}");
    let extra = rt.endpoint("extra").expect("extra snapshot");
    assert!(!extra.is_primary());
    assert_eq!(extra.listen_addr(), addr(18082));
    assert_eq!(extra.admin_addr(), Some(addr(18083)));
    assert_eq!(rt.running_endpoints().len(), 2);

    io.push_connection(addr(18080), "web-primary");
    let accepted = rt
        .try_accept("primary", TproxyListenerRole::Web)
        .expect("accept must not fail")
        .expect("pending web connection");
    assert_eq!(accepted.endpoint.endpoint_id(), "primary");
    assert_eq!(accepted.endpoint.config_json(), "{\"cfg\":\"primary-v1\"}");
    assert_eq!(accepted.role, TproxyListenerRole::Web);
    assert_eq!(
        accepted.stream,
        MemStream {
            payload: "web-primary".to_owned()
        }
    );
    assert!(
        rt.try_accept("primary", TproxyListenerRole::Web)
            .expect("empty accept")
            .is_none()
    );

    io.push_connection(addr(18083), "admin-extra");
    let mut handed = Vec::new();
    let handled = rt
        .accept_with("extra", TproxyListenerRole::Admin, &mut |accepted| {
            handed.push((
                accepted.endpoint.endpoint_id().to_owned(),
                accepted.role,
                accepted.stream.payload,
            ));
        })
        .expect("handoff must not fail");
    assert!(handled);
    assert_eq!(
        handed,
        vec![(
            "extra".to_owned(),
            TproxyListenerRole::Admin,
            "admin-extra".to_owned()
        )]
    );
    let handled_again = rt
        .accept_with("extra", TproxyListenerRole::Admin, &mut |_| {})
        .expect("empty handoff");
    assert!(!handled_again);
    assert!(matches!(
        rt.try_accept("missing", TproxyListenerRole::Web),
        Err(TproxyRuntimeError::UnknownEndpoint { .. })
    ));
}

#[test]
fn b78_b106_apply_with_unchanged_bytes_keeps_listeners_and_revisions() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let artifacts = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p"),
        artifact("extra", false, "cfg-e", "prof-e"),
    ]);
    rt.apply(&inputs, &artifacts).expect("initial apply");
    let events = io.events();

    let report = rt.apply(&inputs, &artifacts).expect("repeat apply");
    assert_eq!(report.unchanged, ids(&["primary", "extra"]));
    assert!(report.started.is_empty());
    assert!(report.restarted.is_empty());
    assert!(report.profiles_updated.is_empty());
    assert!(report.removed.is_empty());
    assert_eq!(io.events(), events, "no binds or closes allowed");
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081, 18082, 18083]));
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 1);
    assert_eq!(rt.endpoint("extra").expect("extra").revision(), 1);
    assert_eq!(rt.generation(), 2);
    rt.check_primary_ready().expect("still ready");
}

#[test]
fn b78_profiles_only_change_hot_updates_snapshot_without_rebinding() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let first = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p-v1"),
        artifact("extra", false, "cfg-e", "prof-e"),
    ]);
    rt.apply(&inputs, &first).expect("initial apply");
    let events = io.events();

    let second = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p-v2"),
        artifact("extra", false, "cfg-e", "prof-e"),
    ]);
    let report = rt.apply(&inputs, &second).expect("profiles update");
    assert_eq!(report.profiles_updated, ids(&["primary"]));
    assert_eq!(report.unchanged, ids(&["extra"]));
    assert!(report.started.is_empty());
    assert!(report.restarted.is_empty());
    assert!(report.removed.is_empty());
    assert_eq!(io.events(), events, "profile hot update must not rebind");

    let primary = rt.endpoint("primary").expect("primary");
    assert_eq!(primary.revision(), 2);
    assert_eq!(primary.config_json(), "cfg-p");
    assert_eq!(primary.profiles_json(), "prof-p-v2");
    assert_eq!(rt.endpoint("extra").expect("extra").revision(), 1);

    io.push_connection(addr(18080), "after-hot-update");
    let accepted = rt
        .try_accept("primary", TproxyListenerRole::Web)
        .expect("accept")
        .expect("pending");
    assert_eq!(accepted.endpoint.profiles_json(), "prof-p-v2");
    assert_eq!(accepted.stream.payload, "after-hot-update");
}

#[test]
fn b78_config_or_token_change_restarts_state_without_rebinding_same_addresses() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let inputs = vec![input("primary", 18080, Some(18081))];
    let first = staged(vec![artifact("primary", true, "cfg-p-v1", "prof-p")]);
    rt.apply(&inputs, &first).expect("initial apply");
    let events = io.events();

    let mut token_changed = inputs.clone();
    token_changed[0].token_key = KEY_B.to_vec();
    let report = rt.apply(&token_changed, &first).expect("token change");
    assert_eq!(report.restarted, ids(&["primary"]));
    assert!(report.started.is_empty());
    assert!(report.unchanged.is_empty());
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 2);
    assert_eq!(io.events(), events, "same addresses must be reused");

    let second = staged(vec![artifact("primary", true, "cfg-p-v2", "prof-p")]);
    let report = rt.apply(&token_changed, &second).expect("config change");
    assert_eq!(report.restarted, ids(&["primary"]));
    let primary = rt.endpoint("primary").expect("primary");
    assert_eq!(primary.revision(), 3);
    assert_eq!(primary.config_json(), "cfg-p-v2");
    assert_eq!(io.events(), events, "same addresses must be reused");

    let report = rt.restart().expect("forced restart");
    assert_eq!(report.restarted, ids(&["primary"]));
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 4);
    assert_eq!(io.events(), events, "forced restart reuses same sockets");

    let report = rt.apply(&token_changed, &second).expect("no-op apply");
    assert_eq!(report.unchanged, ids(&["primary"]));
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 4);
}

#[test]
fn b83_changed_addresses_bind_new_listeners_before_closing_old() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let artifacts = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p"),
        artifact("extra", false, "cfg-e-v1", "prof-e"),
    ]);
    rt.apply(&inputs, &artifacts).expect("initial apply");
    let events_before = io.events().len();

    let moved = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18092, Some(18093)),
    ];
    let updated = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p"),
        artifact("extra", false, "cfg-e-v2", "prof-e"),
    ]);
    let report = rt.apply(&moved, &updated).expect("rebind extra");
    assert_eq!(report.restarted, ids(&["extra"]));
    assert_eq!(report.unchanged, ids(&["primary"]));
    assert!(report.started.is_empty());
    assert!(report.removed.is_empty());

    let new_events = io.events()[events_before..].to_vec();
    assert_eq!(
        new_events,
        vec![
            format!("bind {} #4", addr(18092)),
            format!("bind {} #5", addr(18093)),
            "close #2".to_owned(),
            "close #3".to_owned(),
        ],
        "new listeners must be bound before old ones are closed"
    );
    assert_eq!(
        io.open_addrs(),
        all_addrs(&[18080, 18081, 18092, 18093])
    );
    let extra = rt.endpoint("extra").expect("extra");
    assert_eq!(extra.revision(), 2);
    assert_eq!(extra.listen_addr(), addr(18092));
    assert_eq!(extra.admin_addr(), Some(addr(18093)));
    assert_eq!(extra.config_json(), "cfg-e-v2");
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 1);
    assert!(!io.events().iter().any(|e| e.starts_with("close-missing")));
}

#[test]
fn b83_partial_address_change_reuses_unchanged_listener_and_preserves_on_error() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let base_inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let base_artifacts = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p"),
        artifact("extra", false, "cfg-e", "prof-e"),
    ]);
    rt.apply(&base_inputs, &base_artifacts).expect("baseline");

    // Меняется только admin первичного: web #0 переиспользуется.
    let mut admin_only = base_inputs.clone();
    admin_only[0] = input("primary", 18080, Some(18091));
    let before = io.events().len();
    let report = rt
        .apply(&admin_only, &base_artifacts)
        .expect("admin-only change");
    assert_eq!(report.restarted, ids(&["primary"]));
    assert_eq!(report.unchanged, ids(&["extra"]));
    assert_eq!(
        io.events()[before..].to_vec(),
        vec![
            format!("bind {} #4", addr(18091)),
            "close #1".to_owned(),
        ]
    );
    assert_eq!(
        rt.endpoint("primary").expect("primary").admin_addr(),
        Some(addr(18091))
    );
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 2);
    assert_eq!(rt.endpoint("extra").expect("extra").revision(), 1);
    assert_eq!(
        io.open_addrs(),
        all_addrs(&[18080, 18091, 18082, 18083])
    );

    // Теперь меняется только web первичного: admin #4 переиспользуется.
    let mut web_only = admin_only.clone();
    web_only[0] = input("primary", 18090, Some(18091));
    let before = io.events().len();
    let report = rt
        .apply(&web_only, &base_artifacts)
        .expect("web-only change");
    assert_eq!(report.restarted, ids(&["primary"]));
    assert_eq!(
        io.events()[before..].to_vec(),
        vec![
            format!("bind {} #5", addr(18090)),
            "close #0".to_owned(),
        ]
    );
    assert_eq!(
        rt.endpoint("primary").expect("primary").listen_addr(),
        addr(18090)
    );
    assert_eq!(
        rt.endpoint("primary").expect("primary").admin_addr(),
        Some(addr(18091))
    );
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 3);
    assert_eq!(
        io.open_addrs(),
        all_addrs(&[18090, 18091, 18082, 18083])
    );

    // Сбой при смене только web дополнительного: старый web #2 остаётся.
    let fail_web = addr(18092);
    io.fail_bind(fail_web, "synthetic web busy");
    let mut bad_web = web_only.clone();
    bad_web[1] = input("extra", 18092, Some(18083));
    let events_before_failure = io.events();
    let err = rt
        .apply(&bad_web, &base_artifacts)
        .expect_err("web bind must fail");
    assert_eq!(
        err,
        TproxyRuntimeError::Bind {
            endpoint_id: "extra".to_owned(),
            role: TproxyListenerRole::Web,
            addr: fail_web,
            reason: "synthetic web busy".to_owned(),
        }
    );
    assert_eq!(io.events(), events_before_failure);
    assert_eq!(
        io.open_addrs(),
        all_addrs(&[18090, 18091, 18082, 18083])
    );

    // Сбой при смене только admin дополнительного: web #2 остаётся.
    let fail_admin = addr(18093);
    io.fail_bind(fail_admin, "synthetic admin busy");
    let mut bad_admin = web_only.clone();
    bad_admin[1] = input("extra", 18082, Some(18093));
    let events_before_failure = io.events();
    let err = rt
        .apply(&bad_admin, &base_artifacts)
        .expect_err("admin bind must fail");
    assert_eq!(
        err,
        TproxyRuntimeError::Bind {
            endpoint_id: "extra".to_owned(),
            role: TproxyListenerRole::Admin,
            addr: fail_admin,
            reason: "synthetic admin busy".to_owned(),
        }
    );
    assert_eq!(io.events(), events_before_failure);
    assert_eq!(
        io.open_addrs(),
        all_addrs(&[18090, 18091, 18082, 18083])
    );
    assert_eq!(rt.endpoint("extra").expect("extra").revision(), 1);
    assert_eq!(
        rt.endpoint("extra").expect("extra").listen_addr(),
        addr(18082)
    );
    assert_eq!(
        rt.endpoint("extra").expect("extra").admin_addr(),
        Some(addr(18083))
    );

    // Снятие admin: слушатель #3 закрывается, web #2 переиспользуется.
    let mut no_admin = web_only.clone();
    no_admin[1] = input("extra", 18082, None);
    let before = io.events().len();
    let report = rt
        .apply(&no_admin, &base_artifacts)
        .expect("admin removal");
    assert_eq!(report.restarted, ids(&["extra"]));
    assert_eq!(io.events()[before..].to_vec(), vec!["close #3".to_owned()]);
    assert_eq!(rt.endpoint("extra").expect("extra").admin_addr(), None);
    assert_eq!(io.open_addrs(), all_addrs(&[18090, 18091, 18082]));
}

#[test]
fn b12_b83_bind_failure_rolls_back_all_changes_and_preserves_prior_listeners() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let base_inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let base_artifacts = staged(vec![
        artifact("primary", true, "cfg-p-v1", "prof-p"),
        artifact("extra", false, "cfg-e-v1", "prof-e"),
    ]);
    rt.apply(&base_inputs, &base_artifacts).expect("baseline");
    let baseline_events = io.events();
    let baseline_addrs = io.open_addrs();

    // Новая попытка: primary меняет config (reuse), third — новый эндпоинт (два bind),
    // extra переезжает, но его admin-порт занят.
    let failing_addr = addr(18087);
    io.fail_bind(failing_addr, "synthetic admin busy");
    let next_inputs = vec![
        input("primary", 18080, Some(18081)),
        input("third", 18084, Some(18085)),
        input("extra", 18086, Some(18087)),
    ];
    let next_artifacts = staged(vec![
        artifact("primary", true, "cfg-p-v2", "prof-p"),
        artifact("third", false, "cfg-t", "prof-t"),
        artifact("extra", false, "cfg-e-v2", "prof-e"),
    ]);
    let err = rt
        .apply(&next_inputs, &next_artifacts)
        .expect_err("admin bind must fail");
    match err {
        TproxyRuntimeError::Bind {
            endpoint_id,
            role,
            addr: failed,
            reason,
        } => {
            assert_eq!(endpoint_id, "extra");
            assert_eq!(role, TproxyListenerRole::Admin);
            assert_eq!(failed, failing_addr);
            assert_eq!(reason, "synthetic admin busy");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let failure_events = io.events()[baseline_events.len()..].to_vec();
    assert_eq!(
        failure_events,
        vec![
            format!("bind {} #4", addr(18084)),
            format!("bind {} #5", addr(18085)),
            format!("bind {} #6", addr(18086)),
            "close #6".to_owned(),
            "close #4".to_owned(),
            "close #5".to_owned(),
        ],
        "failed apply must close every newly bound listener and no old ones"
    );
    assert_eq!(io.open_addrs(), baseline_addrs);
    assert_eq!(rt.generation(), 1);
    assert!(rt.endpoint("third").is_none());
    let primary = rt.endpoint("primary").expect("primary preserved");
    assert_eq!(primary.revision(), 1);
    assert_eq!(primary.config_json(), "cfg-p-v1");
    let extra = rt.endpoint("extra").expect("extra preserved");
    assert_eq!(extra.revision(), 1);
    assert_eq!(extra.listen_addr(), addr(18082));
    assert_eq!(extra.admin_addr(), Some(addr(18083)));
    assert_eq!(extra.config_json(), "cfg-e-v1");
    assert!(rt.is_primary_running());
    rt.check_primary_ready().expect("baseline still ready");

    io.clear_fail_bind(failing_addr);
    let report = rt.apply(&next_inputs, &next_artifacts).expect("retry apply");
    assert_eq!(report.started, ids(&["third"]));
    assert_eq!(report.restarted, ids(&["primary", "extra"]));
    assert!(report.removed.is_empty());
    assert_eq!(rt.generation(), 2);
    assert_eq!(
        io.open_addrs(),
        all_addrs(&[18080, 18081, 18084, 18085, 18086, 18087])
    );
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 2);
    assert_eq!(
        rt.endpoint("primary").expect("primary").config_json(),
        "cfg-p-v2"
    );
    assert_eq!(rt.endpoint("extra").expect("extra").revision(), 2);
    assert_eq!(rt.endpoint("extra").expect("extra").listen_addr(), addr(18086));
    assert_eq!(rt.endpoint("third").expect("third").revision(), 1);
    rt.check_primary_ready().expect("ready after retry");
    assert!(!io.events().iter().any(|e| e.starts_with("close-missing")));
}

#[test]
fn b43_b83_fresh_bind_failure_leaks_nothing_and_never_reports_ready() {
    let io = MemoryIo::new();
    let failing_addr = addr(18081);
    io.fail_bind(failing_addr, "synthetic admin busy");
    let mut rt = TproxyRuntime::new(io.clone());
    let inputs = vec![input("primary", 18080, Some(18081))];
    let artifacts = staged(vec![artifact("primary", true, "cfg-p", "prof-p")]);

    let err = rt
        .apply(&inputs, &artifacts)
        .expect_err("admin bind must fail");
    assert_eq!(
        err,
        TproxyRuntimeError::Bind {
            endpoint_id: "primary".to_owned(),
            role: TproxyListenerRole::Admin,
            addr: failing_addr,
            reason: "synthetic admin busy".to_owned(),
        }
    );
    assert!(io.open_addrs().is_empty());
    assert_eq!(
        io.events(),
        vec![
            format!("bind {} #0", addr(18080)),
            "close #0".to_owned(),
        ]
    );
    assert!(!rt.is_primary_running());
    assert!(matches!(
        rt.check_primary_ready(),
        Err(TproxyRuntimeError::PrimaryNotReady { .. })
    ));
    assert!(rt.endpoint("primary").is_none());
    assert!(rt.running_endpoints().is_empty());
    assert_eq!(rt.generation(), 0);

    io.clear_fail_bind(failing_addr);
    let report = rt.apply(&inputs, &artifacts).expect("retry after fix");
    assert_eq!(report.started, ids(&["primary"]));
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081]));
    assert!(rt.is_primary_running());
    rt.check_primary_ready().expect("ready after successful bind");
}

#[test]
fn b43_b79_readiness_reflects_only_real_owned_primary_listeners() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    assert!(!rt.is_primary_running());
    assert!(matches!(
        rt.check_primary_ready(),
        Err(TproxyRuntimeError::PrimaryNotReady { .. })
    ));

    // Только дополнительный эндпоинт (первичный внешний/неуправляемый): допустимо,
    // но первичный не становится готовым.
    let inputs = vec![input("extra", 18082, None)];
    let artifacts = staged(vec![artifact("extra", false, "cfg-e", "prof-e")]);
    let report = rt.apply(&inputs, &artifacts).expect("extra-only apply");
    assert_eq!(report.started, ids(&["extra"]));
    assert_eq!(io.open_addrs(), all_addrs(&[18082]));
    assert!(!rt.is_primary_running());
    assert!(matches!(
        rt.check_primary_ready(),
        Err(TproxyRuntimeError::PrimaryNotReady { .. })
    ));
    assert_eq!(rt.running_endpoints().len(), 1);
    assert!(
        rt.try_accept("extra", TproxyListenerRole::Admin)
            .expect("missing admin is not an accept error")
            .is_none()
    );

    // Первичный без admin_listen готов по одному web-слушателю.
    let primary_inputs = vec![input("primary", 18080, None)];
    let primary_artifacts = staged(vec![artifact("primary", true, "cfg-p", "prof-p")]);
    let report = rt.apply(&primary_inputs, &primary_artifacts).expect("primary apply");
    assert_eq!(report.started, ids(&["primary"]));
    assert_eq!(report.removed, ids(&["extra"]));
    assert_eq!(io.open_addrs(), all_addrs(&[18080]));
    assert!(rt.is_primary_running());
    rt.check_primary_ready().expect("primary ready");

    // Потеря принадлежащего слушателя отражается честно, а не скрытым флагом.
    assert!(io.external_close(addr(18080)));
    assert!(!rt.is_primary_running());
    assert!(matches!(
        rt.check_primary_ready(),
        Err(TproxyRuntimeError::PrimaryNotReady { .. })
    ));
    assert!(rt.running_endpoints().is_empty());
    assert!(matches!(
        rt.try_accept("primary", TproxyListenerRole::Web),
        Err(TproxyRuntimeError::Accept { .. })
    ));
}

#[test]
fn b12_b80_remove_stop_and_drop_close_only_owned_listeners() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let report = rt.restart().expect("restart without apply");
    assert_eq!(report, TproxyApplyReport::default());
    assert!(io.events().is_empty());

    let inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let artifacts = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p"),
        artifact("extra", false, "cfg-e", "prof-e"),
    ]);
    rt.apply(&inputs, &artifacts).expect("apply");

    assert!(rt.remove_endpoint("extra"));
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081]));
    assert!(rt.endpoint("extra").is_none());
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 1);
    assert!(!rt.remove_endpoint("extra"));
    assert!(!rt.remove_endpoint("missing"));

    let events_before_restart = io.events().len();
    let report = rt.restart().expect("restart after remove");
    assert_eq!(report.restarted, ids(&["primary"]));
    assert!(report.started.is_empty());
    assert!(report.removed.is_empty());
    assert_eq!(
        io.events().len(),
        events_before_restart,
        "same-address restart must not rebind"
    );
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 2);
    assert!(rt.endpoint("extra").is_none());
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081]));

    rt.stop();
    assert!(io.open_addrs().is_empty());
    assert!(!rt.is_primary_running());
    assert!(matches!(
        rt.check_primary_ready(),
        Err(TproxyRuntimeError::PrimaryNotReady { .. })
    ));
    let events_after_stop = io.events().len();
    rt.stop();
    assert_eq!(io.events().len(), events_after_stop, "stop must be idempotent");

    let report = rt.restart().expect("restart after stop");
    assert_eq!(report.started, ids(&["primary"]));
    assert!(report.restarted.is_empty());
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 1);
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081]));
    assert!(rt.is_primary_running());

    let events_before_disable = io.events().len();
    let report = rt.apply(&inputs, &staged(Vec::new())).expect("disable");
    assert_eq!(report.removed, ids(&["primary"]));
    assert!(io.open_addrs().is_empty());
    assert_eq!(
        io.events()[events_before_disable..]
            .iter()
            .filter(|e| e.starts_with("bind "))
            .count(),
        0
    );
    let events_after_disable = io.events().len();
    let report = rt.restart().expect("restart disabled");
    assert!(report.started.is_empty());
    assert!(report.restarted.is_empty());
    assert!(report.removed.is_empty());
    assert_eq!(io.events().len(), events_after_disable);

    // Drop закрывает только свои слушатели и не трогает слушатели другого рантайма.
    let other_io = MemoryIo::new();
    let mut other = TproxyRuntime::new(other_io.clone());
    other.apply(&inputs, &artifacts).expect("other apply");
    let owned_io = MemoryIo::new();
    let mut owned = TproxyRuntime::new(owned_io.clone());
    owned.apply(&inputs, &artifacts).expect("owned apply");
    drop(owned);
    assert!(owned_io.open_addrs().is_empty());
    assert_eq!(
        other_io.open_addrs(),
        all_addrs(&[18080, 18081, 18082, 18083])
    );
    other.stop();
    drop(rt);
    assert!(!io.events().iter().any(|e| e.starts_with("close-missing")));
    assert!(
        !other_io
            .events()
            .iter()
            .any(|e| e.starts_with("close-missing"))
    );
}

#[test]
fn b53_b80_apply_rejects_invalid_inputs_and_artifact_mismatches_atomically() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let base_input = input("primary", 18080, Some(18081));
    let base_artifact = artifact("primary", true, "cfg-p", "prof-p");
    rt.apply(
        std::slice::from_ref(&base_input),
        &staged(vec![base_artifact.clone()]),
    )
    .expect("baseline");
    let events_before = io.events();
    let addrs_before = io.open_addrs();

    let mut non_loopback = base_input.clone();
    non_loopback.listen = SocketAddr::from(([192, 0, 2, 10], 18080));
    assert!(matches!(
        rt.apply(std::slice::from_ref(&non_loopback), &staged(vec![base_artifact.clone()])),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    let mut zero_port = base_input.clone();
    zero_port.listen = addr(0);
    assert!(matches!(
        rt.apply(std::slice::from_ref(&zero_port), &staged(vec![base_artifact.clone()])),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    let mut same_admin = base_input.clone();
    same_admin.admin_listen = Some(addr(18080));
    assert!(matches!(
        rt.apply(std::slice::from_ref(&same_admin), &staged(vec![base_artifact.clone()])),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    let mut wildcard_admin = base_input.clone();
    wildcard_admin.admin_listen = Some(SocketAddr::from(([0, 0, 0, 0], 18081)));
    assert!(matches!(
        rt.apply(std::slice::from_ref(&wildcard_admin), &staged(vec![base_artifact.clone()])),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    let mut short_key = base_input.clone();
    short_key.token_key = vec![0u8; 31];
    assert!(matches!(
        rt.apply(std::slice::from_ref(&short_key), &staged(vec![base_artifact.clone()])),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    let mut bad_id = base_input.clone();
    bad_id.endpoint_id = "bad id".to_owned();
    assert!(matches!(
        rt.apply(std::slice::from_ref(&bad_id), &staged(vec![base_artifact.clone()])),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    let extra_input = input("extra", 18082, Some(18083));
    let extra_artifact = artifact("extra", false, "cfg-e", "prof-e");
    assert!(matches!(
        rt.apply(
            &[base_input.clone(), extra_input.clone(), extra_input.clone()],
            &staged(vec![base_artifact.clone(), extra_artifact.clone()]),
        ),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    assert!(matches!(
        rt.apply(
            std::slice::from_ref(&base_input),
            &staged(vec![base_artifact.clone(), extra_artifact.clone()]),
        ),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    assert!(matches!(
        rt.apply(
            &[base_input.clone(), extra_input.clone()],
            &staged(vec![base_artifact.clone()]),
        ),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    assert!(matches!(
        rt.apply(
            std::slice::from_ref(&base_input),
            &staged(vec![base_artifact.clone(), base_artifact.clone()]),
        ),
        Err(TproxyRuntimeError::InvalidArtifacts { .. })
    ));

    assert!(matches!(
        rt.apply(
            &[base_input.clone(), extra_input.clone()],
            &staged(vec![
                base_artifact.clone(),
                artifact("extra", true, "cfg-e", "prof-e"),
            ]),
        ),
        Err(TproxyRuntimeError::InvalidArtifacts { .. })
    ));

    assert!(matches!(
        rt.apply(
            &[base_input.clone(), extra_input.clone()],
            &staged(vec![
                artifact("primary", false, "cfg-p", "prof-p"),
                extra_artifact.clone(),
            ]),
        ),
        Err(TproxyRuntimeError::InvalidArtifacts { .. })
    ));

    assert!(matches!(
        rt.apply(
            std::slice::from_ref(&base_input),
            &staged(vec![artifact("primary", true, "", "prof-p")]),
        ),
        Err(TproxyRuntimeError::InvalidArtifacts { .. })
    ));

    assert!(matches!(
        rt.apply(
            std::slice::from_ref(&base_input),
            &staged(vec![artifact("primary", true, "cfg-p", "")]),
        ),
        Err(TproxyRuntimeError::InvalidArtifacts { .. })
    ));

    assert!(matches!(
        rt.apply(
            &[base_input.clone(), input("extra", 18080, Some(18083))],
            &staged(vec![base_artifact.clone(), extra_artifact.clone()]),
        ),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    assert!(matches!(
        rt.apply(
            &[base_input.clone(), input("extra", 18082, Some(18081))],
            &staged(vec![base_artifact.clone(), extra_artifact]),
        ),
        Err(TproxyRuntimeError::InvalidEndpoint { .. })
    ));

    assert_eq!(io.events(), events_before);
    assert_eq!(io.open_addrs(), addrs_before);
    assert_eq!(rt.endpoint("primary").expect("primary").revision(), 1);
    assert!(rt.is_primary_running());
    rt.check_primary_ready().expect("baseline preserved");
}

#[test]
fn b23_b31_runtime_debug_and_errors_redact_secret_bytes() {
    assert_eq!(KEY_ASCII.len(), 32);
    let profile_secret = "profiles-secret-value-9f3a";
    let config_secret = "config-secret-value-7c1d";
    let endpoint_input = TproxyEndpointInput::new(
        "primary",
        addr(18080),
        Some(addr(18081)),
        KEY_ASCII.to_vec(),
    );
    let input_debug = format!("{endpoint_input:?}");
    assert!(!input_debug.contains("SECRET-TOKEN-KEY"));

    let art = artifact("primary", true, config_secret, profile_secret);
    let io = MemoryIo::new();
    io.fail_bind(addr(18081), "synthetic busy");
    let mut rt = TproxyRuntime::new(io.clone());
    let err = rt
        .apply(std::slice::from_ref(&endpoint_input), &staged(vec![art.clone()]))
        .expect_err("admin bind must fail");
    let err_text = format!("{err} {err:?}");
    for secret in ["SECRET-TOKEN-KEY", profile_secret, config_secret] {
        assert!(
            !err_text.contains(secret),
            "error leaked secret: {err_text}"
        );
    }
    assert!(io.open_addrs().is_empty());

    io.clear_fail_bind(addr(18081));
    rt.apply(std::slice::from_ref(&endpoint_input), &staged(vec![art]))
        .expect("apply after fix");
    let handle = rt.endpoint("primary").expect("handle");
    let handle_debug = format!("{handle:?}");
    for secret in ["SECRET-TOKEN-KEY", profile_secret, config_secret] {
        assert!(
            !handle_debug.contains(secret),
            "handle debug leaked secret: {handle_debug}"
        );
    }

    io.push_connection(addr(18080), "payload");
    let accepted = rt
        .try_accept("primary", TproxyListenerRole::Web)
        .expect("accept")
        .expect("connection");
    assert_eq!(accepted.endpoint.profiles_json(), profile_secret);
    let accepted_debug = format!("{accepted:?}");
    for secret in [profile_secret, config_secret] {
        assert!(
            !accepted_debug.contains(secret),
            "accepted debug leaked secret: {accepted_debug}"
        );
    }

    // SystemTcpIo отклоняет не-loopback и нулевой порт до системного вызова bind.
    let mut system_io = SystemTcpIo;
    let sys_err = TproxyIo::bind_loopback(&mut system_io, SocketAddr::from(([192, 0, 2, 1], 18080)))
        .expect_err("non-loopback must be rejected");
    assert!(!sys_err.contains("SECRET"));
    let zero_err = TproxyIo::bind_loopback(&mut system_io, addr(0))
        .expect_err("zero port must be rejected");
    assert!(!zero_err.contains("SECRET"));
}

#[test]
fn b12_b78_profile_handoff_survives_stop_and_stopped_remove_prunes_restart() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let first = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p-v1"),
        artifact("extra", false, "cfg-e", "prof-e-v1"),
    ]);
    rt.apply(&inputs, &first).expect("initial apply");
    let updated = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p-v2"),
        artifact("extra", false, "cfg-e", "prof-e-v2"),
    ]);
    let report = rt.apply(&inputs, &updated).expect("profiles update");
    assert_eq!(report.profiles_updated, ids(&["primary", "extra"]));

    io.push_connection(addr(18080), "handoff-before-stop");
    let accepted = rt
        .try_accept("primary", TproxyListenerRole::Web)
        .expect("accept")
        .expect("pending connection");
    rt.stop();
    assert!(io.open_addrs().is_empty());
    assert_eq!(accepted.endpoint.profiles_json(), "prof-p-v2");
    assert_eq!(accepted.stream.payload, "handoff-before-stop");

    // Снятый остановленный эндпоинт не должен возрождаться через restart().
    assert!(rt.remove_endpoint("extra"));
    assert!(!rt.remove_endpoint("extra"));
    let report = rt.restart().expect("restart after stopped remove");
    assert_eq!(report.started, ids(&["primary"]));
    assert!(rt.endpoint("extra").is_none());
    let primary = rt.endpoint("primary").expect("primary");
    assert_eq!(primary.profiles_json(), "prof-p-v2");
    assert_eq!(primary.revision(), 1);
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081]));
    assert_eq!(accepted.endpoint.profiles_json(), "prof-p-v2");
}

#[test]
fn b12_b78_profile_update_is_not_committed_when_another_bind_fails() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let base_inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let base_artifacts = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p-v1"),
        artifact("extra", false, "cfg-e", "prof-e"),
    ]);
    rt.apply(&base_inputs, &base_artifacts).expect("baseline");
    let events_before = io.events();

    let failing_addr = addr(18087);
    io.fail_bind(failing_addr, "synthetic admin busy");
    let next_inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18086, Some(18087)),
    ];
    let next_artifacts = staged(vec![
        artifact("primary", true, "cfg-p", "prof-p-v2"),
        artifact("extra", false, "cfg-e", "prof-e"),
    ]);
    let err = rt
        .apply(&next_inputs, &next_artifacts)
        .expect_err("admin bind must fail");
    assert_eq!(
        err,
        TproxyRuntimeError::Bind {
            endpoint_id: "extra".to_owned(),
            role: TproxyListenerRole::Admin,
            addr: failing_addr,
            reason: "synthetic admin busy".to_owned(),
        }
    );
    assert_eq!(
        io.events()[events_before.len()..].to_vec(),
        vec![
            format!("bind {} #4", addr(18086)),
            "close #4".to_owned(),
        ]
    );
    let primary = rt.endpoint("primary").expect("primary preserved");
    assert_eq!(primary.profiles_json(), "prof-p-v1");
    assert_eq!(primary.revision(), 1);
    let extra = rt.endpoint("extra").expect("extra preserved");
    assert_eq!(extra.listen_addr(), addr(18082));
    assert_eq!(extra.admin_addr(), Some(addr(18083)));
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081, 18082, 18083]));
    rt.check_primary_ready().expect("baseline still ready");
}

// B83, #1489: обмен портами между эндпоинтами и перенос на порт удаляемого эндпоинта
// проходят одним вызовом apply без EADDRINUSE; при отказе стороннего bind прежние слушатели целы.
#[test]
fn b83_endpoint_port_swap_and_handoff_in_single_apply() {
    let io = MemoryIo::new();
    let mut rt = TproxyRuntime::new(io.clone());
    let base_inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
    ];
    let base_artifacts = staged(vec![
        artifact("primary", true, "cfg-p-v1", "prof-p"),
        artifact("extra", false, "cfg-e-v1", "prof-e"),
    ]);
    rt.apply(&base_inputs, &base_artifacts).expect("baseline");

    // 1. Обмен портами между primary и extra в одном apply.
    let swapped_inputs = vec![
        input("primary", 18082, Some(18083)),
        input("extra", 18080, Some(18081)),
    ];
    let swapped_artifacts = staged(vec![
        artifact("primary", true, "cfg-p-v2", "prof-p"),
        artifact("extra", false, "cfg-e-v2", "prof-e"),
    ]);
    let report = rt
        .apply(&swapped_inputs, &swapped_artifacts)
        .expect("port swap must succeed");
    assert_eq!(report.restarted, ids(&["primary", "extra"]));
    assert!(report.removed.is_empty());
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081, 18082, 18083]));
    assert_eq!(rt.endpoint("primary").unwrap().listen_addr(), addr(18082));
    assert_eq!(rt.endpoint("extra").unwrap().listen_addr(), addr(18080));

    io.push_connection(addr(18082), "to-primary-after-swap");
    let accepted = rt
        .try_accept("primary", TproxyListenerRole::Web)
        .unwrap()
        .expect("primary must accept on swapped port");
    assert_eq!(accepted.endpoint.config_json(), "cfg-p-v2");
    assert_eq!(accepted.stream.payload, "to-primary-after-swap");

    // 2. Сбой привязки третьего эндпоинта при обратном обмене не теряет прежние слушатели.
    io.fail_bind(addr(18090), "busy");
    let failed_inputs = vec![
        input("primary", 18080, Some(18081)),
        input("extra", 18082, Some(18083)),
        input("third", 18090, None),
    ];
    let failed_artifacts = staged(vec![
        artifact("primary", true, "cfg-p-v3", "prof-p"),
        artifact("extra", false, "cfg-e-v3", "prof-e"),
        artifact("third", false, "cfg-t-v1", "prof-t"),
    ]);
    assert!(rt.apply(&failed_inputs, &failed_artifacts).is_err());
    assert_eq!(rt.endpoint("primary").unwrap().listen_addr(), addr(18082));
    assert_eq!(rt.endpoint("extra").unwrap().listen_addr(), addr(18080));
    assert_eq!(io.open_addrs(), all_addrs(&[18080, 18081, 18082, 18083]));

    // 3. Снятие extra с передачей его порта primary одним apply.
    let handoff_inputs = vec![input("primary", 18080, None)];
    let handoff_artifacts = staged(vec![artifact("primary", true, "cfg-p-v4", "prof-p")]);
    let report = rt
        .apply(&handoff_inputs, &handoff_artifacts)
        .expect("handoff from removed endpoint must succeed");
    assert_eq!(report.restarted, ids(&["primary"]));
    assert_eq!(report.removed, ids(&["extra"]));
    assert_eq!(io.open_addrs(), all_addrs(&[18080]));
    assert_eq!(rt.endpoint("primary").unwrap().listen_addr(), addr(18080));
    assert!(rt.endpoint("extra").is_none());
}
