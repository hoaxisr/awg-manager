#![allow(dead_code)]

//! Общая обвязка интеграционных тестов `freevpn` (`FakeCore`, Unix-сокет, фейковый
//! `awgm-fetch` через POSIX FIFO, прокси `SilentCore`, управляемые часы и наблюдатель
//! проходов `proton_worker`).

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::get_warp::{WAITS, Waits};
use awgm_mod_freevpn::module::{RunHooks, run_with};
use awgm_mod_freevpn::proton::{
    ProtonAccount, ProtonSecrets, ProtonServer, ProtonSource, generate_proton_keys,
};
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

pub const TEST_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

pub fn b64_key(seed_byte: u8) -> String {
    let mut k = [0u8; 32];
    k[0] = seed_byte;
    k[31] = seed_byte.wrapping_add(17);
    B64_STD.encode(k)
}

pub fn sample_free_proton(seed_byte: u8, exp: i64, refresh: i64, servers_at: i64) -> ProtonAccount {
    let keys = generate_proton_keys([seed_byte; 32]);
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
            },
            ProtonServer {
                name: "JP-FREE#2".to_owned(),
                country: "JP".to_owned(),
                city: "Tokyo".to_owned(),
                load: 35,
                endpoint: "203.0.113.20:51820".to_owned(),
                public_key: b64_key(2),
            },
        ],
        servers_at_unix: servers_at,
        old_keys: Vec::new(),
        need_key: String::new(),
        secrets: ProtonSecrets {
            private_key: keys.wg_private_key.clone(),
            uid: "uid-seed".to_owned(),
            access_token: "at-seed".to_owned(),
            refresh_token: "rt-seed".to_owned(),
        },
    }
}

pub struct H {
    pub d: TmpDir,
    pub fake: FakeCore,
    pub env: HashMap<&'static str, String>,
    /// Адреса интерфейсов роутера, какими их видит модуль.
    pub iface_ipv4: Arc<Mutex<Vec<String>>>,
    /// Сроки «Получить WARP» после записи туннеля.
    pub waits: Waits,
    /// Как `live_core` поступает с записью туннеля.
    pub core_mode: Arc<Mutex<CoreMode>>,
    /// Туннели `live_core`.
    pub tunnels: Arc<Mutex<Value>>,
    pub clock: Option<Arc<Mutex<i64>>>,
    worker_tx: watch::Sender<(u64, bool)>,
    worker_rx: watch::Receiver<(u64, bool)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum CoreMode {
    #[default]
    Live,
    /// Применяет молча: `tunnel.changed` не уходит.
    NoEvents,
    /// Запись принята, но не применена: в `peer` она есть, `endpoint`, `state` и рукопожатие
    /// прежние, `tunnel.changed` не уходит.
    Accepts,
    /// Отвергает: туннели прежние.
    Refuses,
    /// Запись принята, а шаг туннеля отказал: `state: error` с причиной и `tunnel.changed`; `endpoint`
    /// прежний. `applied` — устройство уже на новом сервере, не встал маршрут до него: `stale` снят.
    /// Запись вернули к прежней — ждать нечего.
    Fails { applied: bool },
}

pub struct Running {
    pub task: JoinHandle<u8>,
    pub stop: oneshot::Sender<()>,
}

impl Running {
    pub async fn stop(self) -> u8 {
        let _ = self.stop.send(());
        tokio::time::timeout(TEST_WAIT_TIMEOUT, self.task)
            .await
            .expect("таймаут остановки модуля")
            .unwrap()
    }
}

pub async fn recv_timeout<T>(rx: &mut mpsc::UnboundedReceiver<T>, what: &str) -> T {
    tokio::time::timeout(TEST_WAIT_TIMEOUT, rx.recv())
        .await
        .unwrap_or_else(|_| panic!("таймаут ожидания: {what}"))
        .unwrap_or_else(|| panic!("канал закрыт при ожидании: {what}"))
}

pub async fn wait_event_reason(rx: &mut mpsc::UnboundedReceiver<Recorded>, wanted: &str) {
    loop {
        let rec = recv_timeout(rx, &format!("событие {wanted}")).await;
        if rec.body["reason"].as_str() == Some(wanted) {
            return;
        }
    }
}

/// Одноразовый шлюз для паузы внутри потока `FetchServer`: `GateGuard` автоматически
/// отпускает шлюз при `Drop`, поэтому провал `assert!` до `release()` не вешает `FetchServer::drop`.
#[derive(Clone)]
pub struct Gate {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

pub struct GateGuard {
    gate: Gate,
}

impl Gate {
    pub fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub fn wait(&self) {
        let (lock, cv) = &*self.inner;
        let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*open {
            open = cv.wait(open).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn release(&self) {
        let (lock, cv) = &*self.inner;
        let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
        *open = true;
        cv.notify_all();
    }

    /// Создавайте страж ПОСЛЕ `FetchServer::install`, чтобы при панике он сработал ДО `FetchServer::drop`.
    pub fn guard(&self) -> GateGuard {
        GateGuard { gate: self.clone() }
    }
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.gate.release();
    }
}

/// Канал уведомлений от фейкового `awgm-fetch` через POSIX FIFO (без sleep/polling).
pub struct FifoTap {
    pub rx: mpsc::UnboundedReceiver<String>,
    wake_eof: Option<std::fs::File>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl FifoTap {
    pub fn new(fifo_path: &Path) -> Self {
        let status = Command::new("mkfifo")
            .arg(fifo_path)
            .status()
            .expect("mkfifo");
        assert!(status.success(), "mkfifo failed");
        let rw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(fifo_path)
            .expect("open fifo O_RDWR");
        let wake_eof = rw.try_clone().expect("clone fifo fd");
        let (tx, rx) = mpsc::unbounded_channel();
        let reader = std::thread::spawn(move || {
            let br = BufReader::new(rw);
            for line in br.lines() {
                match line {
                    Ok(l) if l == "__DONE__" => break,
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            rx,
            wake_eof: Some(wake_eof),
            reader: Some(reader),
        }
    }

    pub async fn next_request(&mut self) -> Value {
        let line = recv_timeout(&mut self.rx, "запрос к фейковому awgm-fetch").await;
        serde_json::from_str(&line).expect("JSON-строка запроса awgm-fetch")
    }
}

impl Drop for FifoTap {
    fn drop(&mut self) {
        if let Some(mut f) = self.wake_eof.take() {
            let _ = f.write_all(b"__DONE__\n");
            let _ = f.flush();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

/// Управляемый фейковый `awgm-fetch` с двусторонним FIFO для HTTP-тестов (в т.ч. паузы и обрыва).
pub struct FetchServer {
    calls: Arc<Mutex<Vec<Value>>>,
    wake_req: Option<std::fs::File>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FetchServer {
    pub fn install<F>(h: &mut H, responder: F) -> Self
    where
        F: Fn(&Value) -> (u16, String) + Send + Sync + 'static,
    {
        static NEXT_FS_ID: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT_FS_ID.fetch_add(1, Ordering::Relaxed);
        let base_dir = h.d.join(format!("fs-{id}"));
        std::fs::create_dir(&base_dir).unwrap();
        let req_fifo = base_dir.join("req.fifo");
        let resp_fifo = base_dir.join("resp.fifo");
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

        h.install_fake_fetch_named(
            &format!("fake-fetch-{id}.sh"),
            &format!(
                "#!/bin/sh\n\
                 IFS= read -r line\n\
                 printf '%s\\n' \"$line\" > '{}'\n\
                 IFS= read -r rfile < '{}'\n\
                 cat \"$rfile\"\n",
                req_fifo.display(),
                resp_fifo.display()
            ),
        );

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

    pub fn calls(&self) -> Vec<Value> {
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
            if std::thread::panicking() {
                // При панике теста не блокируем весь прогон, если callback всё ещё заблокирован.
                drop(handle);
            } else {
                handle
                    .join()
                    .expect("поток FetchServer завершился с паникой");
            }
        }
    }
}

/// Прокси перед `FakeCore`: ядро, молчащее на запросы, чья первая строка начинается с `on`.
pub struct SilentCore {
    pub on: Arc<Mutex<&'static str>>,
    pub held: mpsc::UnboundedReceiver<()>,
    pub release: Arc<Notify>,
}

impl SilentCore {
    pub fn install(h: &mut H) -> Self {
        let back = h.env[ev::CORE_SOCK].clone();
        let front = h.d.join("front.sock");
        let l = tokio::net::UnixListener::bind(&front).unwrap();
        h.env
            .insert(ev::CORE_SOCK, front.to_string_lossy().into_owned());
        // До `hold` не совпадает ни с одним запросом.
        let on = Arc::new(Mutex::new("-"));
        let release = Arc::new(Notify::new());
        let (tx, held) = mpsc::unbounded_channel();
        let (on_in, release_in) = (on.clone(), release.clone());
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let (on, release, tx) = (on_in.clone(), release_in.clone(), tx.clone());
                let back = back.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    let n = c.read(&mut buf).await.unwrap();
                    let prefix = on.lock().unwrap().as_bytes();
                    if buf[..n].starts_with(prefix) {
                        let notified = release.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        let _ = tx.send(());
                        notified.await;
                    }
                    let mut b = tokio::net::UnixStream::connect(&back).await.unwrap();
                    b.write_all(&buf[..n]).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut c, &mut b).await;
                });
            }
        });
        Self { on, held, release }
    }

    pub fn hold(&self, prefix: &'static str) {
        *self.on.lock().unwrap() = prefix;
    }
}

impl H {
    pub async fn new(name: &str) -> H {
        let d = TmpDir::new(name);
        std::fs::create_dir(d.join("data")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let p = |s: &str| d.join(s).to_string_lossy().into_owned();
        let env = HashMap::from([
            (ev::CORE_SOCK, p("c.sock")),
            (ev::MODULE_SOCK, p("m.sock")),
            (ev::MODULE_DIR, p("mod")),
            (ev::DATA_FILE, p("data/freevpn.json")),
            (ev::RUN_DIR, p("run")),
            (ev::CORE_VERSION, VERSION.to_owned()),
        ]);
        let (worker_tx, worker_rx) = watch::channel((0u64, false));
        H {
            d,
            fake,
            env,
            iface_ipv4: Arc::default(),
            waits: WAITS,
            core_mode: Arc::default(),
            tunnels: Arc::default(),
            clock: None,
            worker_tx,
            worker_rx,
        }
    }

    pub async fn with_clock(name: &str, now_unix: i64) -> H {
        let mut h = Self::new(name).await;
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.clock = Some(Arc::new(Mutex::new(now_unix)));
        h
    }

    pub fn data(&self) -> PathBuf {
        self.d.join("data/freevpn.json")
    }

    pub fn sock(&self) -> PathBuf {
        self.d.join("m.sock")
    }

    pub fn set_clock(&self, now_unix: i64) {
        *self
            .clock
            .as_ref()
            .expect("часы не включены")
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = now_unix;
    }

    pub fn worker_passes(&self) -> u64 {
        self.worker_rx.borrow().0
    }

    /// Ждёт, пока `proton_worker` завершит не менее `min_pass` полных проходов и станет не занят.
    pub async fn wait_worker_pass(&mut self, min_pass: u64) -> u64 {
        tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
            self.worker_rx
                .wait_for(|&(pass, busy)| pass >= min_pass && !busy)
                .await
                .expect("канал наблюдателя proton_worker закрыт")
                .0
        })
        .await
        .unwrap_or_else(|_| panic!("таймаут ожидания прохода proton_worker >= {min_pass}"))
    }

    /// Ждёт завершения текущего прохода `proton_worker`, если он сейчас выполняется.
    pub async fn wait_worker_idle(&mut self) -> u64 {
        tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
            self.worker_rx
                .wait_for(|&(_, busy)| !busy)
                .await
                .expect("канал наблюдателя proton_worker закрыт")
                .0
        })
        .await
        .expect("таймаут ожидания простоя proton_worker")
    }

    /// Ждёт входа `proton_worker` в активный проход (`busy == true`).
    pub async fn wait_worker_busy(&mut self) -> u64 {
        tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
            self.worker_rx
                .wait_for(|&(_, busy)| busy)
                .await
                .expect("канал наблюдателя proton_worker закрыт")
                .0
        })
        .await
        .expect("таймаут ожидания входа proton_worker в проход")
    }

    /// Прокручивает один полный проход `proton_worker` БЕЗ инкремента `reason_seq`
    /// (через отклонённый `POST /proton/import` -> `spawn_proton_op` -> `wake()`):
    /// если предшествующее событие ошибочно инкрементировало `reason_seq`, нежелательный
    /// повтор гарантированно успеет выполниться до возврата из этой функции.
    pub async fn nudge_proton_worker(&mut self) -> u64 {
        let before = self.worker_passes();
        let (st, _) = self
            .post("/api/m/freevpn/proton/import", &json!({"confs": []}))
            .await;
        assert_eq!(st, 400);
        self.wait_worker_pass(before + 1).await
    }

    /// Ждёт, пока `module::run` начнёт остановку (`ready == false` / `503` или закрыт `m.sock`).
    /// При `tokio::time::pause()` не звать: ожидание сокета само двигает стоячие часы к ближайшему сроку.
    pub async fn wait_stopping(&self) {
        let deadline = std::time::Instant::now() + TEST_WAIT_TIMEOUT;
        while std::time::Instant::now() < deadline {
            match tokio::net::UnixStream::connect(self.sock()).await {
                Err(_) => return,
                Ok(s) => {
                    let Ok((mut tx, conn)) =
                        hyper::client::conn::http1::handshake(TokioIo::new(s)).await
                    else {
                        return;
                    };
                    tokio::spawn(conn);
                    let req = hyper::Request::builder()
                        .method("GET")
                        .uri("/api/m/freevpn/state")
                        .header("host", "localhost")
                        .header(HEADER_CORE_VERSION, VERSION)
                        .body(Full::new(Bytes::new()))
                        .unwrap();
                    match tx.send_request(req).await {
                        Err(_) => return,
                        Ok(resp) if resp.status().as_u16() == 503 => return,
                        Ok(_) => {}
                    }
                }
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("таймаут ожидания начала остановки модуля");
    }

    /// Исполняемый файл пишет `install`: дескриптор записи этого процесса попал бы в чужой `fork`
    /// параллельного теста и дал бы ETXTBSY при запуске.
    pub fn install_fake_fetch(&mut self, script_body: &str) -> PathBuf {
        self.install_fake_fetch_named("fake-fetch.sh", script_body)
    }

    pub fn install_fake_fetch_named(&mut self, file_name: &str, script_body: &str) -> PathBuf {
        let src = self.d.join(format!("{file_name}.src"));
        let path = self.d.join(file_name);
        std::fs::write(&src, script_body).unwrap();
        let status = Command::new("install")
            .arg("-m755")
            .arg(&src)
            .arg(&path)
            .status()
            .expect("install -m755");
        assert!(status.success(), "install -m755 failed");
        self.env
            .insert(ev::FETCH, path.to_string_lossy().into_owned());
        path
    }

    pub fn install_fake_warpscout(&self, script_body: &str) -> PathBuf {
        let bin_dir = self.d.join("mod/bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let src = self.d.join("awgm-warpscout.src");
        let path = bin_dir.join("awgm-warpscout");
        std::fs::write(&src, script_body).unwrap();
        let status = Command::new("install")
            .arg("-m755")
            .arg(&src)
            .arg(&path)
            .status()
            .expect("install -m755");
        assert!(status.success(), "install -m755 failed");
        path
    }

    pub fn spawn(&self) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let ips = self.iface_ipv4.clone();
        let worker_tx = self.worker_tx.clone();
        let now_fn = self.clock.as_ref().map(|clock| {
            let clock = clock.clone();
            Arc::new(move || *clock.lock().unwrap_or_else(|e| e.into_inner()))
                as Arc<dyn Fn() -> i64 + Send + Sync>
        });
        let task = tokio::spawn(run_with(
            move |k| env.get(k).cloned(),
            async move {
                let _ = rx.await;
            },
            RunHooks {
                iface_ipv4: Arc::new(move || Ok(ips.lock().unwrap().clone())),
                waits: self.waits,
                now_fn,
                worker_tx: Some(worker_tx),
            },
        ));
        Running { task, stop }
    }

    pub async fn started(&self) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut reads = self.hits("GET", "/tunnels");
        let mut m = self.spawn();
        tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
            tokio::select! {
                _ = ready.recv() => {}
                c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
            }
        })
        .await
        .expect("таймаут запуска модуля до POST /ready");
        // Готовый модуль ещё раз читает туннели: не лежит ли какой (B67).
        while reads.try_recv().is_ok() {}
        recv_timeout(&mut reads, "сверка автоподмены на старте").await;
        m
    }

    pub fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        // Карточка идёт следом за каждым `freevpn.state`: тесты событий считают без неё (`tests/card.rs`).
        self.fake.on(method, path, move |r| {
            if r.body["resource"] != "freevpn.card" {
                let _ = tx.send(r.clone());
            }
        });
        rx
    }

    pub async fn call(&self, method: &str, path: &str, version: Option<&str>, body: &str) -> (u16, Value) {
        let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost")
            .header("content-type", "application/json");
        if let Some(v) = version {
            req = req.header(HEADER_CORE_VERSION, v);
        }
        let resp = tx
            .send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap())
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let b = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            if b.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&b).unwrap()
            },
        )
    }

    pub async fn get(&self, path: &str) -> (u16, Value) {
        self.call("GET", path, Some(VERSION), "").await
    }

    pub async fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        self.call("POST", path, Some(VERSION), &body.to_string())
            .await
    }

    /// Отправляет сырой HTTP/1.1 POST-запрос и возвращает сокет, чтобы тест мог оборвать его.
    pub async fn send_and_hold(&self, path: &str, body: &Value) -> tokio::net::UnixStream {
        let mut s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let payload = body.to_string();
        let raw = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: localhost\r\n\
             Content-Type: application/json\r\n\
             {HEADER_CORE_VERSION}: {VERSION}\r\n\
             Content-Length: {}\r\n\
             \r\n\
             {payload}",
            payload.len()
        );
        s.write_all(raw.as_bytes()).await.unwrap();
        s.flush().await.unwrap();
        s
    }
}
