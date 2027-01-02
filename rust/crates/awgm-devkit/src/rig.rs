//! Модуль под фейком ядра: каталог, окружение (MODULES.md §0), запуск `run` в задаче теста и запросы
//! к его сокету, как их шлёт прокси. Общие проверки каркаса — в [`crate::wired`].

use std::collections::HashMap;
use std::future::Future;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::{TmpDir, exit_within, within};

/// Версия в манифесте каталога модуля: не та, что у ядра.
pub(crate) const MODULE_VERSION: &str = "7.7.7";

/// Окружение и остановка, какими их берёт `run` модуля.
pub type Vars = Box<dyn Fn(&str) -> Option<String> + Send>;
pub type Stop = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Имена сокетов короткие (`c.sock`, `m.sock`) — предел `sun_path`.
pub struct Rig {
    pub d: TmpDir,
    pub fake: FakeCore,
    pub env: HashMap<&'static str, String>,
}

/// Запущенный модуль.
pub struct Running {
    pub task: JoinHandle<u8>,
    pub stop: oneshot::Sender<()>,
}

impl Running {
    /// Просит остановиться; код выхода.
    pub async fn stop(self) -> u8 {
        // Приёмника нет — модуль уже вышел: скажет его код.
        let _ = self.stop.send(());
        ended(self.task).await
    }
}

/// Код модуля, который выходит сам.
pub async fn ended(task: JoinHandle<u8>) -> u8 {
    within("выход модуля", task).await.unwrap()
}

impl Rig {
    /// `name` — имя каталога, `module` — имя модуля. Файла данных нет, каталог для него — есть.
    pub async fn new(name: &str, module: &str) -> Rig {
        let d = TmpDir::new(name);
        std::fs::create_dir(d.join("data")).unwrap();
        std::fs::create_dir(d.join("mod")).unwrap();
        std::fs::write(d.join("mod/manifest.json"), format!(r#"{{"version": "{MODULE_VERSION}"}}"#)).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let p = |s: &str| d.join(s).to_string_lossy().into_owned();
        let env = HashMap::from([
            (ev::CORE_SOCK, p("c.sock")),
            (ev::MODULE_SOCK, p("m.sock")),
            (ev::MODULE_DIR, p("mod")),
            (ev::DATA_FILE, p(&format!("data/{module}.json"))),
            (ev::RUN_DIR, p("run")),
            (ev::CORE_VERSION, VERSION.to_owned()),
        ]);
        Rig { d, fake, env }
    }

    pub fn data(&self) -> PathBuf {
        self.env[ev::DATA_FILE].clone().into()
    }

    pub fn sock(&self) -> PathBuf {
        self.env[ev::MODULE_SOCK].clone().into()
    }

    /// `run` модуля в задаче; останавливает `Running::stop`.
    pub fn spawn<F: Future<Output = u8> + Send + 'static>(&self, run: impl FnOnce(Vars, Stop) -> F) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let stopped = async move {
            let _ = rx.await;
        };
        let task = tokio::spawn(run(Box::new(move |k| env.get(k).cloned()), Box::pin(stopped)));
        Running { task, stop }
    }

    /// `spawn` и ожидание `POST /ready`; модуль вышел раньше — провал с его кодом.
    pub async fn started<F: Future<Output = u8> + Send + 'static>(&self, run: impl FnOnce(Vars, Stop) -> F) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut m = self.spawn(run);
        let up = async {
            tokio::select! {
                _ = ready.recv() => {}
                c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
            }
        };
        within("ready", up).await;
        m
    }

    /// Каждый принятый фейком запрос с `method` и префиксом `path` — в канал, при приёме.
    pub fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        self.hits_where(method, path, |_| true)
    }

    /// [`Rig::hits`] без запросов, которые отклонил `keep`.
    pub fn hits_where(&self, method: &str, path: &str, keep: fn(&Recorded) -> bool) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.fake.on(method, path, move |r| {
            if keep(r) {
                let _ = tx.send(r.clone());
            }
        });
        rx
    }

    /// Запросы модуля к ядру: `GET /events`.
    pub fn requests(&self) -> Vec<String> {
        self.fake.requests().iter().map(|r| format!("{} {}", r.method, r.path)).collect()
    }

    pub fn count(&self, request: &str) -> usize {
        self.requests().iter().filter(|r| *r == request).count()
    }

    /// Тела событий, отправленных модулем ядру.
    pub fn events(&self) -> Vec<Value> {
        let all = self.fake.requests().into_iter();
        all.filter(|r| r.method == "POST" && r.path == "/events").map(|r| r.body).collect()
    }

    /// Ядра больше нет: потоки событий оборваны, новых не будет.
    pub fn lose_core(&self) {
        self.fake.refuse_events(true);
        self.fake.drop_events();
    }

    /// [`send`] этому модулю.
    pub async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, Value) {
        send(self.sock(), method, path, headers, body).await.unwrap()
    }

    /// [`call`] этому модулю.
    pub async fn call(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        call(self.sock(), method, path, body).await
    }

    /// Настоящий бинарь модуля (`env!("CARGO_BIN_EXE_…")`) только с окружением §0.
    pub fn command(&self, bin: &str) -> Command {
        let mut c = Command::new(bin);
        c.env_clear().envs(&self.env).stdin(Stdio::null()).stdout(Stdio::null());
        c
    }
}

/// Запрос к сокету модуля с данными заголовками; ошибка — модуль не принял соединение или оборвал его.
pub async fn send(
    sock: impl AsRef<Path>,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(u16, Value), Box<dyn std::error::Error + Send + Sync>> {
    let (status, _, b) = raw(sock, method, path, headers, body).await?;
    Ok((status, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b)? }))
}

/// [`send`] без разбора тела: ответ не JSON или нужны заголовки.
pub async fn raw(
    sock: impl AsRef<Path>,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(u16, hyper::HeaderMap, Bytes), Box<dyn std::error::Error + Send + Sync>> {
    let s = tokio::net::UnixStream::connect(sock).await?;
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await?;
    tokio::spawn(conn);
    let mut req = hyper::Request::builder().method(method).uri(path).header("host", "localhost");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = tx.send_request(req.body(Full::new(Bytes::from(body.to_owned())))?).await?;
    let (status, headers) = (resp.status().as_u16(), resp.headers().clone());
    Ok((status, headers, resp.into_body().collect().await?.to_bytes()))
}

/// Как прокси ядра: с версией ядра. Без `Rig` — запросу в своей задаче.
pub async fn call(sock: impl AsRef<Path>, method: &str, path: &str, body: &str) -> (u16, Value) {
    send(sock, method, path, &[(HEADER_CORE_VERSION, VERSION)], body).await.unwrap()
}

/// [`call`] роутеру модуля без самого модуля: на время запроса он слушает свой сокет.
pub async fn ask(app: axum::Router, method: &str, path: &str, body: &str) -> (u16, Value) {
    let d = TmpDir::new("ask");
    let server = awgm_proto::start::serve(awgm_proto::start::bind(&d.join("m.sock")).unwrap(), app);
    let answer = call(d.join("m.sock"), method, path, body).await;
    drop(server.close());
    answer
}

/// Запуск без читателя stderr, как после смерти ядра: строка журнала не роняет модуль.
pub fn orphan(command: &mut Command) -> Child {
    let (reader, stderr) = std::io::pipe().unwrap();
    drop(reader);
    command.stderr(stderr).spawn().unwrap()
}

/// Выход бинаря; срок — хука удаления у ядра (HOOK_BOUND), он же с запасом у остановки.
pub async fn exited(child: Child) -> ExitStatus {
    tokio::task::spawn_blocking(move || exit_within(child, Duration::from_secs(60))).await.unwrap()
}

pub fn has_error(lines: &[String], parts: &[&str]) -> bool {
    lines.iter().any(|l| l.starts_with("E ") && parts.iter().all(|p| l.contains(p)))
}

/// Метка файла: та же — файл не переписан и не заменён.
pub fn mtime(p: &Path) -> (u64, i64, i64) {
    let m = std::fs::metadata(p).unwrap();
    (m.ino(), m.mtime(), m.mtime_nsec())
}
