//! Подставной awgm-fetch, хранилище и ответы регистрации.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct RecordedCall {
    pub(super) method: String,
    pub(super) url: String,
    pub(super) headers: BTreeMap<String, String>,
    pub(super) body: String,
    pub(super) timeout_sec: Option<u64>,
}

/// Отказ самого `awgm-fetch`.
pub(super) fn exit(code: u8, stderr: &str) -> FakeReply {
    FakeReply { code, stdout: String::new(), stderr: format!("{stderr}\n") }
}

impl From<&Value> for RecordedCall {
    fn from(val: &Value) -> Self {
        let headers = val["headers"].as_object().into_iter().flatten();
        RecordedCall {
            method: val["method"].as_str().unwrap_or_default().to_owned(),
            url: val["url"].as_str().unwrap_or_default().to_owned(),
            headers: headers
                .filter_map(|(k, v)| v.as_str().map(|s| (k.to_ascii_lowercase(), s.to_owned())))
                .collect(),
            body: val["body"].as_str().unwrap_or_default().to_owned(),
            timeout_sec: val["timeoutSec"].as_u64(),
        }
    }
}

/// Настоящий `FetchClient` перед фейковым `awgm-fetch`.
pub(super) struct FakeFetch {
    client: FetchClient,
    server: FetchServer,
    _dir: TmpDir,
}

impl FakeFetch {
    pub(super) fn new(name: &str, responder: impl Fn(&RecordedCall) -> FakeReply + Send + 'static) -> Self {
        Self::with_stop(name, None, responder)
    }

    pub(super) fn with_stop(
        name: &str,
        stop: Option<watch::Receiver<bool>>,
        responder: impl Fn(&RecordedCall) -> FakeReply + Send + 'static,
    ) -> Self {
        let dir = TmpDir::new(name);
        let server = FetchServer::start(&dir, move |req| responder(&req.into()));
        let client = FetchClient::new(Some(server.script.clone()), stop);
        Self { client, server, _dir: dir }
    }

    pub(super) fn client(&self) -> &FetchClient {
        &self.client
    }

    pub(super) fn calls(&self) -> Vec<RecordedCall> {
        self.server.calls().iter().map(RecordedCall::from).collect()
    }
}

pub(super) fn open_store(dir: &TmpDir, initial: Option<&ModuleData>) -> (PathBuf, StoreHandle<ModuleData>) {
    let path = dir.join("freevpn.json");
    if let Some(data) = initial {
        std::fs::write(&path, serde_json::to_vec_pretty(data).unwrap()).unwrap();
    }
    let store = awgm_store::load::<ModuleData>(path.clone(), DATA_SCHEMA_VERSION, |_| {}).unwrap();
    (path, store)
}

pub(super) fn read_disk_data(path: &Path) -> ModuleData {
    read_data(path)
}

pub(super) fn reg_ok_json(id: &str, token: &str, warp_enabled: bool, account_type: &str, license: &str) -> String {
    json!({
        "id": id,
        "token": token,
        "warp_enabled": warp_enabled,
        "account": {
            "account_type": account_type,
            "warp_plus": true,
            "license": license
        },
        "config": {
            "client_id": "AQID",
            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
            "interface": {"addresses": {"v4": "172.16.0.2", "v6": "2606:4700:110::2"}}
        }
    })
    .to_string()
}

pub(super) fn write_script(dir: &TmpDir, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    executable(&path, body);
    path
}

/// Запрос «создать туннель WARP» с новой учётной записью.
pub(super) fn create_request() -> ApplyRequest {
    ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: false,
    }
}

/// Параметры новой учётной записи для туннеля: туннелей и занятых адресов на роутере нет.
pub(super) fn new_params(req: &ApplyRequest, secret: [u8; 32], now_unix: i64) -> CreateNewParams<'_> {
    CreateNewParams { tunnels: &[], used_ipv4: &[], req, secret, now_unix, route: None }
}

/// Принудительная перерегистрация; пустой `relay_url` — без реле.
pub(super) fn forced(relay_url: impl Into<String>) -> RegisterRequest {
    RegisterRequest { force: true, relay_url: relay_url.into() }
}

pub(super) fn register_params(req: &RegisterRequest, secret: [u8; 32], now_unix: i64) -> RegisterParams<'_> {
    RegisterParams { tunnels: &[], req, secret, now_unix, route: None }
}

/// Только что созданный туннель `id`, каким его отдаёт ядро.
pub(super) fn new_tunnel(id: &str) -> TunnelRef {
    TunnelRef {
        mode: TargetMode::Kernel,
        id: id.to_owned(),
        name: "WARP".to_owned(),
        iface: String::new(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        address_v4: "172.16.0.2".to_owned(),
        local_public_key: String::new(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        owned: true,
        running: false,
        state: TunnelState::Stopped,
        reason: None,
        stale: false,
        default_route: false,
        protected: false,
        protect_reason: String::new(),
    }
}

/// Хранилище, в котором записана только основная учётная запись.
pub(super) fn store_with_account(dir: &TmpDir, account: WarpAccount) -> (PathBuf, StoreHandle<ModuleData>) {
    open_store(dir, Some(&ModuleData { account: Some(account), ..ModuleData::default() }))
}

/// Стороны остановки и удержания ответа [`stop_and_hold`].
type StopAndHold = (
    watch::Sender<bool>,
    watch::Receiver<bool>,
    std::sync::mpsc::Sender<()>,
    Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
);

/// Каналы остановки посреди запроса: `stop` взводит сам обработчик и ждёт на `hold`, пока тест
/// держит отправителя.
pub(super) fn stop_and_hold() -> StopAndHold {
    let (stop_tx, stop_rx) = watch::channel(false);
    let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();
    (stop_tx, stop_rx, hold_tx, Arc::new(Mutex::new(hold_rx)))
}

/// Основной стала запись `id`, своих туннелей нет; отдаёт очередь на снятие.
pub(super) fn assert_primary_replaced<'a>(disk: &'a ModuleData, id: &str) -> Vec<&'a str> {
    assert_eq!(disk.account.as_ref().unwrap().id, id);
    assert!(disk.owned.is_empty());
    assert!(disk.tunnel_accounts.is_empty());
    disk.pending_retire.iter().map(|a| a.id.as_str()).collect()
}

/// Прежнюю регистрацию `old` API не знает; новая получает ответ `reg`.
pub(super) fn old_unknown(call: &RecordedCall, old: &str, reg: &str) -> Option<FakeReply> {
    match call.method.as_str() {
        "PATCH" if call.url == format!("{API_BASE_PRIMARY}/reg/{old}") => Some(FakeReply::ok(404, "not found")),
        "POST" if call.url == format!("{API_BASE_PRIMARY}/reg") => Some(FakeReply::ok(200, reg)),
        _ => None,
    }
}
