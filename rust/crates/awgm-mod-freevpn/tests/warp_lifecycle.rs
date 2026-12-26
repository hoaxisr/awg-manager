//! Тесты рабочего асинхронного пути Cloudflare WARP (`warp_http` + `warp` + `fetch` + `data`)
//! через настоящий `FetchClient` (без мок-трейтов `WarpTransport` и `TunnelDirectory`).

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::data::{DATA_SCHEMA_VERSION, ModuleData, PendingCreate, read_store};
use awgm_mod_freevpn::fetch::{FetchClient, FetchError, FetchRequest, FetchRoute};
use awgm_mod_freevpn::warp::{
    self, API_BASE_ALT, API_BASE_PRIMARY, ApplyRequest, AwgParams, AwgParamsPatch, ConfOptions,
    ConfigPatch, ExportRequest, LicenseWarning, Protocol, PublicTokenOrigin, RegisterRequest,
    TargetMode, TokenOrigin, TunnelAccount, TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount,
};
use awgm_mod_freevpn::warp_http::{self, CreateNewParams, RegisterParams, WARP_API_TIMEOUT_SEC};
use awgm_proto::tunnel::TunnelState;
use awgm_store::StoreHandle;
use serde_json::{Value, json};
use tokio::sync::watch;

#[derive(Debug, Clone)]
struct RecordedCall {
    method: String,
    url: String,
    headers: BTreeMap<String, String>,
    body: String,
    timeout_sec: Option<u64>,
}

#[derive(Debug, Clone)]
enum FakeReply {
    Http { status: u16, body: String },
    Exit { code: u8, stderr: String },
}

impl FakeReply {
    fn ok(status: u16, body: impl Into<String>) -> Self {
        Self::Http {
            status,
            body: body.into(),
        }
    }

    fn exit(code: u8, stderr: impl Into<String>) -> Self {
        Self::Exit {
            code,
            stderr: stderr.into(),
        }
    }
}

type ResponderFn = dyn Fn(&RecordedCall) -> FakeReply + Send + Sync;

/// Настоящий `FetchClient`, работающий с фейковым скриптом `awgm-fetch` через пару POSIX FIFO.
struct FakeFetch {
    _dir: TmpDir,
    client: FetchClient,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    wake_req: Option<std::fs::File>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FakeFetch {
    fn new<F>(name: &str, responder: F) -> Self
    where
        F: Fn(&RecordedCall) -> FakeReply + Send + Sync + 'static,
    {
        Self::with_stop(name, None, responder)
    }

    fn with_stop<F>(name: &str, stop: Option<watch::Receiver<bool>>, responder: F) -> Self
    where
        F: Fn(&RecordedCall) -> FakeReply + Send + Sync + 'static,
    {
        let dir = TmpDir::new(name);
        let req_fifo = dir.join("req.fifo");
        let resp_fifo = dir.join("resp.fifo");
        for fifo in [&req_fifo, &resp_fifo] {
            let status = Command::new("mkfifo").arg(fifo).status().expect("mkfifo");
            assert!(status.success(), "mkfifo failed");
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

        let script = write_script(
            &dir,
            "fake-fetch.sh",
            &format!(
                "#!/bin/sh\n\
                 IFS= read -r line\n\
                 printf '%s\\n' \"$line\" > '{}'\n\
                 IFS= read -r rdir < '{}'\n\
                 if [ -s \"$rdir/stderr\" ]; then cat \"$rdir/stderr\" >&2; fi\n\
                 if [ -s \"$rdir/stdout\" ]; then cat \"$rdir/stdout\"; fi\n\
                 IFS= read -r code < \"$rdir/code\"\n\
                 exit \"$code\"\n",
                req_fifo.display(),
                resp_fifo.display()
            ),
        );

        let calls = Arc::new(Mutex::new(Vec::new()));
        let calls_in = calls.clone();
        let reply_root = dir.join("replies");
        std::fs::create_dir(&reply_root).unwrap();
        let responder: Box<ResponderFn> = Box::new(responder);
        let seq = AtomicUsize::new(1);

        let worker = std::thread::spawn(move || {
            let br = BufReader::new(req_rw);
            for line in br.lines() {
                let Ok(line) = line else { break };
                if line == "__DONE__" {
                    break;
                }
                let val: Value = serde_json::from_str(&line).expect("HttpRequest JSON");
                let headers = val["headers"]
                    .as_object()
                    .map(|obj| {
                        obj.iter()
                            .filter_map(|(k, v)| {
                                v.as_str().map(|s| (k.to_ascii_lowercase(), s.to_owned()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let call = RecordedCall {
                    method: val["method"].as_str().unwrap_or_default().to_owned(),
                    url: val["url"].as_str().unwrap_or_default().to_owned(),
                    headers,
                    body: val["body"].as_str().unwrap_or_default().to_owned(),
                    timeout_sec: val["timeoutSec"].as_u64(),
                };
                calls_in.lock().unwrap().push(call.clone());
                let reply = responder(&call);

                let n = seq.fetch_add(1, Ordering::Relaxed);
                let rdir = reply_root.join(format!("r{n}"));
                std::fs::create_dir(&rdir).unwrap();
                match reply {
                    FakeReply::Http { status, body } => {
                        let head = json!({"status": status, "headers": {}}).to_string();
                        std::fs::write(rdir.join("stdout"), format!("{head}\n{body}")).unwrap();
                        std::fs::write(rdir.join("code"), "0\n").unwrap();
                    }
                    FakeReply::Exit { code, stderr } => {
                        std::fs::write(rdir.join("stderr"), format!("{stderr}\n")).unwrap();
                        std::fs::write(rdir.join("code"), format!("{code}\n")).unwrap();
                    }
                }
                let _ = writeln!(resp_rw, "{}", rdir.display());
                let _ = resp_rw.flush();
            }
        });

        let client = FetchClient::new(Some(script), stop);
        Self {
            _dir: dir,
            client,
            calls,
            wake_req: Some(wake_req),
            worker: Some(worker),
        }
    }

    fn client(&self) -> &FetchClient {
        &self.client
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for FakeFetch {
    fn drop(&mut self) {
        if let Some(mut f) = self.wake_req.take() {
            let _ = f.write_all(b"__DONE__\n");
            let _ = f.flush();
        }
        if let Some(handle) = self.worker.take() {
            let res = handle.join();
            if !std::thread::panicking() {
                res.expect("поток FakeFetch завершился с паникой");
            }
        }
    }
}

fn open_store(dir: &TmpDir, initial: Option<&ModuleData>) -> (PathBuf, StoreHandle<ModuleData>) {
    let path = dir.join("freevpn.json");
    if let Some(data) = initial {
        std::fs::write(&path, serde_json::to_vec_pretty(data).unwrap()).unwrap();
    }
    let store = awgm_store::load::<ModuleData>(path.clone(), DATA_SCHEMA_VERSION, |_| {}).unwrap();
    (path, store)
}

fn read_disk_data(path: &Path) -> ModuleData {
    let raw = std::fs::read(path).expect("файл данных должен существовать на диске");
    serde_json::from_slice(&raw).expect("валидный JSON файла данных")
}

fn reg_ok_json(id: &str, token: &str, warp_enabled: bool, account_type: &str, license: &str) -> String {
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

fn sample_official_account(id: &str, token: &str, seed: [u8; 32]) -> WarpAccount {
    let (priv_k, pub_k) = warp::keypair_from_secret_bytes(seed);
    WarpAccount {
        id: id.to_owned(),
        token: token.to_owned(),
        private_key: priv_k,
        public_key: pub_k,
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
    }
}

/// Исполняемый файл пишет `install`: дескриптор записи этого процесса попал бы в чужой `fork`
/// параллельного теста и дал бы ETXTBSY при запуске.
fn write_script(dir: &TmpDir, name: &str, body: &str) -> PathBuf {
    let src = dir.join(format!("{name}.src"));
    let path = dir.join(name);
    std::fs::write(&src, body).unwrap();
    let status = Command::new("install")
        .arg("-m755")
        .arg(&src)
        .arg(&path)
        .status()
        .expect("install -m755");
    assert!(status.success(), "install -m755 failed");
    path
}

// B1, B2, B4: двухшаговая регистрация v0a4005 (POST /reg + PATCH warp_enabled),
// запись черновика pendingRegister на диск сразу после POST /reg (до PATCH), срок запроса 15 с,
// бесплатная лицензия не сохраняется; некорректный ответ откатывает регистрацию через DELETE.
#[tokio::test]
async fn warp_b1_b2_b4_register_flow_and_malformed_rollback() {
    assert_eq!(
        WARP_API_TIMEOUT_SEC, 15,
        "срок HTTP-запроса к WARP API обязан быть 15 с"
    );
    let store_dir = TmpDir::new("fv-b1-store");
    let (data_path, store) = open_store(&store_dir, None);
    let data_path_check = data_path.clone();

    let fetch = FakeFetch::new("fv-b1-fetch", move |call| {
        assert_eq!(call.timeout_sec, Some(WARP_API_TIMEOUT_SEC));
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => FakeReply::ok(
                200,
                reg_ok_json("dev-1", "tok-1", false, "free", "FREE-AUTO-KEY"),
            ),
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/dev-1") => {
                assert_eq!(
                    call.headers.get("authorization").map(String::as_str),
                    Some("Bearer tok-1")
                );
                // К моменту PATCH черновик регистрации (id + token) обязан лежать в pendingRegister,
                // а основной слот account ещё пуст до завершения регистрации.
                let on_disk = read_disk_data(&data_path_check);
                assert!(
                    on_disk.account.is_none(),
                    "основной слот не должен заполняться до подтверждения PATCH"
                );
                let draft = on_disk
                    .pending_register
                    .expect("черновик регистрации должен быть записан в pendingRegister до PATCH");
                assert_eq!(draft.id, "dev-1");
                assert_eq!(draft.token, "tok-1");
                FakeReply::ok(
                    200,
                    reg_ok_json("dev-1", "tok-1", true, "free", "FREE-AUTO-KEY"),
                )
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });

    let outcome = warp_http::register_account(
        fetch.client(),
        &store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [1u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.id, "dev-1");
    let after_ok = read_store(&store);
    assert!(after_ok.pending_register.is_none());
    let saved = after_ok.account.unwrap();
    assert_eq!(saved.token_origin, TokenOrigin::Official);
    assert!(!saved.warp_plus);
    assert!(
        saved.license.is_empty(),
        "бесплатная лицензия не должна сохраняться"
    );

    // Некорректный ключ пира в ответе — откат через DELETE /reg/{id}, файл не содержит аккаунта.
    let bad_dir = TmpDir::new("fv-b2-store");
    let (_bad_path, bad_store) = open_store(&bad_dir, None);
    let bad_fetch = FakeFetch::new("fv-b2-fetch", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => FakeReply::ok(
                200,
                json!({
                    "id": "dev-bad",
                    "token": "tok-bad",
                    "warp_enabled": true,
                    "config": {
                        "peers": [{"public_key": "not-valid-base64"}],
                        "interface": {"addresses": {"v4": "172.16.0.2"}}
                    }
                })
                .to_string(),
            ),
            ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/dev-bad") => {
                FakeReply::ok(204, "")
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });

    let err = warp_http::register_account(
        bad_fetch.client(),
        &bad_store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [2u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.upstream_error");
    assert!(read_store(&bad_store).account.is_none());
    assert_eq!(bad_fetch.calls().len(), 2);
    assert_eq!(bad_fetch.calls()[1].method, "DELETE");
}

// B6: переход на запасной хост API_BASE_ALT при сетевом отказе, TLS, 403, 429 и 5xx;
// при 400 перехода нет; создание отдельного аккаунта для туннеля также переходит на alt
// и сразу записывает pendingCreate на диск.
#[tokio::test]
async fn warp_item5_new_registration_and_create_fallback_to_alt_host() {
    for (label, primary_reply) in [
        ("network", FakeReply::exit(10, "connection reset by peer")),
        ("tls", FakeReply::exit(14, "certificate verify failed")),
        ("403", FakeReply::ok(403, "blocked")),
        ("429", FakeReply::ok(429, "rate")),
        ("503", FakeReply::ok(503, "unavailable")),
    ] {
        let sdir = TmpDir::new(&format!("fv-alt-{label}-s"));
        let (_p, store) = open_store(&sdir, None);
        let fetch = FakeFetch::new(&format!("fv-alt-{label}-f"), move |call| {
            if call.url == format!("{API_BASE_PRIMARY}/reg") {
                primary_reply.clone()
            } else if call.url == format!("{API_BASE_ALT}/reg") {
                FakeReply::ok(200, reg_ok_json("alt-dev", "alt-tok", true, "free", ""))
            } else {
                panic!("неожиданный URL ({label}): {}", call.url);
            }
        });

        let out = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest::default(),
                secret: [3u8; 32],
                now_unix: 1000,
                route: None,
            },
        )
        .await
        .unwrap_or_else(|e| panic!("случай {label} обязан перейти на alt: {e}"));
        assert_eq!(out.id, "alt-dev");
        assert_eq!(
            read_store(&store).account.unwrap().token_origin,
            TokenOrigin::Official,
            "случай {label}: ответ запасного хоста обязан сохранять Official"
        );
        assert_eq!(fetch.calls().len(), 2, "случай {label}");
        assert_eq!(fetch.calls()[1].url, format!("{API_BASE_ALT}/reg"));
    }

    // То же при создании отдельного аккаунта для нового туннеля (`apply create`, reuseAccount=false).
    let cdir = TmpDir::new("fv-alt-create-s");
    let init = ModuleData {
        account: Some(sample_official_account("main-1", "tok-main", [4u8; 32])),
        ..ModuleData::default()
    };
    let (cpath, cstore) = open_store(&cdir, Some(&init));
    let cfetch = FakeFetch::new("fv-alt-create-f", |call| {
        if call.url == format!("{API_BASE_PRIMARY}/reg") {
            FakeReply::exit(10, "dial tcp: timeout")
        } else if call.url == format!("{API_BASE_ALT}/reg") {
            FakeReply::ok(
                200,
                reg_ok_json("tun-alt", "tok-tun-alt", true, "free", ""),
            )
        } else {
            panic!("неожиданный URL: {}", call.url);
        }
    });
    let req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: "HEL".to_owned(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: false,
    };
    let plan = warp_http::prepare_create_new_account(
        cfetch.client(),
        &cstore,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [5u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(plan.tunnel_account().id, "tun-alt");
    assert_eq!(plan.name(), "WARP HEL");
    assert_eq!(cfetch.calls().len(), 2);
    let on_disk = read_disk_data(&cpath);
    assert_eq!(
        on_disk.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("tun-alt"),
        "pendingCreate обязан быть записан на диск сразу после POST /reg"
    );

    // Ошибка 400 не уходит на запасной хост.
    let nr_dir = TmpDir::new("fv-nr-s");
    let (_nr_p, nr_store) = open_store(&nr_dir, None);
    let no_retry = FakeFetch::new("fv-nr-f", |call| {
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg"));
        FakeReply::ok(400, "bad request")
    });
    let err = warp_http::register_account(
        no_retry.client(),
        &nr_store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [6u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.upstream_error");
    assert_eq!(no_retry.calls().len(), 1);
}

// B6 + откат: сбой PATCH warp_enabled на основном хосте откатывает DELETE на основном
// и успешно переходит на запасной хост.
#[tokio::test]
async fn warp_item5_patch_failure_rolls_back_then_falls_back_to_alt() {
    let dir = TmpDir::new("fv-pf-s");
    let (_p, store) = open_store(&dir, None);
    let fetch = FakeFetch::new("fv-pf-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("prim-half", "tok-half", false, "free", ""))
            }
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/prim-half") => {
                FakeReply::ok(503, "upstream down")
            }
            ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/prim-half") => {
                FakeReply::ok(204, "")
            }
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                FakeReply::ok(200, reg_ok_json("alt-ok", "tok-alt-ok", true, "free", ""))
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });

    let out = warp_http::register_account(
        fetch.client(),
        &store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [7u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out.id, "alt-ok");
    let calls = fetch.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        (calls[0].method.as_str(), calls[0].url.as_str()),
        ("POST", format!("{API_BASE_PRIMARY}/reg").as_str())
    );
    assert_eq!(
        (calls[1].method.as_str(), calls[1].url.as_str()),
        ("PATCH", format!("{API_BASE_PRIMARY}/reg/prim-half").as_str())
    );
    assert_eq!(
        (calls[2].method.as_str(), calls[2].url.as_str()),
        ("DELETE", format!("{API_BASE_PRIMARY}/reg/prim-half").as_str())
    );
    assert_eq!(
        (calls[3].method.as_str(), calls[3].url.as_str()),
        ("POST", format!("{API_BASE_ALT}/reg").as_str())
    );
    let body0: Value = serde_json::from_str(&calls[0].body).unwrap();
    let body3: Value = serde_json::from_str(&calls[3].body).unwrap();
    assert_ne!(
        body0["key"], body3["key"],
        "запасной хост обязан получать отдельную ключевую пару"
    );
}

// B2, B62: черновик, чей `DELETE` на основном хосте подтверждён, после успеха на запасном хосте
// не попадает в `pendingRetire` — ни при регистрации, ни при создании туннеля.
#[tokio::test]
async fn warp_retired_draft_is_not_queued_again() {
    let responder = |call: &RecordedCall| match (call.method.as_str(), call.url.as_str()) {
        ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
            FakeReply::ok(200, reg_ok_json("half", "tok-half", false, "free", ""))
        }
        ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/half") => FakeReply::ok(503, "down"),
        ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/half") => FakeReply::ok(204, ""),
        ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
            FakeReply::ok(200, reg_ok_json("alt-ok", "tok-alt", true, "free", ""))
        }
        other => panic!("неожиданный вызов: {other:?}"),
    };

    let d1 = TmpDir::new("fv-dr-reg-s");
    let (p1, st1) = open_store(&d1, None);
    let f1 = FakeFetch::new("fv-dr-reg-f", responder);
    warp_http::register_account(
        f1.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [71u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    let disk1 = read_disk_data(&p1);
    assert_eq!(disk1.account.unwrap().id, "alt-ok");
    assert_eq!(disk1.pending_retire, []);

    let d2 = TmpDir::new("fv-dr-create-s");
    let init = ModuleData {
        account: Some(sample_official_account("prim", "tok-prim", [72u8; 32])),
        ..ModuleData::default()
    };
    let (p2, st2) = open_store(&d2, Some(&init));
    let f2 = FakeFetch::new("fv-dr-create-f", responder);
    let req = ApplyRequest {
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
    };
    warp_http::prepare_create_new_account(
        f2.client(),
        &st2,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [73u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    let disk2 = read_disk_data(&p2);
    assert_eq!(disk2.pending_create.unwrap().account.id, "alt-ok");
    assert_eq!(disk2.pending_retire, []);
}

// B3, B4, B5:
// - при ротации новый ключ пишется в отдельное поле `pendingKey` ДО PATCH, основной слот
//   остаётся рабочим до HTTP 2xx;
// - успешный PATCH с пустым телом (204 / 200 "") переносит ключ в основной слот и очищает `pendingKey`;
// - при определённом отказе PATCH (403/400/TLS) `pendingKey` убирается, рабочий слот не затронут;
// - при неопределённом отказе PATCH (503/сеть) рабочий слот остаётся нетронутым (можно создавать
//   туннели), `pendingKey` сохраняется на диске и повторно отправляется при следующем перевыпуске,
//   а определённый отказ на этот повтор его убирает;
// - B5: при неудачном переносе лицензии (1014) новый аккаунт сохраняется, а прежняя регистрация
//   у Cloudflare не снимается.
#[tokio::test]
async fn warp_b3_b4_b5_rotation_and_paid_license_carry() {
    let mut old = sample_official_account("old-1", "tok-old", [8u8; 32]);
    old.warp_plus = true;
    old.account_type = "unlimited".to_owned();
    old.license = "PAID-LIC-123".to_owned();
    old.address_v4 = "172.16.0.9".to_owned();
    let old_pub = old.public_key.clone();

    // 1. Успешный PATCH с пустым телом (204 "") и проверкой записи нового ключа в pendingKey ДО PATCH
    //    при нетронутом основном слоте.
    let (expected_new_priv, expected_new_pub) = warp::keypair_from_secret_bytes([90u8; 32]);
    let s1 = TmpDir::new("fv-rot-empty-s");
    let (p1, st1) = open_store(
        &s1,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let p1_check = p1.clone();
    let old_pub_in = old_pub.clone();
    let expected_pub_in = expected_new_pub.clone();
    let f_empty = FakeFetch::new("fv-rot-empty-f", move |call| {
        assert_eq!(call.method, "PATCH");
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg/old-1"));
        let body: Value = serde_json::from_str(&call.body).unwrap();
        assert_eq!(body["key"], expected_pub_in);
        let disk = read_disk_data(&p1_check);
        assert_eq!(
            disk.account.as_ref().map(|a| a.public_key.as_str()),
            Some(old_pub_in.as_str()),
            "основной рабочий слот не должен перезаписываться до HTTP 2xx"
        );
        let pk = disk
            .pending_key
            .expect("новый ключ обязан быть записан в pendingKey до PATCH");
        assert_eq!(pk.account_id, "old-1");
        assert_eq!(pk.public_key, expected_pub_in);
        assert!(
            !format!("{pk:?}").contains(&expected_new_priv),
            "Debug PendingKey не должен раскрывать приватный ключ"
        );
        FakeReply::ok(204, "")
    });
    let rot_out = warp_http::register_account(
        f_empty.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [90u8; 32],
            now_unix: 1500,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(rot_out.id, "old-1");
    assert_eq!(rot_out.public_key, expected_new_pub);
    assert_eq!(rot_out.address_v4, "172.16.0.9");
    assert!(rot_out.warp_plus);
    let after1 = read_disk_data(&p1);
    assert!(after1.pending_key.is_none());
    assert_eq!(after1.account.unwrap().license, "PAID-LIC-123");

    // 2. Определённый отказ PATCH (403 на обоих хостах) -> pendingKey убран, рабочий слот не затронут.
    let s2 = TmpDir::new("fv-rot-def-s");
    let (p2, st2) = open_store(
        &s2,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_def = FakeFetch::new("fv-rot-def-f", |call| {
        assert_eq!(call.method, "PATCH");
        FakeReply::ok(403, "forbidden")
    });
    let err_def = warp_http::register_account(
        f_def.client(),
        &st2,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [91u8; 32],
            now_unix: 1600,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err_def.code(), "freevpn.upstream_error");
    assert_eq!(f_def.calls().len(), 2);
    let after2 = read_disk_data(&p2);
    assert_eq!(
        after2.account.unwrap().public_key,
        old_pub,
        "при определённом отказе PATCH рабочий ключ обязан остаться прежним"
    );
    assert!(
        after2.pending_key.is_none(),
        "при определённом отказе PATCH поле pendingKey должно очищаться"
    );

    // 3. Неопределённый отказ PATCH (503 на обоих хостах) -> рабочий слот остаётся нетронутым,
    //    новый ключ лежит в pendingKey, а следующий перевыпуск отправляет тот же ключ.
    let (_, ambig_pub) = warp::keypair_from_secret_bytes([92u8; 32]);
    let s3 = TmpDir::new("fv-rot-amb-s");
    let (p3, st3) = open_store(
        &s3,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_amb = FakeFetch::new("fv-rot-amb-f", |call| {
        assert_eq!(call.method, "PATCH");
        FakeReply::ok(503, "gateway timeout")
    });
    let err_amb = warp_http::register_account(
        f_amb.client(),
        &st3,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [92u8; 32],
            now_unix: 1700,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err_amb.code(), "freevpn.upstream_error");
    let mid3 = read_disk_data(&p3);
    assert_eq!(
        mid3.account.as_ref().unwrap().public_key,
        old_pub,
        "при неопределённом отказе PATCH основной слот обязан сохранить рабочий ключ"
    );
    assert_eq!(
        mid3.pending_key.as_ref().map(|pk| pk.public_key.as_str()),
        Some(ambig_pub.as_str()),
        "при неопределённом отказе PATCH новый ключ обязан остаться в pendingKey"
    );

    // Повторный перевыпуск с ДРУГИМ secret обязан отправить тот же ключ из pendingKey.
    let ambig_pub_in = ambig_pub.clone();
    let f_amb_retry = FakeFetch::new("fv-rot-amb-retry-f", move |call| {
        assert_eq!(call.method, "PATCH");
        let body: Value = serde_json::from_str(&call.body).unwrap();
        assert_eq!(
            body["key"], ambig_pub_in,
            "повторный перевыпуск после неопределённого PATCH обязан слать прежний pendingKey"
        );
        FakeReply::ok(204, "")
    });
    let retry_out = warp_http::register_account(
        f_amb_retry.client(),
        &st3,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [99u8; 32],
            now_unix: 1710,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(retry_out.public_key, ambig_pub);
    let after3 = read_disk_data(&p3);
    assert_eq!(after3.account.unwrap().public_key, ambig_pub);
    assert!(after3.pending_key.is_none());

    // 3b. Определённый транспортный отказ PATCH (TLS exit 14 на обоих хостах) ->
    //     pendingKey очищается, рабочий слот остаётся прежним.
    let s3b = TmpDir::new("fv-rot-tls-s");
    let (p3b, st3b) = open_store(
        &s3b,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_tls = FakeFetch::new("fv-rot-tls-f", |call| {
        assert_eq!(call.method, "PATCH");
        FakeReply::exit(14, "certificate verify failed")
    });
    let err_tls = warp_http::register_account(
        f_tls.client(),
        &st3b,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [93u8; 32],
            now_unix: 1750,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err_tls.code(), "freevpn.upstream_error");
    assert_eq!(f_tls.calls().len(), 2);
    let after3b = read_disk_data(&p3b);
    assert_eq!(
        after3b.account.unwrap().public_key,
        old_pub,
        "при ошибке TLS PATCH рабочий ключ обязан остаться прежним"
    );
    assert!(
        after3b.pending_key.is_none(),
        "при ошибке TLS PATCH pendingKey обязан очиститься"
    );

    // 3c. Неопределённый транспортный отказ PATCH (Network exit 10 на обоих хостах) ->
    //     рабочий слот не испорчен (создание туннеля с reuseAccount=true берёт рабочий ключ),
    //     pendingKey остаётся на диске до ответа на повтор.
    let (_, net_pub) = warp::keypair_from_secret_bytes([94u8; 32]);
    let s3c = TmpDir::new("fv-rot-net-s");
    let (p3c, st3c) = open_store(
        &s3c,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_net = FakeFetch::new("fv-rot-net-f", |call| {
        assert_eq!(call.method, "PATCH");
        FakeReply::exit(10, "connection reset by peer")
    });
    let err_net = warp_http::register_account(
        f_net.client(),
        &st3c,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [94u8; 32],
            now_unix: 1760,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err_net.code(), "freevpn.upstream_error");
    assert_eq!(f_net.calls().len(), 2);
    let mid3c = read_disk_data(&p3c);
    assert_eq!(
        mid3c.account.as_ref().unwrap().public_key,
        old_pub,
        "при сетевом обрыве PATCH основной слот обязан сохранить рабочий ключ"
    );
    assert_eq!(
        mid3c.pending_key.as_ref().map(|pk| pk.public_key.as_str()),
        Some(net_pub.as_str()),
        "при сетевом обрыве PATCH новый ключ обязан остаться в pendingKey"
    );
    // Офлайн-создание туннеля после сетевого обрыва PATCH обязано взять рабочий ключ old_pub.
    let reuse_plan = warp::prepare_create_reuse_account(
        &mid3c,
        &[],
        &[],
        &ApplyRequest {
            action: "create".to_owned(),
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: String::new(),
            mode: TargetMode::Kernel,
            target_id: String::new(),
            name: "WARP".to_owned(),
            address_v4: String::new(),
            protocol: "awg".to_owned(),
            awg: None,
            reuse_account: true,
        },
    )
    .unwrap();
    assert_eq!(reuse_plan.tunnel_account().public_key, old_pub);

    // Повтор шлёт прежний net_pub; определённый отказ (403, 429, TLS) убирает pendingKey,
    // и следующий перевыпуск идёт с новым ключом, а не упирается в отвергнутый.
    for (n, reply, code) in [
        (0u8, FakeReply::ok(403, "rejected"), "freevpn.upstream_error"),
        (1, FakeReply::ok(429, "rate limited"), "freevpn.rate_limited"),
        (2, FakeReply::exit(14, "tls handshake failed"), "freevpn.upstream_error"),
    ] {
        let dir = TmpDir::new(&format!("fv-rot-rep-{n}-s"));
        let (path, store) = open_store(&dir, Some(&mid3c));
        let sent = |f: &FakeFetch| -> Vec<String> {
            f.calls()
                .iter()
                .map(|c| {
                    assert_eq!(c.method, "PATCH");
                    let body: Value = serde_json::from_str(&c.body).unwrap();
                    body["key"].as_str().unwrap().to_owned()
                })
                .collect()
        };
        let params = |req, secret| RegisterParams {
            tunnels: &[],
            req,
            secret,
            now_unix: 1770,
            route: None,
        };
        let force = RegisterRequest {
            force: true,
            relay_url: String::new(),
        };

        let refused = FakeFetch::new(&format!("fv-rot-rep-{n}-no"), move |_| reply.clone());
        let err =
            warp_http::register_account(refused.client(), &store, params(&force, [95 + n; 32]))
                .await
                .err()
                .unwrap();
        assert_eq!(err.code(), code);
        assert_eq!(sent(&refused), [net_pub.clone(), net_pub.clone()]);
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().public_key, old_pub);
        assert!(disk.pending_key.is_none(), "отказ на повторе обязан убрать pendingKey");

        let (_, next_pub) = warp::keypair_from_secret_bytes([105 + n; 32]);
        let accepted = FakeFetch::new(&format!("fv-rot-rep-{n}-ok"), |_| FakeReply::ok(204, ""));
        warp_http::register_account(accepted.client(), &store, params(&force, [105 + n; 32]))
            .await
            .unwrap();
        assert_eq!(sent(&accepted), [next_pub.as_str()]);
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().public_key, next_pub);
        assert!(disk.pending_key.is_none());
    }

    // 3d. После неопределённого PATCH (503) повтор получает 404 -> pendingKey снимается
    //     и выполняется новая регистрация POST /reg.
    let (_, d3_pub) = warp::keypair_from_secret_bytes([99u8; 32]);
    let s3d = TmpDir::new("fv-rot-amb-404-s");
    let (p3d, st3d) = open_store(
        &s3d,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_3d_amb = FakeFetch::new("fv-rot-amb-404-a", |_| FakeReply::ok(503, "down"));
    assert!(
        warp_http::register_account(
            f_3d_amb.client(),
            &st3d,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest {
                    force: true,
                    relay_url: String::new(),
                },
                secret: [99u8; 32],
                now_unix: 1790,
                route: None,
            },
        )
        .await
        .is_err()
    );
    assert_eq!(
        read_disk_data(&p3d)
            .pending_key
            .as_ref()
            .map(|pk| pk.public_key.as_str()),
        Some(d3_pub.as_str())
    );
    let f_3d_404 = FakeFetch::new("fv-rot-amb-404-b", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-1") => {
                let body: Value = serde_json::from_str(&call.body).unwrap();
                assert_eq!(body["key"], d3_pub);
                FakeReply::ok(404, "gone")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("fresh-after-404", "tok-f404", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/fresh-after-404/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/fresh-after-404/account") => {
                FakeReply::ok(
                    200,
                    json!({"account_type":"unlimited","warp_plus":true,"quota":100}).to_string(),
                )
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out_3d = warp_http::register_account(
        f_3d_404.client(),
        &st3d,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [100u8; 32],
            now_unix: 1795,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out_3d.id, "fresh-after-404");
    let after3d = read_disk_data(&p3d);
    assert!(after3d.pending_key.is_none());
    assert_eq!(after3d.account.unwrap().id, "fresh-after-404");

    // 4. B5: PATCH 404 -> POST /reg -> PUT /account 403 (1014 device limit):
    // новый аккаунт сохраняется, DELETE не вызывается ни для нового, ни для старого.
    let s4 = TmpDir::new("fv-b5-keep-s");
    let (p4, st4) = open_store(
        &s4,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let fail_carry = FakeFetch::new("fv-b5-keep-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-1") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("new-1", "tok-new-1", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-1/account") => FakeReply::ok(
                403,
                json!({"errors":[{"code":1014,"message":"Too many devices"}]}).to_string(),
            ),
            other => panic!("неожиданный вызов (DELETE быть не должно): {other:?}"),
        }
    });
    let kept = warp_http::register_account(
        fail_carry.client(),
        &st4,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [9u8; 32],
            now_unix: 2000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(kept.id, "new-1");
    assert_eq!(kept.address_v4, "172.16.0.9");
    assert!(!kept.warp_plus);
    let disk4 = read_disk_data(&p4);
    assert_eq!(disk4.pending_retire, []);
    assert_eq!(disk4.account.unwrap().id, "new-1");
    assert!(disk4.pending_register.is_none());
    assert!(disk4.pending_key.is_none());
    assert!(
        fail_carry.calls().iter().all(|c| c.method != "DELETE"),
        "при неудачном переносе лицензии новый аккаунт не откатывается"
    );

    // 5. Успешный перенос лицензии и сохранение custom_ipv4.
    let s5 = TmpDir::new("fv-b5-ok-s");
    let (p5, st5) = open_store(
        &s5,
        Some(&ModuleData {
            account: Some(old),
            ..ModuleData::default()
        }),
    );
    let ok_carry = FakeFetch::new("fv-b5-ok-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-1") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("new-2", "tok-new-2", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-2/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/new-2/account") => FakeReply::ok(
                200,
                json!({"account_type":"unlimited","warp_plus":true,"quota":1000}).to_string(),
            ),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out_ok = warp_http::register_account(
        ok_carry.client(),
        &st5,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [10u8; 32],
            now_unix: 2000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out_ok.id, "new-2");
    assert_eq!(out_ok.address_v4, "172.16.0.9");
    assert!(out_ok.warp_plus);
    assert!(!out_ok.license_unverified);
    assert_eq!(read_disk_data(&p5).pending_retire, [], "old уже вернул 404");
}

// B6, B7: relay validation скрывает URL, режет запрещённые литеральные IP и localhost,
// не шлёт старый токен на relay; при перевыпуске с relay + платной лицензией новый аккаунт
// сохраняется (B5), лицензия на relay не идёт, прежний аккаунт не снимается.
#[tokio::test]
async fn warp_b6_b7_relay_guard_and_no_token_leak() {
    for bad in [
        "http://relay.example",
        "https://localhost/v0a4005",
        "https://sub.localhost/v0a4005",
        "https://127.0.0.1/v0a4005",
        "https://[::1]/v0a4005",
        "https://0.0.0.0/v0a4005",
        "https://[::]/v0a4005",
        "https://10.0.0.1/v0a4005",
        "https://192.168.1.1/v0a4005",
        "https://[fc00::1]/v0a4005",
        "https://100.64.0.1/v0a4005",
        "https://169.254.169.254/v0a4005",
        "https://[fe80::1]/v0a4005",
        "https://[fe80::1%eth0]/v0a4005",
        "https://[fe80::1%]/v0a4005",
        "https://224.0.0.1/v0a4005",
        "https://[ff02::1]/v0a4005",
        "https://255.255.255.255/v0a4005",
        "https://[::ffff:127.0.0.1]/v0a4005",
        "https://[not-ip]/v0a4005",
        "https://relay.example:0/v0a4005",
        "https://relay.example\\secret",
        "https://user:secretpass@relay.example",
        "https://relay.example?secret=1",
        "https://relay.example#secret",
    ] {
        let err = warp::normalize_relay_base_url(bad).unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input", "{bad}");
        assert!(!err.to_string().contains("secret"), "{bad}: {err}");
    }
    assert_eq!(
        warp::normalize_relay_base_url("https://RELAY.EXAMPLE").unwrap(),
        "https://relay.example/v0a4005"
    );

    let mut existing = sample_official_account("orig-1", "SECRET-OFFICIAL-TOK", [11u8; 32]);
    existing.warp_plus = true;
    existing.account_type = "unlimited".to_owned();
    existing.license = "PAID-DO-NOT-LEAK".to_owned();
    let dir = TmpDir::new("fv-b7-s");
    let (_p, store) = open_store(
        &dir,
        Some(&ModuleData {
            account: Some(existing),
            ..ModuleData::default()
        }),
    );
    let fetch = FakeFetch::new("fv-b7-f", |call| {
        assert_eq!(call.url, "https://relay.example/v0a4005/reg");
        assert!(!call.headers.contains_key("authorization"));
        FakeReply::ok(
            200,
            reg_ok_json("relay-dev", "tok-relay", true, "free", ""),
        )
    });
    let out = warp_http::register_account(
        fetch.client(),
        &store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: "https://relay.example".to_owned(),
            },
            secret: [12u8; 32],
            now_unix: 2000,
            route: None,
        },
    )
    .await
    .unwrap();
    let data = read_store(&store);
    let saved = data.account.as_ref().unwrap();
    assert_eq!(
        saved.token_origin,
        TokenOrigin::CustomRelay("https://relay.example/v0a4005".to_owned())
    );
    assert_eq!(out.token_origin, PublicTokenOrigin::Relay);
    assert_eq!(
        data.pending_retire,
        [],
        "прежняя регистрация с лицензией не снимается при переходе на relay (B5)"
    );
    assert_eq!(fetch.calls().len(), 1, "лицензия не отправляется на relay");
}

// B8, B9, B10: импорт JSON/TOML/.conf; импортированный аккаунт с токеном
// поддерживает привязку лицензии и снятие регистрации у Cloudflare (как в 2.x).
#[tokio::test]
async fn warp_b8_b9_b10_item7_import_with_token_allows_license_and_delete() {
    let (priv_k, pub_k) = warp::keypair_from_secret_bytes([13u8; 32]);
    let toml_raw = format!(
        "device_id = 'imp-dev-1'\naccess_token = 'imp-tok-1'\nprivate_key = '{priv_k}'\nlicense_key = 'LIC-IMP'\n"
    );
    let mut data = ModuleData::default();
    let outcome = warp::import_account(&mut data, &[], &toml_raw, 500).unwrap();
    assert!(outcome.has_token);
    assert!(outcome.imported);
    assert_eq!(outcome.public_key, pub_k);
    assert_eq!(outcome.token_origin, PublicTokenOrigin::Official);

    // Привязка лицензии на импортированном аккаунте с токеном идёт в Cloudflare API.
    let dir = TmpDir::new("fv-imp-s");
    let (_p, store) = open_store(&dir, Some(&data));
    let lic_fetch = FakeFetch::new("fv-imp-lic-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/imp-dev-1/account") => {
                assert_eq!(
                    call.headers.get("authorization").map(String::as_str),
                    Some("Bearer imp-tok-1")
                );
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/imp-dev-1/account") => {
                FakeReply::ok(
                    200,
                    json!({"account_type":"unlimited","warp_plus":true,"quota":500}).to_string(),
                )
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let pub_card = warp_http::set_license(lic_fetch.client(), &store, "NEW-PAID-KEY", None)
        .await
        .unwrap();
    assert!(pub_card.warp_plus);
    assert!(!pub_card.license_unverified);

    // Удаление импортированного аккаунта с токеном ставит его в очередь на DELETE /reg/{id}.
    let mut after = read_store(&store);
    warp::delete_account(&mut after, &[]).unwrap();
    assert!(after.account.is_none());
    let retired = after.pending_retire.pop().expect("аккаунт обязан ждать снятия");
    assert_eq!(retired.id, "imp-dev-1");
    let del_fetch = FakeFetch::new("fv-imp-del-f", |call| {
        assert_eq!(call.method, "DELETE");
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg/imp-dev-1"));
        FakeReply::ok(204, "")
    });
    warp_http::retire_account(del_fetch.client(), &retired, None)
        .await
        .unwrap();
    assert_eq!(del_fetch.calls().len(), 1);

    // Импорт `.conf` без токена: лицензия отклоняется с `freevpn.token_required`, удаление локальное.
    let conf_raw = format!(
        "[Interface]\nPrivateKey = {priv_k}\nAddress = 172.16.0.4/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
    );
    let conf_out = warp::import_account(&mut after, &[], &conf_raw, 600).unwrap();
    assert!(!conf_out.has_token);
    assert_eq!(conf_out.token_origin, PublicTokenOrigin::Unknown);

    let tdir = TmpDir::new("fv-imp-tokless-s");
    let (_tp, tstore) = open_store(&tdir, Some(&after));
    let zero_http = FakeFetch::new("fv-imp-zero-f", |c| {
        panic!("сеть не должна вызываться: {c:?}")
    });
    let err = warp_http::set_license(zero_http.client(), &tstore, "ANY-KEY", None)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "freevpn.token_required");
    warp::delete_account(&mut after, &[]).unwrap();
    assert!(after.account.is_none());
    assert_eq!(after.pending_retire, []);

    // Несоответствующая пара ключей отклоняется 400.
    let (_, other_pub) = warp::keypair_from_secret_bytes([14u8; 32]);
    let bad_pair = json!({"privateKey": priv_k, "publicKey": other_pub}).to_string();
    assert_eq!(
        warp::parse_account_import(&bad_pair, 700).unwrap_err().code(),
        "freevpn.invalid_input"
    );
}

// B11, B12: пустой ключ лицензии — ошибка 400 без сети; двухфазная лицензия
// (запись после PUT до GET, повтор GET на запасном хосте, unverified при сбое) и LicenseWarning.
#[tokio::test]
async fn warp_b11_b12_two_phase_license_recovery_and_warnings() {
    let mut initial_acct = sample_official_account("lic-dev", "lic-tok", [15u8; 32]);
    initial_acct.license = "EXISTING-KEY".to_owned();
    initial_acct.warp_plus = true;
    initial_acct.account_type = "unlimited".to_owned();
    let initial = ModuleData {
        account: Some(initial_acct),
        ..ModuleData::default()
    };

    // Пустой ключ лицензии -> 400 freevpn.invalid_input, сеть не дёргается, ключ не стёрт.
    let e_dir = TmpDir::new("fv-lic-empty-s");
    let (_ep, e_store) = open_store(&e_dir, Some(&initial));
    let zero_fetch = FakeFetch::new("fv-lic-empty-f", |c| {
        panic!("сеть не должна вызываться на пустой ключ: {c:?}")
    });
    for empty in ["", "   "] {
        let err = warp_http::set_license(zero_fetch.client(), &e_store, empty, None)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input");
    }
    assert_eq!(read_store(&e_store).account.unwrap().license, "EXISTING-KEY");

    // Двухфазная привязка: PUT 200 -> запись на диск -> GET primary 503 -> GET alt 200.
    let d1 = TmpDir::new("fv-lic-2p-s");
    let (p1, st1) = open_store(&d1, Some(&initial));
    let p1_check = p1.clone();
    let fetch = FakeFetch::new("fv-lic-2p-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/lic-dev/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/lic-dev/account") => {
                // Ключ уже должен быть записан на диск после PUT до GET.
                let disk = read_disk_data(&p1_check);
                let a = disk.account.unwrap();
                assert_eq!(a.license, "KEY-OK");
                assert!(a.license_unverified);
                FakeReply::ok(503, "temp")
            }
            ("GET", u) if u == format!("{API_BASE_ALT}/reg/lic-dev/account") => FakeReply::ok(
                200,
                json!({"account_type":"unlimited","warp_plus":true,"quota":999}).to_string(),
            ),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let pub_card = warp_http::set_license(fetch.client(), &st1, "KEY-OK", None)
        .await
        .unwrap();
    assert!(pub_card.warp_plus);
    assert!(!pub_card.license_unverified);
    assert_eq!(read_store(&st1).account.unwrap().license, "KEY-OK");
    let calls = fetch.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| {
                c.method == "GET" && c.url == format!("{API_BASE_PRIMARY}/reg/lic-dev/account")
            })
            .count(),
        1,
        "GET на упавшем основном хосте не должен повторяться"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.method == "GET" && c.url == format!("{API_BASE_ALT}/reg/lic-dev/account"))
            .count(),
        1,
        "GET должен один раз уйти на запасной хост"
    );

    // Сбой GET на всех хостах -> ключ сохранён с license_unverified=true.
    let d2 = TmpDir::new("fv-lic-unv-s");
    let (_p2, st2) = open_store(&d2, Some(&initial));
    let unv_fetch = FakeFetch::new("fv-lic-unv-f", |call| match call.method.as_str() {
        "PUT" => FakeReply::ok(200, "{}"),
        "GET" => FakeReply::ok(503, "still down"),
        _ => panic!("неожиданный вызов"),
    });
    let pub_u = warp_http::set_license(unv_fetch.client(), &st2, "KEY-UNV", None)
        .await
        .unwrap();
    assert!(pub_u.license_unverified);
    assert!(!pub_u.warp_plus);
    assert_eq!(read_store(&st2).account.unwrap().license, "KEY-UNV");

    // Предупреждение LicenseWarning при переносе на туннель с 1046 (invalid key).
    let d3 = TmpDir::new("fv-lic-warn-s");
    let mut warn_data = initial;
    warn_data.account.as_mut().unwrap().license = "BAD-KEY".to_owned();
    let (_p3, st3) = open_store(&d3, Some(&warn_data));
    let warn_fetch = FakeFetch::new("fv-lic-warn-f", |call| match call.method.as_str() {
        "POST" => FakeReply::ok(200, reg_ok_json("tun-w", "tok-w", true, "free", "")),
        "PUT" => FakeReply::ok(
            400,
            json!({"errors":[{"code":1046,"message":"Invalid license"}]}).to_string(),
        ),
        _ => panic!("неожиданный вызов: {call:?}"),
    });
    let req = ApplyRequest {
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
    };
    let plan = warp_http::prepare_create_new_account(
        warn_fetch.client(),
        &st3,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [16u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    let res = plan
        .finish(TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-aaaaaa".to_owned(),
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
        })
        .commit_to_data(&mut warn_data);
    assert_eq!(res.warnings, vec![LicenseWarning::InvalidKey]);
}

// B13, B14: IPv4 нормализация, сброс, отказ на IPv6 и занятый адрес —
// как в `/account/address`, так и при создании туннеля (`reuseAccount=true` и `false`).
#[tokio::test]
async fn warp_b13_b14_set_address_validation_and_conflict() {
    let mut data = ModuleData {
        account: Some(sample_official_account("a1", "t1", [17u8; 32])),
        ..ModuleData::default()
    };
    let used = vec!["172.16.0.5".to_owned()];

    let ok = warp::set_address(&mut data, &used, "172.16.0.6/32").unwrap();
    assert_eq!(ok.address_v4, "172.16.0.6");

    assert_eq!(
        warp::set_address(&mut data, &used, "172.16.0.5/32")
            .unwrap_err()
            .code(),
        "freevpn.address_in_use"
    );
    assert_eq!(
        warp::set_address(&mut data, &used, "2001:db8::1")
            .unwrap_err()
            .code(),
        "freevpn.invalid_input"
    );
    let reset = warp::set_address(&mut data, &used, "").unwrap();
    assert_eq!(reset.address_v4, "172.16.0.2");

    // Занятый addressV4 отклоняется и при создании туннеля (reuseAccount=true и false).
    let busy_req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: "172.16.0.5/32".to_owned(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: true,
    };
    assert_eq!(
        warp::prepare_create_reuse_account(&data, &[], &used, &busy_req)
            .unwrap_err()
            .code(),
        "freevpn.address_in_use"
    );

    let dir = TmpDir::new("fv-addr-create-s");
    let (_p, store) = open_store(&dir, Some(&data));
    let zero_fetch = FakeFetch::new("fv-addr-create-f", |c| {
        panic!("сеть не должна вызываться при занятом addressV4: {c:?}")
    });
    let mut busy_new = busy_req;
    busy_new.reuse_account = false;
    assert_eq!(
        warp_http::prepare_create_new_account(
            zero_fetch.client(),
            &store,
            CreateNewParams {
                tunnels: &[],
                used_ipv4: &used,
                req: &busy_new,
                secret: [18u8; 32],
                now_unix: 1000,
                route: None,
            },
        )
        .await
        .unwrap_err()
        .code(),
        "freevpn.address_in_use"
    );
}

// B26: умолчание — `quic_initial`, и у нового файла данных, и у файла без поля; годны ещё `dns`,
// `dtls`, `none` и `custom`, прочие профили (`stun`, `sip`) отклоняются `400`.
#[test]
fn warp_item6_signature_profiles() {
    assert_eq!(AwgParams::default().signature_profile, "quic_initial");
    // Мусора — с запасом к 7 пакетам, с которых провайдер пропускает рукопожатие; не названное
    // в запросе берётся отсюда же, а не нулём.
    let junk = |a: &AwgParams| (a.jc, a.jmin, a.jmax);
    assert_eq!(junk(&AwgParams::default()), (10, 40, 70));
    let partial: AwgParams = serde_json::from_str(r#"{"jc":7}"#).unwrap();
    assert_eq!(partial.signature_profile, "quic_initial");
    assert_eq!(junk(&partial), (7, 40, 70));
    let empty: AwgParams = serde_json::from_str("{}").unwrap();
    assert_eq!(empty, AwgParams::default());
    for profile in ["quic_initial", "dns", "dtls", "none", " QUIC_Initial "] {
        let awg = AwgParams {
            signature_profile: profile.to_owned(),
            ..AwgParams::default()
        };
        let ok = warp::validate_awg_params(awg).unwrap();
        assert_eq!(ok.signature_profile, profile.trim().to_lowercase());
    }
    for rejected in ["stun", "sip", "bogus"] {
        let awg = AwgParams {
            signature_profile: rejected.to_owned(),
            ..AwgParams::default()
        };
        let err = warp::validate_awg_params(awg).unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input", "{rejected}");
    }

    let custom = AwgParams {
        signature_profile: "custom".to_owned(),
        i1: "<b 0xdeadbeef><r 8><rc 4><rd 4><t><c>".to_owned(),
        ..AwgParams::default()
    };
    let ok = warp::validate_awg_params(custom).unwrap();
    assert_eq!(ok.signature_profile, "custom");
    assert_eq!(ok.i1, "<b 0xdeadbeef><r 8><rc 4><rd 4><t><c>");

    for bad_i1 in ["<r -1>", "<x 4>", "<b 0xzz>", "<r 2000>", "plain text"] {
        let bad = AwgParams {
            signature_profile: "custom".to_owned(),
            i1: bad_i1.to_owned(),
            ..AwgParams::default()
        };
        assert_eq!(
            warp::validate_awg_params(bad).unwrap_err().code(),
            "freevpn.invalid_input",
            "{bad_i1}"
        );
    }
}

// B37: частичное обновление `POST /config` не затирает неуказанные поля.
#[test]
fn warp_item4_partial_config_patch() {
    let mut data = ModuleData::default();
    let route = FetchRoute::new("wg0", &["1.1.1.1".to_owned()]).unwrap();

    let c1 = warp::apply_config_patch(
        &mut data,
        ConfigPatch {
            warp_api_route: Some(Some(route.clone())),
            scan_interface: Some("opkgtun3".to_owned()),
            exclude_colos: None,
            awg: None,
        },
    )
    .unwrap();
    assert_eq!(c1.scan_interface, "opkgtun3");
    assert_eq!(c1.warp_api_route, Some(route.clone()));
    assert_eq!(c1.awg.jc, 10);

    let c2 = warp::apply_config_patch(
        &mut data,
        ConfigPatch {
            warp_api_route: None,
            scan_interface: None,
            exclude_colos: None,
            awg: Some(AwgParamsPatch {
                signature_profile: Some("custom".to_owned()),
                jc: Some(7),
                i1: Some("<b 0x0102>".to_owned()),
                ..AwgParamsPatch::default()
            }),
        },
    )
    .unwrap();
    assert_eq!(c2.scan_interface, "opkgtun3");
    assert_eq!(c2.warp_api_route, Some(route));
    assert_eq!(c2.awg.jc, 7);
    assert_eq!(c2.awg.jmin, 40);
    assert_eq!(c2.awg.i1, "<b 0x0102>");

    let clear_patch: ConfigPatch = serde_json::from_str(r#"{"warpApiRoute":null}"#).unwrap();
    let c3 = warp::apply_config_patch(&mut data, clear_patch).unwrap();
    assert!(c3.warp_api_route.is_none());
    assert_eq!(c3.awg.jc, 7);
    assert_eq!(c3.awg.i1, "<b 0x0102>");
}

// B26: сигнатура прежнего профиля в новый не переезжает; присланная вместе с профилем остаётся.
#[test]
fn warp_config_profile_change_drops_old_signature() {
    let mut data = ModuleData::default();
    let mut patch = |awg: AwgParamsPatch| {
        let patch = ConfigPatch {
            awg: Some(awg),
            ..ConfigPatch::default()
        };
        warp::apply_config_patch(&mut data, patch).unwrap().awg
    };
    let own = AwgParamsPatch {
        signature_profile: Some("custom".to_owned()),
        i1: Some("<b 0x0102>".to_owned()),
        i2: Some("<r 5>".to_owned()),
        ..AwgParamsPatch::default()
    };
    assert_eq!(patch(own).i1, "<b 0x0102>");
    let profile = |p: &str| AwgParamsPatch {
        signature_profile: Some(p.to_owned()),
        ..AwgParamsPatch::default()
    };
    let dns = patch(profile("dns"));
    assert_eq!((dns.i1.as_str(), dns.i2.as_str()), ("", ""));
    let ready = AwgParamsPatch {
        i1: Some("<b 0x0304>".to_owned()),
        ..profile("dtls")
    };
    assert_eq!(patch(ready).i1, "<b 0x0304>");
    assert_eq!(patch(profile("dtls")).i1, "<b 0x0304>", "тот же профиль сигнатуру не трогает");
}

// B27, B39, B45: сборка .conf, derive_warp_tunnel_name и отсутствие секретов в Debug.
#[test]
fn warp_b27_b39_b45_conf_export_and_secret_redaction() {
    let acct = sample_official_account("exp-1", "SECRET-TOK-99", [18u8; 32]);
    let dbg_acct = format!("{acct:?}");
    assert!(!dbg_acct.contains("SECRET-TOK-99"));
    assert!(!dbg_acct.contains(&acct.private_key));
    let data = ModuleData {
        account: Some(acct.clone()),
        ..ModuleData::default()
    };

    let conf = warp::build_conf_with_options(
        &acct,
        &AwgParams {
            timing_jitter: true,
            content_padding: "10-100".to_owned(),
            disable_cookies: true,
            ..AwgParams::default()
        },
        Protocol::Awg,
        "162.159.192.1:2408",
        ConfOptions::default(),
    );
    assert!(conf.contains("ContentPaddingAddition = 10-100"));
    assert!(conf.contains("DisableCookies = on"));
    assert!(conf.contains("PersistentKeepalive = 25-35"));
    assert!(!conf.contains("I1 ="));

    assert_eq!(
        warp::derive_warp_tunnel_name("WARP", "hel"),
        Some("WARP HEL".to_owned())
    );
    assert_eq!(
        warp::derive_warp_tunnel_name("WARP FRA 2", "tll"),
        Some("WARP TLL 2".to_owned())
    );
    assert_eq!(warp::derive_warp_tunnel_name("WARP Mom", "HEL"), None);

    let exp = warp::export_conf(
        &data,
        &ExportRequest {
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: "HEL".to_owned(),
            protocol: "wg".to_owned(),
            mtu: 1280,
            awg: None,
        },
    )
    .unwrap();
    assert_eq!(exp.filename, "warp-hel.conf");
    assert!(exp.content.contains(&acct.private_key));
    assert!(!exp.content.contains("Jc ="));
    assert!(!format!("{exp:?}").contains(&acct.private_key));
}

// B60: `FetchClient` через `tokio::process` + `select!`,
// нет поиска по PATH, причина сетевого отказа берётся из stderr, отмена снимает процесс сразу.
#[tokio::test]
async fn fetch_items_18_19_21_tokio_process_stderr_reason_and_cancel() {
    let dir = TmpDir::new("freevpn-fetch");

    let none_client = FetchClient::new(None, None);
    assert!(!none_client.is_available());
    assert!(matches!(
        none_client
            .request(FetchRequest {
                method: "GET",
                url: "https://example.invalid/reg",
                headers: &[],
                body: "",
                route: None,
                timeout_sec: None,
                max_bytes: None,
            })
            .await,
        Err(FetchError::Unavailable(_))
    ));

    let err10 = write_script(
        &dir,
        "fetch-err10.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'dial tcp: connection refused' >&2\nexit 10\n",
    );
    let c10 = FetchClient::new(Some(err10), None);
    assert!(c10.is_available());
    let e = c10
        .request(FetchRequest {
            method: "POST",
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
            headers: &[],
            body: "{}",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert_eq!(
        e,
        FetchError::Network("dial tcp: connection refused".to_owned())
    );
    assert!(e.is_retryable());
    assert!(e.is_ambiguous());

    let err14 = write_script(
        &dir,
        "fetch-err14.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'certificate is not yet valid' >&2\nexit 14\n",
    );
    let c14 = FetchClient::new(Some(err14), None);
    let e14 = c14
        .request(FetchRequest {
            method: "GET",
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
            headers: &[],
            body: "",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(e14, FetchError::Tls(ref m) if m.contains("certificate is not yet valid")));
    assert!(e14.is_retryable());
    assert!(!e14.is_ambiguous());

    let err2 = write_script(
        &dir,
        "fetch-err2.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'bad url' >&2\nexit 2\n",
    );
    let c2 = FetchClient::new(Some(err2), None);
    let e2 = c2
        .request(FetchRequest {
            method: "GET",
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
            headers: &[],
            body: "",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert!(!e2.is_retryable());
    assert!(!e2.is_ambiguous());

    let ok_script = write_script(
        &dir,
        "fetch-ok.sh",
        "#!/bin/sh\nread -r line\nprintf '{\"status\":200,\"headers\":{\"x-test\":\"1\"}}\\n%s' \"$line\"\n",
    );
    let c_ok = FetchClient::new(Some(ok_script), None);
    let route = ("wg0".to_owned(), vec!["1.1.1.1".to_owned()]);
    let (status, hdrs, body) = c_ok
        .request(FetchRequest {
            method: "POST",
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
            headers: &[("Accept", "application/json")],
            body: r#"{"key":"abc"}"#,
            route: Some(&route),
            timeout_sec: Some(15),
            max_bytes: Some(65536),
        })
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(hdrs.get("x-test").map(String::as_str), Some("1"));
    let echoed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(echoed["method"], "POST");
    assert_eq!(echoed["interface"], "wg0");
    assert_eq!(echoed["dns"], json!(["1.1.1.1"]));

    let started_fifo = dir.join("slow-started.fifo");
    let mk_st = Command::new("mkfifo")
        .arg(&started_fifo)
        .status()
        .expect("mkfifo");
    assert!(mk_st.success(), "mkfifo failed");
    let started_rw = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&started_fifo)
        .expect("open started.fifo");
    let slow_script = write_script(
        &dir,
        "fetch-slow.sh",
        &format!(
            "#!/bin/sh\nread -r _line\nprintf 'started\\n' > '{}'\nexec sleep 60\n",
            started_fifo.display()
        ),
    );
    let (stop_tx, stop_rx) = watch::channel(false);
    let c_slow = FetchClient::new(Some(slow_script), Some(stop_rx));
    let task = tokio::spawn(async move {
        c_slow
            .request(FetchRequest {
                method: "GET",
                url: "https://api.devices.cloudflare.com/v0a4005/reg",
                headers: &[],
                body: "",
                route: None,
                timeout_sec: Some(60),
                max_bytes: None,
            })
            .await
    });
    let started_line = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            let mut br = BufReader::new(started_rw);
            br.read_line(&mut line).unwrap();
            line
        }),
    )
    .await
    .expect("таймаут запуска fetch-slow.sh")
    .unwrap();
    assert_eq!(started_line.trim(), "started");
    stop_tx.send(true).unwrap();
    let res = tokio::time::timeout(std::time::Duration::from_secs(10), task)
        .await
        .expect("таймаут отмены awgm-fetch")
        .unwrap();
    assert_eq!(res, Err(FetchError::Cancelled));
}

// B10: `.conf` с ключом текущей регистрации не стирает её токен и лицензию; с другим ключом —
// заменяет аккаунт, а файл со своим токеном берётся целиком.
#[test]
fn warp_b10_conf_import_keeps_registration_of_same_key() {
    let mut live = sample_official_account("live-1", "tok-live", [93u8; 32]);
    live.license = "LIC-PAID".into();
    live.license_unverified = true;
    live.account_type = "unlimited".into();
    live.warp_plus = true;
    live.token_origin = TokenOrigin::CustomRelay("https://relay.example/v0".into());
    let conf = |key: &str| {
        format!(
            "[Interface]\nPrivateKey = {key}\nAddress = 172.16.0.7/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
        )
    };
    let before = ModuleData {
        account: Some(live.clone()),
        ..ModuleData::default()
    };

    let mut data = before.clone();
    warp::import_account(&mut data, &[], &conf(&live.private_key), 900).unwrap();
    let got = data.account.as_ref().unwrap();
    let mut want = live.clone();
    want.address_v4 = "172.16.0.7".into();
    want.address_v6 = got.address_v6.clone();
    want.client_id = got.client_id.clone();
    want.imported = true;
    want.created_at_unix = 900;
    assert!(*got == want, "{got:?}");
    assert!(data.pending_retire.is_empty());

    let mut data = before.clone();
    let (other, _) = warp::keypair_from_secret_bytes([94u8; 32]);
    warp::import_account(&mut data, &[], &conf(&other), 900).unwrap();
    let got = data.account.as_ref().unwrap();
    assert!(!got.has_token && got.token.is_empty() && got.license.is_empty(), "{got:?}");
    assert_eq!(data.pending_retire[0].id, "live-1");

    let mut data = before;
    let json = json!({"id": "file-1", "token": "tok-file", "privateKey": live.private_key});
    warp::import_account(&mut data, &[], &json.to_string(), 900).unwrap();
    let got = data.account.as_ref().unwrap();
    assert_eq!((got.id.as_str(), got.token.as_str()), ("file-1", "tok-file"));
    assert_eq!(got.token_origin, TokenOrigin::Official);
}

// B62: reconcile_owned и remove_deleted_tunnel переносят в `pending_retire` выделенные аккаунты
// удалённых туннелей, но НЕ аккаунт основного слота (reuseAccount=true).
#[test]
fn data_item2_retire_deleted_tunnel_accounts_keeps_primary() {
    let primary = sample_official_account("primary-1", "tok-p", [20u8; 32]);
    let ded1 = sample_official_account("ded-1", "tok-d1", [21u8; 32]);
    let ded2 = sample_official_account("ded-2", "tok-d2", [22u8; 32]);
    let mut data = ModuleData {
        account: Some(primary.clone()),
        owned: vec!["t-aaaaaa".into(), "t-aaaaab".into(), "t-aaaaac".into()],
        tunnel_accounts: vec![
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaaa".into(),
                account: ded1,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaab".into(),
                account: primary,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaac".into(),
                account: ded2,
            },
        ],
        ..ModuleData::default()
    };

    data.remove_deleted_tunnel("t-aaaaaa");
    assert_eq!(data.owned, ["t-aaaaab", "t-aaaaac"]);
    assert_eq!(data.tunnel_accounts.len(), 2);

    data.remove_deleted_tunnel("t-aaaaab");
    assert_eq!(data.owned, ["t-aaaaac"]);

    let alive = std::collections::BTreeSet::new();
    assert!(data.reconcile_owned(&alive));
    assert!(data.owned.is_empty());
    assert!(data.tunnel_accounts.is_empty());
    // Выведенные из эксплуатации аккаунты сохранены в pending_retire до подтверждённого DELETE,
    // а основной слот туда не попадает.
    let pending_ids: Vec<&str> = data.pending_retire.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(pending_ids, vec!["ded-1", "ded-2"]);
    let ded1 = data.pending_retire[0].clone();
    assert!(data.remove_pending_retire(&ded1));
    assert_eq!(data.pending_retire.len(), 1);
    assert_eq!(data.pending_retire[0].id, "ded-2");

    // Схема PendingCreate не содержит лишнего поля tunnelMode.
    let pc = PendingCreate {
        account: sample_official_account("pc-1", "tok-pc1", [28u8; 32]),
        temp_created: true,
    };
    let pc_json = serde_json::to_value(&pc).unwrap();
    assert!(pc_json.get("tunnelMode").is_none());
}

// При переносе платной лицензии на новую регистрацию в `register_account` и
// `prepare_create_new_account` ключ лицензии записывается на диск сразу после успешного
// `PUT /account` (с `licenseUnverified=true`), ДО подтверждающего `GET /account`.
#[tokio::test]
async fn warp_bl3_two_phase_license_carry_persists_before_get() {
    let mut old = sample_official_account("old-bl3", "tok-old-bl3", [23u8; 32]);
    old.warp_plus = true;
    old.account_type = "unlimited".to_owned();
    old.license = "PAID-CARRY-BL3".to_owned();

    // 1. register_account: PUT 200 -> запись ключа на диск -> GET primary 503 -> GET alt 200.
    let d1 = TmpDir::new("fv-bl3-reg-ok-s");
    let (p1, st1) = open_store(
        &d1,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let p1_check = p1.clone();
    let f1 = FakeFetch::new("fv-bl3-reg-ok-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-bl3") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("new-bl3-1", "tok-nb1", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-bl3-1/account") => {
                let disk = read_disk_data(&p1_check);
                assert_eq!(
                    disk.account.as_ref().map(|a| a.id.as_str()),
                    Some("old-bl3"),
                    "до успешного PUT /account основной слот обязан хранить прежний аккаунт"
                );
                assert_eq!(
                    disk.pending_register.as_ref().map(|a| a.id.as_str()),
                    Some("new-bl3-1"),
                    "до успешного PUT /account новая регистрация обязана лежать в pendingRegister"
                );
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/new-bl3-1/account") => {
                let disk = read_disk_data(&p1_check);
                let acct = disk
                    .account
                    .expect("новый аккаунт должен быть на диске до GET /account");
                assert_eq!(acct.id, "new-bl3-1");
                assert_eq!(
                    acct.license, "PAID-CARRY-BL3",
                    "ключ лицензии обязан быть записан на диск сразу после PUT, до GET"
                );
                assert!(acct.license_unverified);
                assert!(!acct.warp_plus);
                FakeReply::ok(503, "temp")
            }
            ("GET", u) if u == format!("{API_BASE_ALT}/reg/new-bl3-1/account") => FakeReply::ok(
                200,
                json!({"account_type": "unlimited", "warp_plus": true, "quota": 1000}).to_string(),
            ),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out1 = warp_http::register_account(
        f1.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [24u8; 32],
            now_unix: 2100,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out1.id, "new-bl3-1");
    assert!(out1.warp_plus);
    assert!(!out1.license_unverified);
    let saved1 = read_disk_data(&p1).account.unwrap();
    assert_eq!(saved1.license, "PAID-CARRY-BL3");
    assert!(saved1.warp_plus);
    assert!(!saved1.license_unverified);

    // 2. register_account: GET падает на всех хостах -> ключ уже на диске с licenseUnverified=true.
    let d2 = TmpDir::new("fv-bl3-reg-unv-s");
    let (p2, st2) = open_store(
        &d2,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let p2_check = p2.clone();
    let f2 = FakeFetch::new("fv-bl3-reg-unv-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-bl3") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("new-bl3-2", "tok-nb2", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-bl3-2/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", _) => {
                let acct = read_disk_data(&p2_check).account.unwrap();
                assert_eq!(acct.license, "PAID-CARRY-BL3");
                assert!(acct.license_unverified);
                FakeReply::ok(503, "down")
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out2 = warp_http::register_account(
        f2.client(),
        &st2,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [25u8; 32],
            now_unix: 2100,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out2.id, "new-bl3-2");
    assert!(out2.license_unverified);
    assert!(!out2.warp_plus);
    let saved2 = read_disk_data(&p2).account.unwrap();
    assert_eq!(saved2.license, "PAID-CARRY-BL3");
    assert!(saved2.license_unverified);

    // 3. prepare_create_new_account: PUT 200 -> ключ сразу в pendingCreate до GET /account.
    let d3 = TmpDir::new("fv-bl3-create-ok-s");
    let (p3, st3) = open_store(
        &d3,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let p3_check = p3.clone();
    let f3 = FakeFetch::new("fv-bl3-create-ok-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("tun-bl3-1", "tok-tb1", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/tun-bl3-1/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/tun-bl3-1/account") => {
                let pending = read_disk_data(&p3_check)
                    .pending_create
                    .expect("pendingCreate должен содержать ключ лицензии до GET");
                assert_eq!(pending.account.id, "tun-bl3-1");
                assert_eq!(pending.account.license, "PAID-CARRY-BL3");
                assert!(pending.account.license_unverified);
                FakeReply::ok(
                    200,
                    json!({"account_type": "unlimited", "warp_plus": true, "quota": 500})
                        .to_string(),
                )
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let req = ApplyRequest {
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
    };
    let plan3 = warp_http::prepare_create_new_account(
        f3.client(),
        &st3,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [26u8; 32],
            now_unix: 2100,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(plan3.tunnel_account().license, "PAID-CARRY-BL3");
    assert!(plan3.tunnel_account().warp_plus);
    assert!(!plan3.tunnel_account().license_unverified);
    let pending3 = read_disk_data(&p3).pending_create.unwrap();
    assert_eq!(pending3.account.license, "PAID-CARRY-BL3");
    assert!(pending3.account.warp_plus);
    assert!(!pending3.account.license_unverified);

    // 4. prepare_create_new_account: GET падает -> pendingCreate хранит ключ + LicenseWarning::Unverified.
    let d4 = TmpDir::new("fv-bl3-create-unv-s");
    let mut data4 = ModuleData {
        account: Some(old),
        ..ModuleData::default()
    };
    let (p4, st4) = open_store(&d4, Some(&data4));
    let p4_check = p4.clone();
    let f4 = FakeFetch::new("fv-bl3-create-unv-f", move |call| {
        match call.method.as_str() {
            "POST" => FakeReply::ok(200, reg_ok_json("tun-bl3-2", "tok-tb2", true, "free", "")),
            "PUT" => FakeReply::ok(200, "{}"),
            "GET" => {
                let pending = read_disk_data(&p4_check).pending_create.unwrap();
                assert_eq!(pending.account.license, "PAID-CARRY-BL3");
                assert!(pending.account.license_unverified);
                FakeReply::ok(503, "down")
            }
            _ => panic!("неожиданный вызов: {call:?}"),
        }
    });
    let plan4 = warp_http::prepare_create_new_account(
        f4.client(),
        &st4,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [27u8; 32],
            now_unix: 2100,
            route: None,
        },
    )
    .await
    .unwrap();
    let pending4 = read_disk_data(&p4).pending_create.unwrap();
    assert_eq!(pending4.account.license, "PAID-CARRY-BL3");
    assert!(pending4.account.license_unverified);
    let res4 = plan4
        .finish(TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-bl3aaa".to_owned(),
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
        })
        .commit_to_data(&mut data4);
    assert_eq!(res4.warnings, vec![LicenseWarning::Unverified]);
}

// Отдельный долговечный черновик `pendingRegister` для `force` не затирает рабочий аккаунт и его
// лицензию до успеха; неудачный `DELETE` в `register_account` и `prepare_create_new_account`
// оставляет токен на диске; остановка во время переноса лицензии сохраняет рабочий слот и черновик.
#[tokio::test]
async fn warp_force_draft_registration_preserves_old_account_and_failed_delete_keeps_token() {
    let mut old_paid = sample_official_account("old-paid", "tok-old-paid", [29u8; 32]);
    old_paid.warp_plus = true;
    old_paid.account_type = "unlimited".to_owned();
    old_paid.license = "PAID-DO-NOT-LOSE".to_owned();
    let old_pub = old_paid.public_key.clone();

    // 1. force=true (PATCH 404 -> POST /reg warp_enabled=false -> PATCH 503 -> DELETE 503):
    //    рабочий аккаунт с токеном и лицензией не затёрт, а черновик остаётся в pendingRegister.
    let d1 = TmpDir::new("fv-draft-fail-s");
    let (p1, st1) = open_store(
        &d1,
        Some(&ModuleData {
            account: Some(old_paid.clone()),
            ..ModuleData::default()
        }),
    );
    let p1_check = p1.clone();
    let f1 = FakeFetch::new("fv-draft-fail-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-paid") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("draft-1", "tok-draft-1", false, "free", ""))
            }
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/draft-1") => {
                let disk = read_disk_data(&p1_check);
                let live = disk
                    .account
                    .expect("рабочий аккаунт не должен затираться во время force-регистрации");
                assert_eq!(live.id, "old-paid");
                assert_eq!(live.public_key, old_pub);
                assert_eq!(live.token, "tok-old-paid");
                assert_eq!(live.license, "PAID-DO-NOT-LOSE");
                let draft = disk
                    .pending_register
                    .expect("черновик обязан лежать в pendingRegister до PATCH");
                assert_eq!(draft.id, "draft-1");
                assert_eq!(draft.token, "tok-draft-1");
                FakeReply::ok(503, "patch down")
            }
            ("DELETE", u) if u.ends_with("/reg/draft-1") => FakeReply::ok(503, "delete down"),
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => FakeReply::ok(503, "alt down"),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let err1 = warp_http::register_account(
        f1.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [30u8; 32],
            now_unix: 2200,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err1.code(), "freevpn.upstream_error");
    let after1 = read_disk_data(&p1);
    let kept_old = after1.account.unwrap();
    assert_eq!(kept_old.id, "old-paid");
    assert_eq!(kept_old.token, "tok-old-paid");
    assert_eq!(kept_old.license, "PAID-DO-NOT-LOSE");
    let kept_draft = after1
        .pending_register
        .expect("при неудачном DELETE черновик pendingRegister обязан остаться на диске");
    assert_eq!(kept_draft.id, "draft-1");
    assert_eq!(kept_draft.token, "tok-draft-1");

    // 2. prepare_create_new_account: POST /reg (warp_enabled=false) -> PATCH 503 -> DELETE 503:
    //    pendingCreate НЕ стирается до подтверждённого DELETE.
    let d2 = TmpDir::new("fv-pcreate-faildel-s");
    let (p2, st2) = open_store(
        &d2,
        Some(&ModuleData {
            account: Some(old_paid.clone()),
            ..ModuleData::default()
        }),
    );
    let f2 = FakeFetch::new("fv-pcreate-faildel-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => FakeReply::ok(
                200,
                reg_ok_json("half-create", "tok-half-create", false, "free", ""),
            ),
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/half-create") => {
                FakeReply::ok(503, "patch fail")
            }
            ("DELETE", u) if u.ends_with("/reg/half-create") => FakeReply::ok(503, "del fail"),
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => FakeReply::ok(503, "alt fail"),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let req = ApplyRequest {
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
    };
    let err2 = warp_http::prepare_create_new_account(
        f2.client(),
        &st2,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [31u8; 32],
            now_unix: 2210,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err2.code(), "freevpn.upstream_error");
    let after2 = read_disk_data(&p2);
    let kept_pc = after2
        .pending_create
        .expect("при неудачном DELETE pendingCreate обязан остаться на диске с токеном");
    assert_eq!(kept_pc.account.id, "half-create");
    assert_eq!(kept_pc.account.token, "tok-half-create");

    // 3. Остановка модуля (stop_tx=true -> Cancelled) во время переноса лицензии PUT /account:
    //    POST /reg завершается штатно, в обработчике PUT /account проверяем диск и подаём stop_tx
    //    при заблокированном ответе PUT -> рабочий слот и лицензия не потеряны, черновик на диске.
    let d3 = TmpDir::new("fv-draft-cancel-lic-s");
    let (p3, st3) = open_store(
        &d3,
        Some(&ModuleData {
            account: Some(old_paid),
            ..ModuleData::default()
        }),
    );
    let p3_check = p3.clone();
    let (stop_tx, stop_rx) = watch::channel(false);
    let (hold_tx_init, hold_rx) = std::sync::mpsc::channel::<()>();
    let hold_rx = Arc::new(Mutex::new(hold_rx));
    let f3 = FakeFetch::with_stop("fv-draft-cancel-lic-f", Some(stop_rx), move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-paid") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("draft-lic", "tok-draft-lic", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/draft-lic/account") => {
                let disk = read_disk_data(&p3_check);
                assert_eq!(disk.account.as_ref().map(|a| a.id.as_str()), Some("old-paid"));
                assert_eq!(
                    disk.pending_register.as_ref().map(|a| a.id.as_str()),
                    Some("draft-lic")
                );
                let _ = stop_tx.send(true);
                let _ = hold_rx.lock().unwrap().recv();
                FakeReply::ok(200, "{}")
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    // `hold_tx` объявлен после `f3`, чтобы при выходе/панике закрывался раньше `FakeFetch::drop`.
    let _hold_tx = hold_tx_init;
    let err3 = warp_http::register_account(
        f3.client(),
        &st3,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [32u8; 32],
            now_unix: 2220,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err3.code(), "freevpn.upstream_error");
    assert!(
        f3.calls()
            .iter()
            .any(|c| c.method == "PUT" && c.url.ends_with("/reg/draft-lic/account")),
        "отмена обязана сработать именно на шаге PUT /account"
    );
    let after3 = read_disk_data(&p3);
    let live3 = after3.account.unwrap();
    assert_eq!(live3.id, "old-paid");
    assert_eq!(live3.license, "PAID-DO-NOT-LOSE");
    let draft3 = after3
        .pending_register
        .expect("черновик обязан сохраниться в pendingRegister при остановке на PUT /account");
    assert_eq!(draft3.id, "draft-lic");
    assert_eq!(draft3.token, "tok-draft-lic");
}

// Регрессия B1: разные ключевые пары на запасном хосте Cloudflare и различение реальных
// регистраций строго по ID в `pending_retire` (с сохранением защиты импортированного `.conf`).
#[tokio::test]
async fn warp_b1_distinct_keys_on_failover_and_id_based_pending_retire() {
    // 1. Отказ PATCH+DELETE на primary + успех на alt: ключи разные, abn-1 остаётся в pending_retire.
    let d1 = TmpDir::new("fv-b1-alt-ok-s");
    let (p1, st1) = open_store(&d1, None);
    let f1 = FakeFetch::new("fv-b1-alt-ok-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("abn-prim", "tok-abn-p", false, "free", ""))
            }
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/abn-prim") => {
                FakeReply::ok(503, "primary patch down")
            }
            ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/abn-prim") => {
                FakeReply::ok(503, "primary delete down")
            }
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                FakeReply::ok(200, reg_ok_json("alt-good", "tok-alt-g", true, "free", ""))
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out1 = warp_http::register_account(
        f1.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [41u8; 32],
            now_unix: 2300,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out1.id, "alt-good");
    let disk1 = read_disk_data(&p1);
    assert_eq!(disk1.account.unwrap().id, "alt-good");
    assert_eq!(disk1.pending_retire.len(), 1);
    assert_eq!(disk1.pending_retire[0].id, "abn-prim");
    assert_eq!(disk1.pending_retire[0].token, "tok-abn-p");
    assert_ne!(
        disk1.pending_retire[0].public_key, out1.public_key,
        "брошенная и успешная регистрации на разных хостах обязаны иметь разные ключи"
    );

    // 2. Оба хоста упали на PATCH+DELETE: оба токена сохраняются и после сведения оба в pending_retire.
    let d2 = TmpDir::new("fv-b1-both-fail-s");
    let (p2, st2) = open_store(&d2, None);
    let f2 = FakeFetch::new("fv-b1-both-fail-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("abn-a", "tok-a", false, "free", ""))
            }
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                FakeReply::ok(200, reg_ok_json("abn-b", "tok-b", false, "free", ""))
            }
            ("PATCH", _) => FakeReply::ok(503, "patch fail"),
            ("DELETE", _) => FakeReply::ok(503, "delete fail"),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    assert!(
        warp_http::register_account(
            f2.client(),
            &st2,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest::default(),
                secret: [42u8; 32],
                now_unix: 2310,
                route: None,
            },
        )
        .await
        .is_err()
    );
    let disk2 = read_disk_data(&p2);
    let kept_draft = disk2
        .pending_register
        .expect("один неснятый черновик обязан остаться в pendingRegister");
    assert_eq!(
        disk2.pending_retire.len(),
        1,
        "второй неснятый токен обязан остаться в pendingRetire"
    );
    assert_ne!(
        kept_draft.public_key, disk2.pending_retire[0].public_key,
        "регистрации на разных хостах обязаны иметь разные публичные ключи"
    );
    let mut ids = [
        kept_draft.id.as_str(),
        disk2.pending_retire[0].id.as_str(),
    ];
    ids.sort_unstable();
    assert_eq!(
        ids,
        ["abn-a", "abn-b"],
        "при отказе обоих хостов оба токена обязаны сохраниться на диске"
    );

    // 3. Даже при одинаковом public_key две реальные регистрации с разными id не смешиваются,
    //    а импортированный .conf без токена по-прежнему защищается по public_key.
    let reg_a = sample_official_account("reg-a", "tok-ra", [43u8; 32]);
    let reg_b = sample_official_account("reg-b", "tok-rb", [43u8; 32]);
    assert_eq!(reg_a.public_key, reg_b.public_key);

    let mut md_both = ModuleData::default();
    assert!(md_both.push_pending_retire(reg_a.clone()));
    assert!(md_both.push_pending_retire(reg_b.clone()));
    assert_eq!(
        md_both.pending_retire.len(),
        2,
        "две регистрации с разными id обязаны обе попадать в pendingRetire даже при совпадении ключа"
    );
    assert!(md_both.remove_pending_retire(&reg_b));
    assert_eq!(md_both.pending_retire.len(), 1);
    assert_eq!(md_both.pending_retire[0].id, "reg-a");

    let mut md = ModuleData {
        account: Some(reg_b.clone()),
        ..ModuleData::default()
    };
    assert!(!md.is_primary_account(&reg_a));
    assert!(md.push_pending_retire(reg_a.clone()));
    assert!(!md.remove_pending_retire(&reg_b));
    assert!(md.has_pending_retire(&reg_a));
    assert_eq!(md.pending_retire.len(), 1);

    let mut conf_acct = sample_official_account("imported-deadbeef", "", [43u8; 32]);
    conf_acct.has_token = false;
    conf_acct.imported = true;
    conf_acct.token_origin = TokenOrigin::Unknown;
    let mut md_conf = ModuleData {
        account: Some(conf_acct),
        ..ModuleData::default()
    };
    assert!(
        md_conf.is_primary_account(&reg_a),
        "импортированный .conf без токена обязан защищаться от снятия по совпадению public_key"
    );
    assert!(!md_conf.push_pending_retire(reg_a));
}

// Регрессия B3: ошибка записи `Storage` во втором `persist_target_account` при `!warp_enabled`
// и неудачном `DELETE` не стирает уже записанный на диск черновик (`pendingRegister`/`pendingCreate`).
#[tokio::test]
async fn warp_b3_storage_error_with_failed_delete_keeps_pending_token() {
    struct PartDirGuard(PathBuf);
    impl Drop for PartDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    // 1. register_account (`pendingRegister`).
    {
        let dir = TmpDir::new("fv-b3-reg-s");
        let (path, store) = open_store(&dir, None);
        let part_dir = PathBuf::from(format!("{}.part", path.display()));
        let _part_guard = PartDirGuard(part_dir.clone());
        let part_on_patch = part_dir.clone();
        let part_on_del = part_dir;
        let fetch = FakeFetch::new("fv-b3-reg-f", move |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    FakeReply::ok(200, reg_ok_json("b3-reg", "tok-b3-reg", false, "free", ""))
                }
                ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/b3-reg") => {
                    // Блокируем следующую атомарную запись созданием каталога `.part`.
                    std::fs::create_dir(&part_on_patch).unwrap();
                    FakeReply::ok(200, reg_ok_json("b3-reg", "tok-b3-reg", true, "free", ""))
                }
                ("DELETE", u) if u.ends_with("/reg/b3-reg") => {
                    // Снимаем сбой диска до cleanup_failed_new_registration, но DELETE падает с 503.
                    let _ = std::fs::remove_dir(&part_on_del);
                    FakeReply::ok(503, "delete down")
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });
        let err = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest::default(),
                secret: [44u8; 32],
                now_unix: 2400,
                route: None,
            },
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err.code(), "freevpn.storage_error");
        let after = read_disk_data(&path);
        let kept = after
            .pending_register
            .expect("при Storage-ошибке и неудавшемся DELETE pendingRegister нельзя стирать");
        assert_eq!(kept.id, "b3-reg");
        assert_eq!(kept.token, "tok-b3-reg");
        assert!(
            fetch
                .calls()
                .iter()
                .any(|c| c.method == "DELETE" && c.url == format!("{API_BASE_ALT}/reg/b3-reg")),
            "cleanup обязан попробовать DELETE и на запасном хосте"
        );
    }

    // 2. prepare_create_new_account (`pendingCreate`).
    {
        let dir = TmpDir::new("fv-b3-create-s");
        let init = ModuleData {
            account: Some(sample_official_account("prim-b3", "tok-pb3", [45u8; 32])),
            ..ModuleData::default()
        };
        let (path, store) = open_store(&dir, Some(&init));
        let part_dir = PathBuf::from(format!("{}.part", path.display()));
        let _part_guard = PartDirGuard(part_dir.clone());
        let part_on_patch = part_dir.clone();
        let part_on_del = part_dir;
        let fetch = FakeFetch::new("fv-b3-create-f", move |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => FakeReply::ok(
                    200,
                    reg_ok_json("b3-create", "tok-b3-create", false, "free", ""),
                ),
                ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/b3-create") => {
                    std::fs::create_dir(&part_on_patch).unwrap();
                    FakeReply::ok(
                        200,
                        reg_ok_json("b3-create", "tok-b3-create", true, "free", ""),
                    )
                }
                ("DELETE", u) if u.ends_with("/reg/b3-create") => {
                    let _ = std::fs::remove_dir(&part_on_del);
                    FakeReply::ok(503, "delete down")
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });
        let req = ApplyRequest {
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
        };
        let err = warp_http::prepare_create_new_account(
            fetch.client(),
            &store,
            CreateNewParams {
                tunnels: &[],
                used_ipv4: &[],
                req: &req,
                secret: [46u8; 32],
                now_unix: 2410,
                route: None,
            },
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err.code(), "freevpn.storage_error");
        let after = read_disk_data(&path);
        let kept = after
            .pending_create
            .expect("при Storage-ошибке и неудавшемся DELETE pendingCreate нельзя стирать");
        assert_eq!(kept.account.id, "b3-create");
        assert_eq!(kept.account.token, "tok-b3-create");
    }
}

// B2: черновик не записался на диск и `DELETE` не прошёл — токен живой регистрации не забыт:
// он пишется вместо черновика, как только диск снова доступен.
#[tokio::test]
async fn warp_unwritten_draft_with_failed_delete_is_saved() {
    let dir = TmpDir::new("fv-nodraft-s");
    let (path, store) = open_store(&dir, None);
    let part = PathBuf::from(format!("{}.part", path.display()));
    let fetch = FakeFetch::new("fv-nodraft-f", move |call| match call.method.as_str() {
        "POST" => {
            // Каталог на месте временного файла: запись черновика откажет.
            std::fs::create_dir(&part).unwrap();
            FakeReply::ok(200, reg_ok_json("lost", "tok-lost", false, "free", ""))
        }
        "DELETE" => {
            let _ = std::fs::remove_dir(&part);
            FakeReply::ok(503, "delete down")
        }
        other => panic!("неожиданный вызов: {other}"),
    });
    let err = warp_http::register_account(
        fetch.client(),
        &store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [47u8; 32],
            now_unix: 2420,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.storage_error");
    let kept = read_disk_data(&path)
        .pending_register
        .expect("неснятая регистрация обязана остаться на диске");
    assert_eq!((kept.id.as_str(), kept.token.as_str()), ("lost", "tok-lost"));
}

// Регрессия B4: `reconcile_owned` не ставит на снятие аккаунт, занятый другим живым туннелем,
// и не дублирует аккаунт двух исчезнувших туннелей.
#[test]
fn warp_b4_stale_tunnels_keep_live_shared_account_and_dedup() {
    let primary = sample_official_account("prim-b4", "tok-pb4", [47u8; 32]);
    let shared_live = sample_official_account("shared-live", "tok-sl", [48u8; 32]);
    let dup_dead = sample_official_account("dup-dead", "tok-dd", [49u8; 32]);

    let mut data = ModuleData {
        account: Some(primary),
        owned: vec![
            "t-live22".into(),
            "t-dead22".into(),
            "t-dupa22".into(),
            "t-dupb22".into(),
        ],
        tunnel_accounts: vec![
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-live22".into(),
                account: shared_live.clone(),
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dead22".into(),
                account: shared_live,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dupa22".into(),
                account: dup_dead.clone(),
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dupb22".into(),
                account: dup_dead,
            },
        ],
        ..ModuleData::default()
    };
    assert!(data.reconcile_owned(&["t-live22".to_owned()].into()));
    let retired_ids: Vec<&str> = data.pending_retire.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(retired_ids, ["dup-dead"]);
    assert_eq!(data.owned, ["t-live22"]);
}

// Регрессия B5: остановка модуля (`Cancelled`) во время переноса лицензии (`PUT /account` или
// `GET /account`) в `prepare_create_new_account` прерывает операцию до создания туннеля в ядре
// и сохраняет `pendingCreate` с токеном на диске.
#[tokio::test]
async fn warp_b5_cancel_during_create_license_carry_aborts_before_plan() {
    let mut paid = sample_official_account("paid-b5", "tok-paid-b5", [50u8; 32]);
    paid.warp_plus = true;
    paid.account_type = "unlimited".to_owned();
    paid.license = "PAID-B5-KEY".to_owned();
    let req = ApplyRequest {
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
    };

    // 1. Остановка во время PUT /account.
    {
        let dir = TmpDir::new("fv-b5-put-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(paid.clone()),
                ..ModuleData::default()
            }),
        );
        let (stop_tx, stop_rx) = watch::channel(false);
        let (hold_tx_init, hold_rx) = std::sync::mpsc::channel::<()>();
        let hold_rx = Arc::new(Mutex::new(hold_rx));
        let fetch = FakeFetch::with_stop("fv-b5-put-f", Some(stop_rx), move |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    FakeReply::ok(200, reg_ok_json("b5-put", "tok-b5-put", true, "free", ""))
                }
                ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/b5-put/account") => {
                    let _ = stop_tx.send(true);
                    let _ = hold_rx.lock().unwrap().recv();
                    FakeReply::ok(200, "{}")
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });
        let _hold_tx = hold_tx_init;
        let err = warp_http::prepare_create_new_account(
            fetch.client(),
            &store,
            CreateNewParams {
                tunnels: &[],
                used_ipv4: &[],
                req: &req,
                secret: [51u8; 32],
                now_unix: 2500,
                route: None,
            },
        )
        .await
        .expect_err("остановка на PUT /account обязана прервать создание туннеля");
        assert_eq!(err.code(), "freevpn.upstream_error");
        let disk = read_disk_data(&path);
        let kept = disk
            .pending_create
            .expect("pendingCreate обязан остаться на диске при остановке на PUT /account");
        assert_eq!(kept.account.id, "b5-put");
        assert_eq!(kept.account.token, "tok-b5-put");
    }

    // 2. Остановка во время GET /account (после успешного PUT).
    {
        let dir = TmpDir::new("fv-b5-get-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(paid),
                ..ModuleData::default()
            }),
        );
        let (stop_tx, stop_rx) = watch::channel(false);
        let (hold_tx_init, hold_rx) = std::sync::mpsc::channel::<()>();
        let hold_rx = Arc::new(Mutex::new(hold_rx));
        let fetch = FakeFetch::with_stop("fv-b5-get-f", Some(stop_rx), move |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    FakeReply::ok(200, reg_ok_json("b5-get", "tok-b5-get", true, "free", ""))
                }
                ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/b5-get/account") => {
                    FakeReply::ok(200, "{}")
                }
                ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/b5-get/account") => {
                    let _ = stop_tx.send(true);
                    let _ = hold_rx.lock().unwrap().recv();
                    FakeReply::ok(200, "{}")
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });
        let _hold_tx = hold_tx_init;
        let err = warp_http::prepare_create_new_account(
            fetch.client(),
            &store,
            CreateNewParams {
                tunnels: &[],
                used_ipv4: &[],
                req: &req,
                secret: [52u8; 32],
                now_unix: 2510,
                route: None,
            },
        )
        .await
        .expect_err("остановка на GET /account обязана прервать создание туннеля");
        assert_eq!(err.code(), "freevpn.upstream_error");
        let disk = read_disk_data(&path);
        let kept = disk
            .pending_create
            .expect("pendingCreate обязан остаться на диске при остановке на GET /account");
        assert_eq!(kept.account.id, "b5-get");
        assert_eq!(kept.account.license, "PAID-B5-KEY");
    }
}

// Регрессия C1 / B5: при `force: true` и наличии устаревшего туннеля с `reuseAccount = true`
// в `tunnel_accounts` сохраняемая по B5 платная регистрация не попадает в `pending_retire`,
// тогда как сторонние устаревшие выделенные туннели и бесплатный прежний
// аккаунт продолжают штатно ставиться на снятие.
#[tokio::test]
async fn warp_c1_b5_stale_tunnel_keeps_paid_account_out_of_pending_retire() {
    // 1. B5 через relayUrl: платный `old-paid` (устаревший `t-dead22`) остаётся без DELETE,
    //    а сторонний устаревший выделенный `ded-stale` (`t-ded222`) попадает в `pending_retire`.
    {
        let mut old_paid = sample_official_account("old-paid", "tok-old-paid", [53u8; 32]);
        old_paid.warp_plus = true;
        old_paid.account_type = "unlimited".to_owned();
        old_paid.license = "LIC-KEY-C1".to_owned();
        let ded_stale = sample_official_account("ded-stale", "tok-ded-stale", [54u8; 32]);

        let dir = TmpDir::new("fv-c1-b5-relay-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(old_paid.clone()),
                owned: vec!["t-dead22".into(), "t-ded222".into()],
                tunnel_accounts: vec![
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-dead22".into(),
                        account: old_paid,
                    },
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-ded222".into(),
                        account: ded_stale,
                    },
                ],
                ..ModuleData::default()
            }),
        );
        let fetch = FakeFetch::new("fv-c1-b5-relay-f", |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", "https://relay.example/v0a4005/reg") => {
                    FakeReply::ok(200, reg_ok_json("fresh-1", "tok-fresh-1", true, "free", ""))
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });

        let out = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest {
                    force: true,
                    relay_url: "https://relay.example".to_owned(),
                },
                secret: [55u8; 32],
                now_unix: 2600,
                route: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(out.id, "fresh-1");
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().id, "fresh-1");
        assert!(disk.owned.is_empty());
        assert!(disk.tunnel_accounts.is_empty());
        let pending_ids: Vec<&str> = disk.pending_retire.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            pending_ids,
            ["ded-stale"],
            "в pending_retire не должно быть платного old-paid"
        );
    }

    // 2. B5 после PATCH 404 + PUT /account 403 (DeviceLimit) с устаревшим `t-dead22`:
    //    `old-404` не попадает в `pending_retire`.
    {
        let mut old_404 = sample_official_account("old-404", "tok-old-404", [56u8; 32]);
        old_404.warp_plus = true;
        old_404.account_type = "unlimited".to_owned();
        old_404.license = "LIC-404".to_owned();

        let dir = TmpDir::new("fv-c1-b5-404-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(old_404.clone()),
                owned: vec!["t-dead22".into()],
                tunnel_accounts: vec![TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-dead22".into(),
                    account: old_404,
                }],
                ..ModuleData::default()
            }),
        );
        let fetch = FakeFetch::new("fv-c1-b5-404-f", |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-404") => {
                    FakeReply::ok(404, "not found")
                }
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    FakeReply::ok(200, reg_ok_json("fresh-2", "tok-fresh-2", true, "free", ""))
                }
                ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/fresh-2/account") => {
                    FakeReply::ok(
                        403,
                        json!({"errors":[{"code":1014,"message":"Too many devices"}]}).to_string(),
                    )
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });

        let out = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest {
                    force: true,
                    relay_url: String::new(),
                },
                secret: [57u8; 32],
                now_unix: 2610,
                route: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(out.id, "fresh-2");
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().id, "fresh-2");
        assert!(disk.owned.is_empty());
        assert!(disk.tunnel_accounts.is_empty());
        assert!(disk.pending_retire.is_empty());
    }

    // 3. Контрольная ветка (бесплатный аккаунт `keep_old == false` + устаревший `t-dead22`):
    //    `t-dead22` очищается, а прежний `old-free` штатно попадает в `pending_retire`.
    {
        let old_free = sample_official_account("old-free", "tok-old-free", [58u8; 32]);
        let dir = TmpDir::new("fv-c1-free-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(old_free.clone()),
                owned: vec!["t-dead22".into()],
                tunnel_accounts: vec![TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-dead22".into(),
                    account: old_free,
                }],
                ..ModuleData::default()
            }),
        );
        let fetch = FakeFetch::new("fv-c1-free-f", |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", "https://relay.example/v0a4005/reg") => {
                    FakeReply::ok(200, reg_ok_json("fresh-3", "tok-fresh-3", true, "free", ""))
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });

        let out = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest {
                    force: true,
                    relay_url: "https://relay.example".to_owned(),
                },
                secret: [59u8; 32],
                now_unix: 2620,
                route: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(out.id, "fresh-3");
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().id, "fresh-3");
        assert!(disk.owned.is_empty());
        assert!(disk.tunnel_accounts.is_empty());
        let pending_ids: Vec<&str> = disk.pending_retire.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(pending_ids, ["old-free"]);
    }
}

// B37: частичное обновление `config.scanInterface` сохраняется и сбрасывается пустой строкой.
#[test]
fn warp_item4_config_patch_preserves_scan_interface() {
    let mut data = ModuleData::default();
    let p1: ConfigPatch = serde_json::from_str(r#"{"scanInterface":"opkgtun3"}"#).unwrap();
    let c1 = warp::apply_config_patch(&mut data, p1).unwrap();
    assert_eq!(c1.scan_interface, "opkgtun3");

    // Правка другого поля не сбрасывает scanInterface.
    let p2: ConfigPatch = serde_json::from_str(r#"{"excludeColos":["KJA"]}"#).unwrap();
    let c2 = warp::apply_config_patch(&mut data, p2).unwrap();
    assert_eq!(c2.exclude_colos, ["KJA"]);
    assert_eq!(c2.scan_interface, "opkgtun3");

    // Пустая строка сбрасывает на маршрут по умолчанию.
    let p3: ConfigPatch = serde_json::from_str(r#"{"scanInterface":""}"#).unwrap();
    let c3 = warp::apply_config_patch(&mut data, p3).unwrap();
    assert!(c3.scan_interface.is_empty());
}

// B15, B18, B42: удаление аккаунта проверяет занятость ключей обоих слотов (включая чужие
// туннели по `publicKey`) и переносит и основной слот, и `scan_account` в `pending_retire`.
#[test]
fn warp_delete_accounts_retires_primary_and_scan_slot() {
    let primary = sample_official_account("prim-del", "tok-p", [23u8; 32]);
    let scan_slot = sample_official_account("scan-del", "tok-s", [24u8; 32]);
    let mut data = ModuleData {
        account: Some(primary),
        scan_account: Some(scan_slot.clone()),
        ..ModuleData::default()
    };

    // Если ключ scan_account занят чужим туннелем (B18) — отказ 409 key_in_use и данные не тронуты.
    let busy_tunnels = vec![TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-scan1".to_owned(),
        name: "Manual WARP".to_owned(),
        iface: "opkgtun1".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        address_v4: "172.16.0.3".to_owned(),
        local_public_key: scan_slot.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        owned: false,
        running: true,
        state: TunnelState::Running,
        reason: None,
        stale: false,
        default_route: false,
        protected: true,
        protect_reason: "foreign".to_owned(),
    }];
    let err = warp::delete_account(&mut data, &busy_tunnels).unwrap_err();
    assert_eq!(err.code(), "freevpn.key_in_use");
    assert!(data.account.is_some());
    assert!(data.scan_account.is_some());
    assert!(data.pending_retire.is_empty());

    // Когда оба ключа свободны — оба аккаунта очищаются и уходят в долговечный `pending_retire`.
    warp::delete_account(&mut data, &[]).unwrap();
    let ids: Vec<&str> = data.pending_retire.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, vec!["prim-del", "scan-del"]);
    assert!(data.account.is_none());
    assert!(data.scan_account.is_none());
}
