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
    let raw = std::fs::read(path).expect("файл данных должен существовать на диске");
    serde_json::from_slice(&raw).expect("валидный JSON файла данных")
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
