//! Офлайн-тесты ProtonVPN (пункты 13–17 разбора #1486, B53–B59, B61, B64):
//! реальный асинхронный рабочий путь `run_with_clock` + `FakeCore` + Unix-сокет +
//! фейковый `awgm-fetch` через POSIX FIFO, без сети и без `sleep`.

use std::collections::{BTreeSet, HashMap};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::data::ModuleData;
use awgm_mod_freevpn::module::{NAME, run_with_clock};
use awgm_mod_freevpn::proton::{
    PROTON_CERT_DURATION, PROTON_CODE_KEY_CONFLICT, ProtonAccount, ProtonImportRequest,
    ProtonSecrets, ProtonServer, ProtonSource, ProtonTunnel, apply_cert_times, derive_proton_keys,
    ed25519_public_key_from_seed, parse_proton_conf, stream_parse_free_servers,
};
use awgm_mod_freevpn::warp::{
    TargetMode, TokenOrigin, WARP_PEER_PUBLIC_KEY, WarpAccount, keypair_from_secret_bytes,
    public_key_of,
};
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::tunnel::TunnelId;
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev, exit};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const TEST_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

struct H {
    d: TmpDir,
    fake: FakeCore,
    env: HashMap<&'static str, String>,
    clock: Arc<AtomicI64>,
}

struct Running {
    task: JoinHandle<u8>,
    stop: oneshot::Sender<()>,
}

impl Running {
    async fn stop(self) -> u8 {
        let _ = self.stop.send(());
        tokio::time::timeout(TEST_WAIT_TIMEOUT, self.task)
            .await
            .expect("таймаут остановки модуля")
            .unwrap()
    }
}

async fn recv_timeout<T>(rx: &mut mpsc::UnboundedReceiver<T>, what: &str) -> T {
    tokio::time::timeout(TEST_WAIT_TIMEOUT, rx.recv())
        .await
        .unwrap_or_else(|_| panic!("таймаут ожидания: {what}"))
        .unwrap_or_else(|| panic!("канал закрыт при ожидании: {what}"))
}

async fn wait_event_reason(rx: &mut mpsc::UnboundedReceiver<Recorded>, wanted: &str) {
    loop {
        let rec = recv_timeout(rx, &format!("событие {wanted}")).await;
        if rec.body["reason"].as_str() == Some(wanted) {
            return;
        }
    }
}

/// Управляемый фейковый `awgm-fetch` с двусторонним FIFO для офлайн-тестов ProtonVPN.
struct FetchServer {
    calls: Arc<Mutex<Vec<Value>>>,
    wake_req: Option<std::fs::File>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FetchServer {
    fn install<F>(h: &mut H, responder: F) -> Self
    where
        F: Fn(&Value) -> (u16, String) + Send + Sync + 'static,
    {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base_dir = h.d.join(format!("pfs-{id}"));
        std::fs::create_dir(&base_dir).unwrap();
        let req_fifo = base_dir.join("req.fifo");
        let resp_fifo = base_dir.join("resp.fifo");
        for fifo in [&req_fifo, &resp_fifo] {
            let st = Command::new("mkfifo").arg(fifo).status().expect("mkfifo");
            assert!(st.success(), "mkfifo failed");
        }
        let req_rw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&req_fifo)
            .expect("open req.fifo");
        let wake_req = req_rw.try_clone().expect("clone req.fifo");
        let mut resp_rw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&resp_fifo)
            .expect("open resp.fifo");

        let src = h.d.join(format!("fake-fetch-{id}.sh.src"));
        let script = h.d.join(format!("fake-fetch-{id}.sh"));
        std::fs::write(
            &src,
            format!(
                "#!/bin/sh\n\
                 IFS= read -r line\n\
                 printf '%s\\n' \"$line\" > '{}'\n\
                 IFS= read -r rfile < '{}'\n\
                 cat \"$rfile\"\n",
                req_fifo.display(),
                resp_fifo.display()
            ),
        )
        .unwrap();
        let st = Command::new("install")
            .arg("-m755")
            .arg(&src)
            .arg(&script)
            .status()
            .expect("install -m755");
        assert!(st.success(), "install -m755 failed");
        h.env
            .insert(ev::FETCH, script.to_string_lossy().into_owned());

        let reply_dir = base_dir.join("replies");
        std::fs::create_dir(&reply_dir).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let calls_in = calls.clone();
        let seq = AtomicUsize::new(1);
        let worker = std::thread::spawn(move || {
            let br = BufReader::new(req_rw);
            for line in br.lines() {
                let Ok(line) = line else { break };
                if line == "__DONE__" {
                    break;
                }
                let req: Value = serde_json::from_str(&line).expect("HttpRequest JSON");
                calls_in.lock().unwrap().push(req.clone());
                let (status, body) = responder(&req);
                let n = seq.fetch_add(1, Ordering::Relaxed);
                let rfile = reply_dir.join(format!("r{n}.out"));
                let head = json!({"status": status, "headers": {}}).to_string();
                std::fs::write(&rfile, format!("{head}\n{body}")).unwrap();
                let _ = writeln!(resp_rw, "{}", rfile.display());
                let _ = resp_rw.flush();
            }
        });

        Self {
            calls,
            wake_req: Some(wake_req),
            worker: Some(worker),
        }
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for FetchServer {
    fn drop(&mut self) {
        if let Some(mut f) = self.wake_req.take() {
            let _ = f.write_all(b"__DONE__\n");
            let _ = f.flush();
        }
        if let Some(handle) = self.worker.take() {
            let res = handle.join();
            if !std::thread::panicking() {
                res.expect("поток FetchServer завершился с паникой");
            }
        }
    }
}

impl H {
    async fn new(name: &str, now_unix: i64) -> Self {
        let d = TmpDir::new(name);
        let core_sock = d.join("core.sock");
        let mod_sock = d.join("mod.sock");
        let data_file = d.join("freevpn.json");
        let run_dir = d.join("run");
        let mod_dir = d.join("mod");
        std::fs::create_dir(&run_dir).unwrap();
        std::fs::create_dir(&mod_dir).unwrap();
        let fake = FakeCore::start(&core_sock).await;
        fake.rule("GET", "/tunnels", 200, json!([]));
        let mut env = HashMap::new();
        env.insert(ev::CORE_SOCK, core_sock.to_string_lossy().into_owned());
        env.insert(ev::MODULE_SOCK, mod_sock.to_string_lossy().into_owned());
        env.insert(ev::MODULE_DIR, mod_dir.to_string_lossy().into_owned());
        env.insert(ev::DATA_FILE, data_file.to_string_lossy().into_owned());
        env.insert(ev::RUN_DIR, run_dir.to_string_lossy().into_owned());
        env.insert(ev::CORE_VERSION, VERSION.to_owned());
        Self {
            d,
            fake,
            env,
            clock: Arc::new(AtomicI64::new(now_unix)),
        }
    }

    fn data(&self) -> PathBuf {
        PathBuf::from(&self.env[ev::DATA_FILE])
    }

    fn sock(&self) -> PathBuf {
        PathBuf::from(&self.env[ev::MODULE_SOCK])
    }

    fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.fake.on(method, path, move |rec| {
            let _ = tx.send(rec.clone());
        });
        rx
    }

    async fn started(&self) -> Running {
        let mut ready_rx = self.hits("POST", "/ready");
        let env = self.env.clone();
        let clock = self.clock.clone();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            run_with_clock(
                move |k| env.get(k).cloned(),
                async move {
                    let _ = stop_rx.await;
                },
                Some(Arc::new(move || clock.load(Ordering::SeqCst))),
            )
            .await
        });
        let _ = recv_timeout(&mut ready_rx, "POST /ready").await;
        Running {
            task,
            stop: stop_tx,
        }
    }

    async fn req(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
            .await
            .unwrap();
        tokio::spawn(conn);
        let bytes = body
            .map(|v| Bytes::from(serde_json::to_vec(v).unwrap()))
            .unwrap_or_default();
        let mut rb = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost")
            .header(HEADER_CORE_VERSION, VERSION);
        if body.is_some() {
            rb = rb.header("content-type", "application/json");
        }
        let req = rb.body(Full::new(bytes)).unwrap();
        let resp = tx.send_request(req).await.unwrap();
        let status = resp.status().as_u16();
        let raw = resp.into_body().collect().await.unwrap().to_bytes();
        let val = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        (status, val)
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.req("GET", path, None).await
    }

    async fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        self.req("POST", path, Some(body)).await
    }

    async fn send_and_hold(&self, path: &str, body: &Value) -> tokio::net::UnixStream {
        let mut s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let payload = serde_json::to_string(body).unwrap();
        let raw = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\n{HEADER_CORE_VERSION}: {VERSION}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        );
        s.write_all(raw.as_bytes()).await.unwrap();
        s.flush().await.unwrap();
        s
    }
}

fn b64_key(seed_byte: u8) -> String {
    let mut k = [0u8; 32];
    k[0] = seed_byte;
    k[31] = seed_byte.wrapping_add(17);
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, k)
}

fn hex_to_bytes32(hex: &str) -> [u8; 32] {
    assert_eq!(hex.len(), 64);
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    out
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn proton_tunnel_json(
    id: &str,
    name: &str,
    local_pub: &str,
    peer_pub: &str,
    endpoint: &str,
    owned: bool,
    qlen: u32,
) -> Value {
    let mut v = json!({
        "id": id,
        "name": name,
        "enabled": true,
        "backend": "kernel",
        "defaultRoute": false,
        "wan": "auto",
        "publicKey": local_pub,
        "interface": {
            "addresses": ["10.2.0.2/32"],
            "mtu": 1280,
            "dns": ["1.1.1.1", "1.0.0.1"],
            "awg": {
                "qlen": qlen,
                "jc": 4,
                "jmin": 40,
                "jmax": 70,
                "s1": 0,
                "s2": 0,
                "s3": 0,
                "s4": 0,
                "h1": "1",
                "h2": "2",
                "h3": "3",
                "h4": "4"
            }
        },
        "peer": {
            "publicKey": peer_pub,
            "endpoint": endpoint,
            "allowedIps": ["0.0.0.0/0"],
            "persistentKeepalive": "25"
        },
        "link": {"ndms": "OpkgTun5", "kernel": "opkgtun5"},
        "state": "running",
        "rx": 0,
        "tx": 0,
        "stale": false
    });
    if owned {
        v["createdBy"] = json!(NAME);
    }
    v
}

type SampleLogicalRow<'a> = (&'a str, &'a str, &'a str, u32, i32, i32, &'a str, &'a str, i32);

fn sample_logicals_json(servers: &[SampleLogicalRow<'_>]) -> String {
    let list: Vec<Value> = servers
        .iter()
        .map(
            |(name, country, city, load, tier, lstat, ip, pub_k, estat)| {
                json!({
                    "Name": name,
                    "ExitCountry": country,
                    "City": city,
                    "Load": load,
                    "Tier": tier,
                    "Status": lstat,
                    "Servers": [{
                        "EntryIP": ip,
                        "X25519PublicKey": pub_k,
                        "Status": estat,
                        "EntryPerProtocol": {
                            "WireGuardUDP": { "IPv4": ip }
                        }
                    }]
                })
            },
        )
        .collect();
    json!({"Code": 1000, "LogicalServers": list}).to_string()
}

fn sample_free_proton(seed_byte: u8, exp: i64, refresh: i64, servers_at: i64) -> ProtonAccount {
    let seed = [seed_byte; 32];
    let keys = derive_proton_keys(&seed).unwrap();
    ProtonAccount {
        source: ProtonSource::Free,
        public_key: keys.wg_public_key.clone(),
        cert_expires_unix: exp,
        cert_refresh_unix: refresh,
        servers: vec![
            ProtonServer {
                name: "NL-FREE#1".to_owned(),
                country: "NL".to_owned(),
                city: "Amsterdam".to_owned(),
                load: 20,
                endpoint: "203.0.113.10:51820".to_owned(),
                public_key: b64_key(1),
                ping_ms: 0,
            },
            ProtonServer {
                name: "JP-FREE#2".to_owned(),
                country: "JP".to_owned(),
                city: "Tokyo".to_owned(),
                load: 35,
                endpoint: "203.0.113.20:51820".to_owned(),
                public_key: b64_key(2),
                ping_ms: 0,
            },
        ],
        servers_at_unix: servers_at,
        old_keys: Vec::new(),
        need_key: String::new(),
        secrets: ProtonSecrets {
            seed: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, seed),
            private_key: keys.wg_private_key.clone(),
            uid: "uid-seed".to_owned(),
            access_token: "at-seed".to_owned(),
            refresh_token: "rt-seed".to_owned(),
        },
    }
}

// B53: официальные векторы RFC 8032 §7.1 (TEST 1–3): seed -> Ed25519 public key и SPKI PEM.
#[test]
fn b53_ed25519_spki_rfc8032_vectors() {
    let vectors = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=\n-----END PUBLIC KEY-----\n",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAPUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=\n-----END PUBLIC KEY-----\n",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA/FHNjmIYoaONpH7QAjDwWAgW7RO6MwOsXeuRFUiQgCU=\n-----END PUBLIC KEY-----\n",
        ),
    ];
    for (seed_hex, public_hex, expected_pem) in vectors {
        let seed = hex_to_bytes32(seed_hex);
        assert_eq!(
            ed25519_public_key_from_seed(&seed),
            hex_to_bytes32(public_hex),
            "RFC 8032 public key for {seed_hex}",
        );
        let derived = derive_proton_keys(&seed).expect("derive");
        assert_eq!(derived.cert_public_pem, expected_pem, "SPKI PEM for {seed_hex}");
    }
}

// B53, B55, B64: все 5 официальных векторов RFC 8032 §7.1 для вывода Ed25519 через ed25519-dalek,
// согласованность с X25519, разбор `.conf`, потоковый парсер `/vpn/v2/logicals` и скрытие секретов.
#[test]
fn proton_rfc8032_ed25519_and_x25519_key_derivation_and_conf_parser() {
    let vectors = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
        ),
        (
            "f5e5767cf153319517630f226876b86c8160cc583bc013744c6bf255f5cc0ee5",
            "278117fc144c72340f67d0f2316e8386ceffbf2b2428c9c51fef7c597f1d426e",
        ),
        (
            "833fe62409237b9d62ec77587520911e9a759cec1d19755b7da901b96dca3d42",
            "ec172b93ad5e563bf4932c70e1245034c35467ef2efd4d64ebf819683467e2bf",
        ),
    ];
    for (seed_hex, want_pub_hex) in vectors {
        let seed = hex_to_bytes32(seed_hex);
        let got_pub = ed25519_public_key_from_seed(&seed);
        assert_eq!(bytes_to_hex(&got_pub), want_pub_hex);
        let derived = derive_proton_keys(&seed).unwrap();
        assert_eq!(
            public_key_of(&derived.wg_private_key).unwrap(),
            derived.wg_public_key
        );
        assert!(
            derived
                .cert_public_pem
                .starts_with("-----BEGIN PUBLIC KEY-----\n")
        );
        assert!(
            derived
                .cert_public_pem
                .ends_with("-----END PUBLIC KEY-----\n")
        );
        let dbg = format!("{derived:?}");
        assert!(!dbg.contains(&derived.wg_private_key));
    }

    // Разбор `.conf` ProtonVPN.
    let (priv_k, _) = keypair_from_secret_bytes([9u8; 32]);
    let peer_k = b64_key(42);
    let conf = format!(
        "[Interface]\nPrivateKey = {priv_k}\nAddress = 10.2.0.2/32\n\n[Peer]\n# NL-FREE#149\nPublicKey = {peer_k}\nEndpoint = 203.0.113.55:51820\n"
    );
    let (got_priv, srv) = parse_proton_conf(&conf).unwrap();
    assert_eq!(got_priv, priv_k);
    assert_eq!(srv.name, "NL-FREE#149");
    assert_eq!(srv.country, "NL");
    assert_eq!(srv.endpoint, "203.0.113.55:51820");
    assert_eq!(srv.public_key, peer_k);

    let bad_v6 = format!(
        "[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = [2001:db8::1]:51820\n"
    );
    assert!(parse_proton_conf(&bad_v6).is_err());

    // Потоковый парсер `/vpn/v2/logicals`: фильтрация Tier/Status/RFC1918 и учёт `down_endpoints`.
    let k1 = b64_key(1);
    let k2 = b64_key(2);
    let k3 = b64_key(3);
    let k4 = b64_key(4);
    let body = sample_logicals_json(&[
        ("NL-FREE#1", "nl", "Amsterdam", 50, 0, 1, "203.0.113.10", &k1, 1),
        ("JP-FREE#2", "JP", "Tokyo", 15, 0, 1, "203.0.113.20", &k2, 1),
        ("CH#9", "CH", "Zurich", 5, 2, 1, "203.0.113.30", &k3, 1),
        ("PRIV#1", "FR", "", 1, 0, 1, "10.0.0.1", &k4, 1),
        ("DOWN#1", "DE", "", 1, 0, 0, "203.0.113.99", &k4, 0),
    ]);
    let watched = BTreeSet::from(["203.0.113.99:51820".to_owned(), "203.0.113.10:51820".to_owned()]);
    let parsed = stream_parse_free_servers(200, &body, &watched).unwrap();
    assert_eq!(parsed.servers.len(), 2);
    assert_eq!(parsed.servers[0].name, "JP-FREE#2");
    assert_eq!(parsed.servers[1].name, "NL-FREE#1");
    assert!(parsed.down_endpoints.contains("203.0.113.99:51820"));
    assert!(!parsed.down_endpoints.contains("203.0.113.10:51820"));

    // Секреты скрыты в Debug.
    let acct = sample_free_proton(7, 2000, 1500, 1000);
    let acct_dbg = format!("{acct:?}");
    for sec in [&acct.secrets.private_key, &acct.secrets.seed, "uid-seed", "at-seed", "rt-seed"] {
        assert!(!acct_dbg.contains(sec), "утечка секрета в Debug: {acct_dbg}");
    }
    let imp_dbg = format!("{:?}", ProtonImportRequest { confs: vec![conf] });
    assert!(!imp_dbg.contains(&priv_k));
}

// B53, B54, B56, B66, п. 14: официальный гостевой поток, `Mode:"persistent"` + `Duration` + `Renew:true`,
// валидация `(interface, dns)`, однократный refresh токена на `401` и отсутствие секретов в API.
#[tokio::test]
async fn proton_b53_b54_item14_official_guest_flow_persistent_cert_and_renew_flag() {
    let mut h = H::new("fv-p-guest", 1_700_000_000).await;
    let cert_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cert_bodies_in = cert_bodies.clone();
    let fail_cert_401 = Arc::new(AtomicUsize::new(0));
    let fail_cert_401_in = fail_cert_401.clone();
    let k1 = b64_key(11);
    let k2 = b64_key(12);

    let fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        assert!(
            url.starts_with("https://vpn-api.proton.me/"),
            "только официальный API Proton: {url}"
        );
        if url.ends_with("/auth/v4/sessions") {
            (
                200,
                json!({"Code": 1000, "UID": "init-uid", "AccessToken": "init-at", "RefreshToken": "init-rt"})
                    .to_string(),
            )
        } else if url.ends_with("/auth/v4/credentialless") {
            assert_eq!(req["headers"]["x-pm-uid"], "init-uid");
            assert_eq!(req["headers"]["authorization"], "Bearer init-at");
            (
                200,
                json!({"Code": 1000, "UID": "guest-uid-1", "AccessToken": "guest-at-1", "RefreshToken": "guest-rt-1"})
                    .to_string(),
            )
        } else if url.ends_with("/vpn/v1/certificate") {
            if fail_cert_401_in.load(Ordering::SeqCst) > 0 {
                fail_cert_401_in.fetch_sub(1, Ordering::SeqCst);
                return (
                    401,
                    json!({"Code": 401, "Error": "Invalid access token"}).to_string(),
                );
            }
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            cert_bodies_in.lock().unwrap().push(body);
            (
                200,
                json!({
                    "Code": 1000,
                    "ExpirationTime": 1_700_604_800i64,
                    "RefreshTime": 1_700_518_400i64
                })
                .to_string(),
            )
        } else if url.contains("/vpn/v2/logicals") {
            assert_eq!(req["timeoutSec"], 60);
            assert_eq!(req["max"], awgm_proto::fetch::MAX_RESPONSE_LIMIT);
            (
                200,
                sample_logicals_json(&[
                    ("NL-FREE#1", "NL", "Amsterdam", 40, 0, 1, "203.0.113.10", &k1, 1),
                    ("JP-FREE#2", "JP", "Tokyo", 10, 0, 1, "203.0.113.20", &k2, 1),
                ]),
            )
        } else if url.ends_with("/auth/v4/refresh") {
            assert_eq!(req["headers"]["x-pm-uid"], "guest-uid-1");
            assert!(
                req["headers"].get("authorization").is_none(),
                "/auth/v4/refresh не должен слать Authorization"
            );
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            assert_eq!(body["UID"], "guest-uid-1");
            assert_eq!(body["RefreshToken"], "guest-rt-1");
            assert_eq!(body["ResponseType"], "token");
            assert_eq!(body["GrantType"], "refresh_token");
            assert_eq!(body["RedirectURI"], "https://protonmail.ch");
            (
                200,
                json!({"Code": 1000, "AccessToken": "guest-at-2", "RefreshToken": "guest-rt-2"})
                    .to_string(),
            )
        } else {
            panic!("неожиданный запрос Proton: {req}");
        }
    });

    let m = h.started().await;

    // B54: неполная пара (interface без dns) отклоняется 400 до сети.
    let (st_bad, v_bad) = h
        .post("/api/m/freevpn/proton/connect", &json!({"ifname": "opkgtun0"}))
        .await;
    assert_eq!((st_bad, v_bad["code"].as_str()), (400, Some("freevpn.invalid_input")));
    assert!(fs.calls().is_empty());

    // B53 + п. 14: подключение через явный маршрут (ifname + dns).
    let (st_conn, v_conn) = h
        .post(
            "/api/m/freevpn/proton/connect",
            &json!({"ifname": "opkgtun0", "dns": ["1.1.1.1"]}),
        )
        .await;
    assert_eq!(st_conn, 200, "connect failed: {v_conn}");
    assert_eq!(v_conn["source"], "free");
    assert_eq!(v_conn["hasSession"], true);
    assert_eq!(v_conn["expired"], false);
    assert_eq!(v_conn["certExpiresUnix"], 1_700_604_800i64);
    assert_eq!(v_conn["certRefreshUnix"], 1_700_518_400i64);
    assert_eq!(v_conn["servers"][0]["name"], "JP-FREE#2");

    // B66: ни один секрет не попадает в ответ connect и GET /state.
    let (_, st_json) = h.get("/api/m/freevpn/state").await;
    let combined = format!("{v_conn} {st_json}");
    for secret in [
        "privateKey",
        "accessToken",
        "refreshToken",
        "seed",
        "guest-uid-1",
        "guest-at-1",
        "guest-rt-1",
    ] {
        assert!(!combined.contains(secret), "утечка секрета {secret}: {combined}");
    }

    // Проверка п. 14 для первого сертификата: persistent + Duration, без Renew и без session.
    {
        let cbs = cert_bodies.lock().unwrap();
        assert_eq!(cbs.len(), 1);
        assert_eq!(cbs[0]["Mode"], "persistent");
        assert_eq!(cbs[0]["Duration"], PROTON_CERT_DURATION);
        assert_eq!(cbs[0]["DeviceName"], "AWG Manager");
        assert!(cbs[0].get("Renew").is_none());
        assert!(cbs[0].get("ClientPublicKeyMode").is_none());
    }

    // Явное продление с 401 -> однократный /auth/v4/refresh -> повтор с Renew: true.
    fail_cert_401.store(1, Ordering::SeqCst);
    let (st_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_ref, 200, "refresh failed: {v_ref}");
    assert_eq!(v_ref["publicKey"], v_conn["publicKey"]);
    {
        let cbs = cert_bodies.lock().unwrap();
        assert_eq!(cbs.len(), 2);
        assert_eq!(cbs[1]["Mode"], "persistent");
        assert_eq!(cbs[1]["Duration"], PROTON_CERT_DURATION);
        assert_eq!(cbs[1]["Renew"], true);
    }

    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let p = disk.proton.unwrap();
    assert_eq!(p.secrets.access_token, "guest-at-2");
    assert_eq!(p.secrets.refresh_token, "guest-rt-2");
    assert_eq!(m.stop().await, exit::OK);
}

// П. 13 (B57): устойчивая связь «туннель → открытый ключ» и сохранение сервера своего туннеля
// при выпадении его из свежего `/vpn/v2/logicals`; защита ключа и смена сервера продолжают работать.
#[tokio::test]
async fn proton_item13_tunnel_ownership_and_server_retention_after_refresh() {
    let mut h = H::new("fv-p-item13", 1_700_000_000).await;
    let initial = sample_free_proton(21, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    let pub_key = initial.public_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(initial),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();

    let refresh_round = Arc::new(AtomicUsize::new(0));
    let round_in = refresh_round.clone();
    let k3 = b64_key(33);
    let k1 = b64_key(1);
    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/vpn/v1/certificate") {
            (
                200,
                json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64})
                    .to_string(),
            )
        } else if url.contains("/vpn/v2/logicals") {
            let n = round_in.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Первый refresh: 203.0.113.10 выпал из свежей выборки (но НЕ отмечен down).
                (
                    200,
                    sample_logicals_json(&[("US-FREE#3", "US", "NY", 15, 0, 1, "203.0.113.30", &k3, 1)]),
                )
            } else {
                // Второй refresh: 203.0.113.10 явно отмечен Proton как Status: 0 (down).
                (
                    200,
                    sample_logicals_json(&[
                        ("US-FREE#3", "US", "NY", 15, 0, 1, "203.0.113.30", &k3, 1),
                        ("NL-FREE#1", "NL", "Amsterdam", 99, 0, 0, "203.0.113.10", &k1, 0),
                    ]),
                )
            }
        } else {
            panic!("неожиданный вызов: {req}");
        }
    });

    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-prtnaa"}));
    h.fake.rule("PUT", "/tunnels/", 204, json!(null));
    let m = h.started().await;

    // Создаём туннель ProtonVPN на 203.0.113.10:51820.
    let (st_cr, v_cr) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "create",
                "mode": "kernel",
                "endpoint": "203.0.113.10:51820",
                "name": "My Proton"
            }),
        )
        .await;
    assert_eq!(st_cr, 200, "create failed: {v_cr}");
    assert_eq!(v_cr["tunnelId"], "t-prtnaa");

    // Проверяем, что `POST /tunnels` отправлен с `"enabled": true` и `10.2.0.2/32`.
    let create_req = h
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == "/tunnels")
        .expect("POST /tunnels");
    assert_eq!(create_req.body["enabled"], true);
    assert_eq!(create_req.body["interface"]["addresses"], json!(["10.2.0.2/32"]));

    // Помещаем созданный туннель в ядро.
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-prtnaa",
            "My Proton",
            &pub_key,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000
        )]),
    );

    // Refresh #1: сервер 203.0.113.10 выпал из свежего списка, но обязан остаться в `servers`!
    let (st_r1, v_r1) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_r1, 200, "refresh 1 failed: {v_r1}");
    let eps: Vec<&str> = v_r1["servers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["endpoint"].as_str())
        .collect();
    assert!(eps.contains(&"203.0.113.10:51820"), "свой сервер пропал: {eps:?}");
    assert!(eps.contains(&"203.0.113.30:51820"));

    // Туннель по-прежнему распознаётся как ProtonVPN, защищает ключ от удаления и допускает swap.
    let (_, targets) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(targets["targets"][0]["isProton"], true);

    let (st_del, v_del) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
    assert_eq!((st_del, v_del["code"].as_str()), (409, Some("freevpn.key_in_use")));
    assert_eq!(v_del["details"]["tunnels"], json!(["My Proton"]));

    // Swap на новый сервер US-FREE#3 работает.
    let (st_sw, v_sw) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-prtnaa",
                "endpoint": "203.0.113.30:51820"
            }),
        )
        .await;
    assert_eq!(st_sw, 200, "swap failed: {v_sw}");

    // Refresh #2: сервер 203.0.113.10 помечен `down` — в список не возвращается.
    let (st_r2, v_r2) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_r2, 200);
    let eps2: Vec<&str> = v_r2["servers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["endpoint"].as_str())
        .collect();
    assert!(!eps2.contains(&"203.0.113.10:51820"), "снятый сервер не должен оставаться: {eps2:?}");
    assert_eq!(m.stop().await, exit::OK);
}

// П. 15 (B58): истёкший ключ запрещает `create` и `swap` (`409 freevpn.proton_key_expired`),
// автопродление при неудаче не повторяется по таймеру, а срабатывает ровно один раз на
// `CoreEvent::IfaceChanged` (возврат сети); при мёртвой сессии один раз регистрирует новый ключ.
#[tokio::test]
async fn proton_item15_expired_key_blocks_create_and_swap_and_auto_renews_on_deadline_and_network_return() {
    // Часть 1: истёкший ключ блокирует create и swap; сеть лежит → 1 неудачная попытка →
    // после `IfaceChanged::IfIpChanged` продлевается и снимает блокировку.
    {
        let mut h = H::new("fv-p-item15a", 1_700_600_100).await;
        let expired_acct = sample_free_proton(31, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let pub_key = expired_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-expeaa".to_owned()],
                proton: Some(expired_acct),
                proton_tunnels: vec![ProtonTunnel {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-expeaa".to_owned(),
                    public_key: pub_key.clone(),
                }],
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-expeaa",
                "ProtonExp",
                &pub_key,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "offline"}).to_string());
            }
            if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v2/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 20, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        assert_eq!(fs.calls().len(), 1, "ровно одна попытка автопродления при старте");

        // GET /state показывает expired=true и protonError.
        let (_, st1) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st1["proton"]["expired"], true);
        assert!(!st1["protonError"].as_str().unwrap_or("").is_empty());

        // Истёкший ключ блокирует и create, и swap без обращений к POST/PUT /tunnels.
        let (st_c, v_c) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820"
                }),
            )
            .await;
        assert_eq!((st_c, v_c["code"].as_str()), (409, Some("freevpn.proton_key_expired")));

        let (st_s, v_s) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-expeaa",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!((st_s, v_s["code"].as_str()), (409, Some("freevpn.proton_key_expired")));
        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.path.starts_with("/tunnels") && (r.method == "POST" || r.method == "PUT"))),
            "с истёкшим ключом ядро не должно получать POST/PUT /tunnels"
        );

        // Вернулся интернет (`IfaceChanged` `ifipchanged`): автопродление повторяется ровно один раз и проходит!
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;

        let (_, st2) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st2["proton"]["expired"], false);
        assert_eq!(st2["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert!(st2.get("protonError").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: мёртвая сессия (401 + 400 на /auth/v4/refresh) → автопродление один раз
    // регистрирует новый ключ, а при провале регистрации фиксирует `needKey` и останавливает автозамену.
    {
        let mut h = H::new("fv-p-item15b", 1_700_600_100).await;
        let dead_acct = sample_free_proton(32, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(dead_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired session"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (400, json!({"Code": 10013, "Error": "invalid refresh token"}).to_string())
            } else if url.ends_with("/auth/v4/sessions") {
                (503, json!({"Code": 503, "Error": "guest service down"}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_need_key").await;
        let calls_after_stop = fs.calls().len();
        assert_eq!(calls_after_stop, 3, "cert(401) -> refresh(400) -> sessions(503)");

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(
            !disk.proton.unwrap().need_key.is_empty(),
            "needKey обязан сохраняться на диск"
        );

        // Повторное событие сети НЕ должно снова дергать API при установленном `needKey`.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        let (_, st_now) = h.get("/api/m/freevpn/state").await;
        assert!(!st_now["proton"]["needKey"].as_str().unwrap_or("").is_empty());
        assert_eq!(fs.calls().len(), calls_after_stop);
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 3: код 2500 (`PROTON_CODE_KEY_CONFLICT`) при `POST /proton/refresh` автоматически
    // регистрирует новый ключ и переводит на него собственный туннель без удаления.
    {
        let mut h = H::new("fv-p-item15c", 1_700_000_000).await;
        let acct = sample_free_proton(33, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-confaa".to_owned()],
                proton: Some(acct),
                proton_tunnels: vec![ProtonTunnel {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-confaa".to_owned(),
                    public_key: old_pub.clone(),
                }],
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-confaa",
                "ProtonConf",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k1 = b64_key(1);
        let cert_hit = Arc::new(AtomicUsize::new(0));
        let cert_hit_in = cert_hit.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                if cert_hit_in.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        400,
                        json!({"Code": PROTON_CODE_KEY_CONFLICT, "Error": "key conflict"})
                            .to_string(),
                    )
                } else {
                    (
                        200,
                        json!({"Code": 1000, "ExpirationTime": 1_700_900_000i64, "RefreshTime": 1_700_810_000i64})
                            .to_string(),
                    )
                }
            } else if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-c2500", "AccessToken": "a-c2500", "RefreshToken": "r-c2500"}).to_string())
            } else if url.contains("/vpn/v2/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let (st_r, v_r) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r, 200, "refresh after code 2500 failed: {v_r}");
        assert_ne!(v_r["publicKey"].as_str().unwrap(), old_pub);
        assert!(v_r.get("oldKeys").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// П. 16 (B59): «Смена ключа» без удаления собственного туннеля, сохранение его сервера и полей
// (`qlen`, `persistentKeepalive`), восстановление после частичного сбоя перевода и отказ на чужом туннеле.
#[tokio::test]
async fn proton_item16_rotate_key_moves_owned_tunnel_without_deleting_and_recovers_partial_move() {
    // 1. Успешная смена ключа с переводом собственного туннеля и сохранением выпавшего сервера + qlen.
    {
        let mut h = H::new("fv-p-item16a", 1_700_000_000).await;
        let acct = sample_free_proton(41, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-moveaa".to_owned()],
                proton: Some(acct),
                proton_tunnels: vec![ProtonTunnel {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-moveaa".to_owned(),
                    public_key: old_pub.clone(),
                }],
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-moveaa",
                "ProtonMain",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                777
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u2", "AccessToken": "a2", "RefreshToken": "r2"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else if url.contains("/vpn/v2/logicals") {
                // Прежний сервер 203.0.113.10 выпал из нового списка, но не отмечен down!
                (
                    200,
                    sample_logicals_json(&[("CH-FREE#9", "CH", "Zurich", 10, 0, 1, "203.0.113.90", &k9, 1)]),
                )
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });

        let m = h.started().await;
        let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st, 200, "rotate key failed: {v}");
        let new_pub = v["publicKey"].as_str().unwrap().to_owned();
        assert_ne!(new_pub, old_pub);
        assert!(v.get("oldKeys").is_none(), "oldKeys обязан очиститься после перевода: {v}");

        let put_req = h
            .fake
            .requests()
            .into_iter()
            .find(|r| r.method == "PUT" && r.path == "/tunnels/t-moveaa")
            .expect("PUT /tunnels/t-moveaa");
        assert_eq!(put_req.body["peer"]["endpoint"], "203.0.113.10:51820");
        assert_eq!(put_req.body["peer"]["persistentKeepalive"], "25");
        assert_eq!(put_req.body["interface"]["awg"]["qlen"], 777);
        let sent_priv = put_req.body["interface"]["privateKey"].as_str().unwrap();
        assert_eq!(public_key_of(sent_priv).unwrap(), new_pub);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton_tunnels[0].public_key, new_pub);
        assert!(disk.proton.unwrap().old_keys.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Частичный сбой перевода (PUT -> 503) оставляет `oldKeys` и `protonMoveError`, а
    // последующее событие `TunnelChanged` доводит перевод до конца.
    {
        let mut h = H::new("fv-p-item16b", 1_700_000_000).await;
        let acct = sample_free_proton(42, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-partaa".to_owned()],
                proton: Some(acct),
                proton_tunnels: vec![ProtonTunnel {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-partaa".to_owned(),
                    public_key: old_pub.clone(),
                }],
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-partaa",
                "ProtonPart",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule(
            "PUT",
            "/tunnels/",
            503,
            json!({"code": "unavailable", "message": "туннель занят"}),
        );

        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u3", "AccessToken": "a3", "RefreshToken": "r3"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else if url.contains("/vpn/v2/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let (st, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st, 502);

        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_mid["proton"]["oldKeys"], json!([old_pub]));
        assert!(!st_mid["protonMoveError"].as_str().unwrap_or("").is_empty());

        // Ядро готово — по событию `TunnelChanged` (другого туннеля, без эха) перевод доводится!
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other2".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;

        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none());
        assert!(st_done.get("protonMoveError").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. Чужой туннель на прежнем ключе Proton -> 409 freevpn.key_in_use ДО обращения к API Proton.
    {
        let mut h = H::new("fv-p-item16c", 1_700_000_000).await;
        let acct = sample_free_proton(43, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-fornaa",
                "UserProton",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                false,
                1000
            )]),
        );
        let fs = FetchServer::install(&mut h, |req| {
            panic!("сетевой запрос к Proton не должен уходить при чужом туннеле: {req}")
        });
        let m = h.started().await;
        let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!((st, v["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert_eq!(v["details"]["tunnels"], json!(["UserProton"]));
        assert!(fs.calls().is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// П. 17 (B60): немедленная запись токенов (в `pendingProton` / после `/auth/v4/refresh`) и срока
// сертификата до загрузки `/vpn/v2/logicals`; переживание закрытия HTTP-клиента и `SIGTERM`.
#[tokio::test]
async fn proton_item17_client_abort_sigterm_and_mid_flow_failure_preserve_tokens_and_cert_expiry() {
    // 1. Сбой `/vpn/v2/logicals` после `/vpn/v1/certificate` при connect сохраняет токены и срок;
    //    последующий `refresh` подгружает серверы без создания новой гостевой сессии.
    {
        let mut h = H::new("fv-p-item17a", 1_700_000_000).await;
        let fail_logicals = Arc::new(AtomicUsize::new(1));
        let fail_in = fail_logicals.clone();
        let sessions = Arc::new(AtomicUsize::new(0));
        let sessions_in = sessions.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") {
                sessions_in.fetch_add(1, Ordering::SeqCst);
                (200, json!({"Code": 1000, "UID": "u17a", "AccessToken": "a17a", "RefreshToken": "r17a"}).to_string())
            } else if url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u17a", "AccessToken": "a17a", "RefreshToken": "r17a"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_604_800i64, "RefreshTime": 1_700_518_400i64}).to_string())
            } else if url.contains("/vpn/v2/logicals") {
                if fail_in.load(Ordering::SeqCst) > 0 {
                    fail_in.fetch_sub(1, Ordering::SeqCst);
                    (502, json!({"Code": 502, "Error": "upstream down"}).to_string())
                } else {
                    (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let (st_c, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st_c, 502);

        // На диске УЖЕ сохранены токены и срок сертификата!
        let disk_mid: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let p_mid = disk_mid.proton.expect("аккаунт обязан сохраниться до /logicals");
        assert_eq!(p_mid.secrets.uid, "u17a");
        assert_eq!(p_mid.secrets.access_token, "a17a");
        assert_eq!(p_mid.cert_expires_unix, 1_700_604_800i64);
        assert!(disk_mid.pending_proton.is_none());

        // Явный refresh докачивает серверы, не заводя новую гостевую сессию.
        let (st_r, v_r) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r, 200, "refresh failed: {v_r}");
        assert_eq!(v_r["servers"].as_array().unwrap().len(), 1);
        assert_eq!(sessions.load(Ordering::SeqCst), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Refresh: 401 -> ротация токенов -> cert (новый срок) -> сбой /logicals:
    //    и новые токены, и новый срок сертификата уже на диске.
    {
        let mut h = H::new("fv-p-item17b", 1_700_000_000).await;
        let acct = sample_free_proton(52, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let first_cert = Arc::new(AtomicUsize::new(1));
        let first_cert_in = first_cert.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                if first_cert_in.fetch_sub(1, Ordering::SeqCst) > 0 {
                    (401, json!({"Code": 401, "Error": "expired"}).to_string())
                } else {
                    (200, json!({"Code": 1000, "ExpirationTime": 1_700_999_999i64, "RefreshTime": 1_700_900_000i64}).to_string())
                }
            } else if url.ends_with("/auth/v4/refresh") {
                (200, json!({"Code": 1000, "AccessToken": "at-rot-17b", "RefreshToken": "rt-rot-17b"}).to_string())
            } else if url.contains("/vpn/v2/logicals") {
                (500, json!({"Code": 500, "Error": "broken logicals"}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let (st_r, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r, 502);
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let p = disk.proton.unwrap();
        assert_eq!(p.secrets.access_token, "at-rot-17b");
        assert_eq!(p.secrets.refresh_token, "rt-rot-17b");
        assert_eq!(p.cert_expires_unix, 1_700_999_999i64);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. Обрыв HTTP-клиента (закрытая вкладка) посреди `POST /proton/connect` не теряет токены:
    //    `spawn_op` доводит запись до диска и удерживает дренаж при остановке.
    {
        let mut h = H::new("fv-p-item17c", 1_700_000_000).await;
        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let (rel_tx, rel_rx) = std::sync::mpsc::channel::<()>();
        let rel_rx = Arc::new(Mutex::new(rel_rx));
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-disc", "AccessToken": "a-disc", "RefreshToken": "r-disc"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                let _ = rel_rx.lock().unwrap().recv();
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_777_000i64, "RefreshTime": 1_700_700_000i64}).to_string())
            } else if url.contains("/vpn/v2/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/connect", &json!({})).await;
        recv_timeout(&mut cert_rx, "вход в /vpn/v1/certificate").await;
        // Имитируем закрытие вкладки браузера посреди запроса /vpn/v1/certificate.
        drop(sock);

        // До ответа /certificate выданные токены уже сохранены в `pendingProton`!
        let disk_mid: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_mid.pending_proton.as_ref().unwrap().secrets.uid, "u-disc");

        rel_tx.send(()).unwrap();
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        let disk_done: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.proton.as_ref().unwrap().secrets.uid, "u-disc");
        assert_eq!(disk_done.proton.as_ref().unwrap().cert_expires_unix, 1_700_777_000i64);
        assert!(disk_done.pending_proton.is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4. `SIGTERM` во время `/vpn/v1/certificate` оставляет рабочий аккаунт целым и сохраняет
    //    выданные токены в `pendingProton`; повторный `connect` подхватывает черновик без новой сессии.
    {
        let mut h = H::new("fv-p-item17d", 1_700_000_000).await;
        let working = sample_free_proton(54, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let working_pub = working.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(working),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let (rel_tx, rel_rx) = std::sync::mpsc::channel::<()>();
        let rel_rx = Arc::new(Mutex::new(rel_rx));
        let _fs1 = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-draft", "AccessToken": "a-draft", "RefreshToken": "r-draft"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                let _ = rel_rx.lock().unwrap().recv();
                (200, json!({"Code": 1000}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m1 = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/connect", &json!({})).await;
        recv_timeout(&mut cert_rx, "пауза на /certificate перед SIGTERM").await;
        drop(sock);
        assert_eq!(m1.stop().await, exit::OK);
        let _ = rel_tx.send(());

        let disk_after_stop: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(
            disk_after_stop.proton.as_ref().unwrap().public_key,
            working_pub,
            "рабочий аккаунт не должен быть затёрт до успеха /certificate"
        );
        assert_eq!(
            disk_after_stop.pending_proton.as_ref().unwrap().secrets.uid,
            "u-draft",
            "выданные токены черновика обязаны сохраниться в pendingProton"
        );

        // После перезапуска повторный `connect` использует сохранённый `pendingProton` (0 вызовов /sessions).
        let k1 = b64_key(1);
        let fs2 = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                assert_eq!(req["headers"]["x-pm-uid"], "u-draft");
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_888_000i64, "RefreshTime": 1_700_800_000i64}).to_string())
            } else if url.contains("/vpn/v2/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("при живом pendingProton не должна заводиться новая сессия: {req}");
            }
        });
        let m2 = h.started().await;
        let (st2, v2) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st2, 200, "resume pendingProton failed: {v2}");
        assert_eq!(v2["certExpiresUnix"], 1_700_888_000i64);
        assert_eq!(fs2.calls().len(), 2);
        assert_eq!(m2.stop().await, exit::OK);
    }
}

// B55, B59 и изоляция WARP ↔ Proton: импорт `.conf` без сессии (`proton_no_session` на refresh),
// удаление только при свободном ключе, запрет cross-provider swap и конфликта ключа с WARP.
#[tokio::test]
async fn proton_b55_b59_import_custom_no_session_delete_and_warp_isolation() {
    let h = H::new("fv-p-iso", 1_700_000_000).await;
    let (warp_priv, warp_pub) = keypair_from_secret_bytes([61u8; 32]);
    let warp_acct = WarpAccount {
        id: "warp-iso".to_owned(),
        token: "tok-iso".to_owned(),
        private_key: warp_priv.clone(),
        public_key: warp_pub.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        address_v6: String::new(),
        client_id: "AQID".to_owned(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: 100,
        token_origin: TokenOrigin::Official,
    };
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(warp_acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let m = h.started().await;

    // Конфликт ключа с WARP при импорте Proton -> 409 freevpn.key_in_use.
    let peer_k = b64_key(71);
    let clash_conf = format!(
        "[Interface]\nPrivateKey = {warp_priv}\n[Peer]\n# NL-FREE#1\nPublicKey = {peer_k}\nEndpoint = 203.0.113.10:51820\n"
    );
    let (st_cl, v_cl) = h
        .post("/api/m/freevpn/proton/import", &json!({"confs": [clash_conf]}))
        .await;
    assert_eq!((st_cl, v_cl["code"].as_str()), (409, Some("freevpn.key_in_use")));

    // Нормальный импорт своего `.conf` -> source="custom", hasSession=false.
    let (custom_priv, custom_pub) = keypair_from_secret_bytes([62u8; 32]);
    let ok_conf = format!(
        "[Interface]\nPrivateKey = {custom_priv}\n[Peer]\n# CH-FREE#7\nPublicKey = {peer_k}\nEndpoint = 203.0.113.70:51820\n"
    );
    let (st_im, v_im) = h
        .post("/api/m/freevpn/proton/import", &json!({"confs": [ok_conf]}))
        .await;
    assert_eq!(st_im, 200, "import failed: {v_im}");
    assert_eq!(v_im["source"], "custom");
    assert_eq!(v_im["hasSession"], false);
    assert_eq!(v_im["publicKey"], custom_pub);

    // Refresh на импортированном аккаунте без сессии -> 409 freevpn.proton_no_session.
    let (st_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(
        (st_ref, v_ref["code"].as_str()),
        (409, Some("freevpn.proton_no_session"))
    );

    // Cross-provider: WARP-туннель нельзя сменить с provider="proton", Proton-туннель — с provider="warp".
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-prtn62"}));
    let (st_cr, _) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "create",
                "mode": "kernel",
                "endpoint": "203.0.113.70:51820"
            }),
        )
        .await;
    assert_eq!(st_cr, 200);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-prtn62",
            "ProtonVPN",
            &custom_pub,
            &peer_k,
            "203.0.113.70:51820",
            true,
            1000
        )]),
    );
    let (st_cross, v_cross) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "warp",
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-prtn62",
                "endpoint": "162.159.192.1:2408"
            }),
        )
        .await;
    assert_eq!((st_cross, v_cross["code"].as_str()), (403, Some("freevpn.not_owned")));

    // Удаление туннеля освобождает ключ и очищает `proton_tunnels`, после чего `proton/delete` проходит.
    let mut ev_rx = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-prtn62".parse::<TunnelId>().unwrap(),
    });
    wait_event_reason(&mut ev_rx, "tunnel_deleted").await;

    let (st_del, v_del) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
    assert_eq!(st_del, 200, "delete failed: {v_del}");
    assert_eq!(v_del["deleted"], true);

    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(disk.proton.is_none());
    assert!(disk.proton_tunnels.is_empty());
    assert_eq!(m.stop().await, exit::OK);
}

// П. 15 (B58): одноразовый дедлайн `certRefreshUnix` срабатывает ровно один раз при наступлении
// срока, а устаревший на 48ч список серверов НЕ вызывает TTL-обновление до наступления дедлайна.
#[tokio::test]
async fn proton_item15_one_shot_deadline_fires_once_and_no_24h_server_ttl() {
    let now = 1_700_000_000i64;
    let refresh_at = now + 600;
    let expires_at = now + 86_400;
    let mut h = H::new("fv-p-deadline", now).await;
    // Список серверов старше 48 часов: при отсутствии 24ч TTL-кэша сеть не должна дергаться.
    let acct = sample_free_proton(71, expires_at, refresh_at, now - 48 * 3600);
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();

    let cert_calls = Arc::new(AtomicUsize::new(0));
    let cert_calls_in = cert_calls.clone();
    let k1 = b64_key(1);
    let fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/vpn/v1/certificate") {
            cert_calls_in.fetch_add(1, Ordering::SeqCst);
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            assert_eq!(body["Mode"], "persistent");
            assert_eq!(body["Duration"], PROTON_CERT_DURATION);
            assert_eq!(body["Renew"], true);
            (
                200,
                json!({
                    "Code": 1000,
                    "ExpirationTime": expires_at + 7 * 86_400,
                    "RefreshTime": expires_at + 6 * 86_400
                })
                .to_string(),
            )
        } else if url.contains("/vpn/v2/logicals") {
            (
                200,
                sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 12, 0, 1, "203.0.113.10", &k1, 1)]),
            )
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let mut ev_rx = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut ev_rx, "ready").await;

    // Даже при событии сети до `certRefreshUnix` 48-часовой кэш серверов не запускает обновление.
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "PPPoE0".to_owned(),
        hook: HookName::IfIpChanged,
    });
    let (_, st_before) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_before["proton"]["expired"], false);
    assert!(
        fs.calls().is_empty(),
        "до certRefreshUnix и без TTL-кэша сетевых запросов быть не должно: {:?}",
        fs.calls()
    );

    // Сдвигаем управляемые часы и виртуальный таймер Tokio к одноразовому дедлайну (без sleep).
    tokio::time::pause();
    h.clock.store(refresh_at, Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(601)).await;
    tokio::time::resume();

    wait_event_reason(&mut ev_rx, "proton_refreshed").await;
    assert_eq!(cert_calls.load(Ordering::SeqCst), 1);

    let (_, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_after["proton"]["certExpiresUnix"], expires_at + 7 * 86_400);
    assert_eq!(st_after["proton"]["certRefreshUnix"], expires_at + 6 * 86_400);
    assert_eq!(m.stop().await, exit::OK);
}

// B58: защита от цикла повторного продления, когда сервер возвращает `RefreshTime <= now`
// (при ещё действующем `ExpirationTime`) или при спешащих часах роутера (`PROTON_CLOCK_HINT`),
// а также граничные случаи `apply_cert_times` / `is_expired`.
#[tokio::test]
async fn proton_b58_no_repeat_loop_when_refresh_time_not_in_future_and_clock_ahead() {
    // Граничные случаи `apply_cert_times` и `is_expired` (по Go-эталону #1480/#1482).
    {
        let mut a = sample_free_proton(72, 0, 0, 1000);
        apply_cert_times(&mut a, 0, 0, 10_000);
        assert_eq!(a.cert_expires_unix, 10_000 + 7 * 86_400);
        assert_eq!(a.cert_refresh_unix, a.cert_expires_unix - 86_400);
        assert!(!a.is_expired(a.cert_expires_unix - 1));
        assert!(a.is_expired(a.cert_expires_unix));

        apply_cert_times(&mut a, 500_000, 600_000, 10_000);
        assert_eq!(a.cert_expires_unix, 500_000);
        assert_eq!(a.cert_refresh_unix, 500_000 - 86_400);

        apply_cert_times(&mut a, 500_000, 500_000, 10_000);
        assert_eq!(a.cert_refresh_unix, 500_000);

        a.source = ProtonSource::Custom;
        assert!(!a.is_expired(999_999));
    }

    // Часть A: сервер возвращает `RefreshTime <= now`, `ExpirationTime > now` — ровно 1 продление.
    {
        let now = 1_700_600_000i64;
        let mut h = H::new("fv-p-noloop-a", now).await;
        let acct = sample_free_proton(73, now + 10_000, now - 100, now);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_calls_in = cert_calls.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_calls_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": now + 3_600,
                        "RefreshTime": now - 10
                    })
                    .to_string(),
                )
            } else if url.contains("/vpn/v2/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["expired"], false);
        assert_eq!(st["proton"]["certExpiresUnix"], now + 3_600);
        assert_eq!(st["proton"]["certRefreshUnix"], now - 10);
        assert!(st.get("protonError").is_none());
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть B: часы роутера спешат (`ExpirationTime <= now` после продления) — ровно 1 продление + подсказка.
    {
        let now = 1_705_000_000i64;
        let mut h = H::new("fv-p-noloop-b", now).await;
        let acct = sample_free_proton(74, now - 1000, now - 2000, now);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_calls_in = cert_calls.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_calls_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": now - 500,
                        "RefreshTime": now - 1500
                    })
                    .to_string(),
                )
            } else if url.contains("/vpn/v2/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_clock_skew").await;
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["expired"], true);
        assert!(
            st["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("проверьте время роутера")
        );
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B53, B56, B58: классификация статусов `/auth/v4/refresh` (403/429/500 не убивают сессию и не
// заменяют ключ), строгий успех `HTTP 200 && Code == 1000` и видимость `needKey` в `protonError`
// сразу после перезапуска модуля.
#[tokio::test]
async fn proton_b56_refresh_status_classification_and_strict_code_1000() {
    for refresh_status in [403u16, 429u16, 500u16] {
        let mut h = H::new(&format!("fv-p-cls-{refresh_status}"), 1_700_000_000).await;
        let acct = sample_free_proton(75, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let orig_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired token"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (
                    refresh_status,
                    json!({"Code": refresh_status, "Error": "temporary"}).to_string(),
                )
            } else {
                panic!("статус {refresh_status} не должен заводить новую сессию: {req}");
            }
        });

        let m = h.started().await;
        let (st_r, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        let want_http = if refresh_status == 429 { 429 } else { 502 };
        assert_eq!(st_r, want_http);
        assert_eq!(fs.calls().len(), 2);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.unwrap().public_key, orig_pub);
        assert_eq!(m.stop().await, exit::OK);
    }

    // Код 1001 при HTTP 200 отклоняется (как в Go: успех только HTTP 200 && Code == 1000),
    // а сохранённый `needKey` виден в `GET /state.protonError` сразу после перезапуска.
    let mut h = H::new("fv-p-code1000", 1_700_000_000).await;
    let mut acct = sample_free_proton(76, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    acct.need_key = "требуется смена ключа".to_owned();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let _fs = FetchServer::install(&mut h, |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/vpn/v1/certificate") {
            (200, json!({"Code": 1001, "Error": "multi"}).to_string())
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let m = h.started().await;
    let (_, st_init) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_init["protonError"], "требуется смена ключа");

    let (st_ref, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_ref, 502);
    assert_eq!(m.stop().await, exit::OK);
}

// П. 16 (B59): при смене ключа, если прежний сервер туннеля отмечен Proton как `down`,
// перевод детерминированно выбирает лучший доступный сервер из нового списка, сохраняя
// посторонние поля туннеля (`qlen`, `persistentKeepalive`), и `delete` очищает `protonTunnels`.
#[tokio::test]
async fn proton_item16_down_server_fallback_and_delete_clears_bindings() {
    let mut h = H::new("fv-p-downfb", 1_700_000_000).await;
    let acct = sample_free_proton(77, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    let old_pub = acct.public_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            owned: vec!["t-downaa".to_owned()],
            proton: Some(acct),
            proton_tunnels: vec![ProtonTunnel {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-downaa".to_owned(),
                public_key: old_pub.clone(),
            }],
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-downaa",
            "ProtonDown",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            888
        )]),
    );
    h.fake.rule("PUT", "/tunnels/", 204, json!(null));

    let k1 = b64_key(1);
    let k8 = b64_key(8);
    let k8_in = k8.clone();
    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
            (200, json!({"Code": 1000, "UID": "u-df", "AccessToken": "a-df", "RefreshToken": "r-df"}).to_string())
        } else if url.ends_with("/vpn/v1/certificate") {
            (200, json!({"Code": 1000, "ExpirationTime": 1_700_800_000i64, "RefreshTime": 1_700_710_000i64}).to_string())
        } else if url.contains("/vpn/v2/logicals") {
            (
                200,
                sample_logicals_json(&[
                    ("NL-FREE#1", "NL", "Amsterdam", 99, 0, 0, "203.0.113.10", &k1, 0),
                    ("SE-FREE#8", "SE", "Stockholm", 12, 0, 1, "203.0.113.80", &k8_in, 1),
                ]),
            )
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let m = h.started().await;
    let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
    assert_eq!(st, 200, "rotate with down server failed: {v}");
    let new_pub = v["publicKey"].as_str().unwrap().to_owned();
    assert_ne!(new_pub, old_pub);

    let put_req = h
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT" && r.path == "/tunnels/t-downaa")
        .expect("PUT /tunnels/t-downaa");
    assert_eq!(put_req.body["peer"]["endpoint"], "203.0.113.80:51820");
    assert_eq!(put_req.body["peer"]["publicKey"], k8);
    assert_eq!(put_req.body["peer"]["persistentKeepalive"], "25");
    assert_eq!(put_req.body["interface"]["awg"]["qlen"], 888);
    assert_eq!(
        public_key_of(put_req.body["interface"]["privateKey"].as_str().unwrap()).unwrap(),
        new_pub
    );

    // Освобождаем туннель и удаляем аккаунт: `proton_tunnels` очищается.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let (st_del, _) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
    assert_eq!(st_del, 200);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(disk.proton.is_none());
    assert!(disk.proton_tunnels.is_empty());
    assert_eq!(m.stop().await, exit::OK);
}
