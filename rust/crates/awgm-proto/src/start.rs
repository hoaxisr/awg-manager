//! Старт и остановка модуля по MODULES.md §4 — порядок шагов и коды выхода, общие для всех модулей.
//! Данные, приведение системы и разбор событий — у модуля.

use std::convert::Infallible;
use std::fmt::Display;
use std::future::Future;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::pin::Pin;

use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::core::{Core, CoreError, Events};
use crate::events::CoreEvent;
use crate::{exit, log};

/// Переменная окружения процесса по имени.
pub type Get = fn(&str) -> Option<String>;
/// Готов, когда ядро просит остановиться.
pub type Stop = Pin<Box<dyn Future<Output = ()>>>;

/// Процесс модуля: однопоточный рантайм, SIGTERM → `Stop`, выход с кодом `run`. С аргументом
/// `uninstall` (хук удаления, MODULES.md §4) — вместо `run` работает `uninstall`, и SIGTERM его
/// прерывает. Модулю, которому нечего снимать, — `async { exit::OK }`. С аргументом `release`
/// (конец без перезапуска, §4) — выход 0: снимать за упавшим модулю этой сборки нечего, а без
/// разбора слова запустился бы второй экземпляр.
pub fn main<F: Future<Output = u8>>(uninstall: impl Future<Output = u8>, run: impl FnOnce(Get, Stop) -> F) -> ! {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("рантайм tokio");
    let code = rt.block_on(async {
        match std::env::args().nth(1).as_deref() {
            Some("uninstall") => return uninstall.await,
            Some("release") => return exit::OK,
            _ => {}
        }
        // Обработчик — до старта: SIGTERM во время старта идёт в `stop`, а не убивает процесс.
        let mut term = signal(SignalKind::terminate()).expect("обработчик SIGTERM");
        let stop = async move {
            term.recv().await;
        };
        run(|k| std::env::var(k).ok(), Box::pin(stop)).await
    });
    std::process::exit(code.into())
}

/// Отказ — в журнал; код возвращается как есть.
pub fn fail(code: u8, e: impl Display) -> u8 {
    log::error(e);
    code
}

/// Старый файл сокета снимается, новый — 0600. При выходе файл не снимается: по пути может лежать
/// уже сокет следующего экземпляра.
pub fn bind(path: &Path) -> Result<UnixListener, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(err(e)),
        _ => {}
    }
    let l = UnixListener::bind(path).map_err(err)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(err)?;
    Ok(l)
}

/// Сервер сокета модуля. Слушает с самого начала: до `ready` ядро запросов не проксирует.
pub struct Server {
    down: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

pub fn serve(listener: UnixListener, app: axum::Router) -> Server {
    let (down, down_rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let shutdown = async {
            let _ = down_rx.await;
        };
        if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
            log::error(format_args!("сокет модуля: {e}"));
        }
    });
    Server { down, task }
}

impl Server {
    /// Приём закрыт сразу, до первого опроса результата; результат ждёт запросы в полёте. Файл
    /// сокета снимает ядро.
    pub fn close(self) -> impl Future<Output = ()> {
        let _ = self.down.send(());
        async {
            // Ошибка — только паника задачи сервера; её текст уже в stderr.
            let _ = self.task.await;
        }
    }
}

/// `GET /events` и ожидание `connected`; отказ — код выхода.
pub async fn connected(core: &Core) -> Result<Events, u8> {
    let mut events = core.events().await.map_err(|gone| fail(exit::CORE_GONE, gone))?;
    while !matches!(next(&mut events).await?, CoreEvent::Connected { .. }) {}
    Ok(events)
}

/// `POST /ready` — после приведения системы; отказ — код выхода.
pub async fn ready(core: &Core) -> Result<(), u8> {
    core.ready().await.map_err(|e| {
        // 409 — версия не та (78); прочее к настройкам модуля не относится (75).
        let code = match e {
            CoreError::Api { status: 409, .. } => exit::CONFIG,
            _ => exit::CORE_GONE,
        };
        fail(code, format_args!("ready: {e}"))
    })?;
    log::info("готов");
    Ok(())
}

/// Следующее событие; ядра нет — код выхода.
pub async fn next(events: &mut Events) -> Result<CoreEvent, u8> {
    events.next().await.map_err(|gone| fail(exit::CORE_GONE, gone))
}

/// Шаги §4 после сокета для модуля, которому нечего приводить и не нужны события: поток открыт,
/// чтобы узнать о конце ядра. Возвращается только с кодом отказа.
pub async fn hold(core: Core) -> Result<Infallible, u8> {
    let mut events = connected(&core).await?;
    ready(&core).await?;
    loop {
        next(&mut events).await?;
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::FakeCore;
    use awgm_devkit::TmpDir;
    use std::future::poll_fn;
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::Poll;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::sync::Notify;

    // Мутации: `drop(self.task)` вместо ожидания → остановка не ждёт ответа, красный; не слать
    // `down` → сервер не закрывается, тест висит.
    #[tokio::test]
    async fn close_waits_for_request_in_flight() {
        let d = TmpDir::new("close");
        let sock = d.join("mod.sock");
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (e, r) = (entered.clone(), release.clone());
        let app = axum::Router::new().fallback(move || async move {
            e.notify_one();
            r.notified().await;
            "дошло"
        });
        let server = serve(bind(&sock).unwrap(), app);
        let mut c = UnixStream::connect(&sock).await.unwrap();
        c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        entered.notified().await;
        let mut closed = pin!(server.close());
        poll_fn(|cx| {
            assert!(closed.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        release.notify_one();
        closed.await;
        let mut got = String::new();
        c.read_to_string(&mut got).await.unwrap();
        assert!(got.ends_with("дошло"), "{got}");
        assert!(UnixStream::connect(&sock).await.is_err());
    }

    // Мутация: не писать «готов» → красный.
    #[tokio::test]
    async fn hold_reports_ready_then_core_gone() {
        let d = TmpDir::new("hold");
        let sock = d.join("core.sock");
        let fake = FakeCore::start(&sock).await;
        fake.on("POST", "/ready", {
            let f = fake.clone();
            move |_| {
                f.refuse_events(true);
                f.drop_events();
            }
        });
        log::take_lines();
        assert_eq!(hold(Core::new(sock.clone(), "hello".parse().unwrap())).await, Err(exit::CORE_GONE));
        let lines = log::take_lines();
        assert_eq!(lines[0], "I готов");
        assert_eq!(lines.len(), 2, "{lines:?}");
    }
}
