mod data;
mod http;
mod ndms;
mod store;
#[cfg(test)]
mod testutil;

use std::future::IntoFuture;
use std::net::SocketAddr;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use data::{CORE_SCHEMA, CoreData};
use ndms::facade::{self, NdmsConfig};
use ndms::firmware::{self, COMPONENTS_XML};
use ndms::token::SysNdmc;
use ndms::transport::RciConfig;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

/// Версия выпуска из файла VERSION (через build.rs или AWGM_VERSION сборщика).
pub(crate) const VERSION: &str = env!("AWGM_VERSION");

const USAGE: &str = "usage: awgm-core --version | serve --listen <addr> [--data-dir <dir>] [--rci <addr>]";

/// Каталог данных по умолчанию — общий с Go 2.x (global-constraints): на стенде — `--data-dir`.
const DATA_DIR: &str = "/opt/etc/awg-manager";
const CORE_FILE: &str = "core.json";

struct ServeArgs<'a> {
    listen: &'a str,
    data_dir: PathBuf,
    rci: Option<&'a str>,
}

/// Флаги `serve` парами, каждый не больше раза; `--listen` обязателен.
fn parse_serve<'a>(args: &[&'a str]) -> Option<ServeArgs<'a>> {
    let (mut listen, mut data_dir, mut rci) = (None, None, None);
    let mut it = args.iter();
    while let Some(&flag) = it.next() {
        let v = *it.next()?;
        match flag {
            "--listen" if listen.is_none() => listen = Some(v),
            "--data-dir" if data_dir.is_none() => data_dir = Some(PathBuf::from(v)),
            "--rci" if rci.is_none() => rci = Some(v),
            _ => return None,
        }
    }
    Some(ServeArgs { listen: listen?, data_dir: data_dir.unwrap_or_else(|| PathBuf::from(DATA_DIR)), rci })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match args.as_slice() {
        ["--version"] => {
            println!("{VERSION}");
            Ok(())
        }
        ["serve", rest @ ..] => match parse_serve(rest) {
            Some(a) => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime")
                .block_on(serve(a)),
            None => Err(USAGE.to_owned()),
        },
        _ => Err(USAGE.to_owned()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // stderr — журнал ядра (пока нет своего): init-скрипт направляет его в файл/syslog.
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Срок дренажа HTTP после сигнала: долгое соединение (будущий SSE) не должно съесть время
/// сохранения. Остановка целиком: HTTP_DRAIN_BOUND 10 с + SHUTDOWN_FLUSH_BOUND 60 с = 70 с <
/// STOP_WAIT 90 с init-скрипта (Go 2.x, entware/files/etc/init.d/S99awg-manager), после
/// которого SIGKILL: сохранение успевает закончиться или упасть по своей границе.
const HTTP_DRAIN_BOUND: Duration = Duration::from_secs(10);

/// `fut` до конца, но после `fired` — не дольше `bound`; `None` — граница вышла.
async fn bounded_after<F: Future>(fut: F, fired: oneshot::Receiver<()>, bound: Duration) -> Option<F::Output> {
    tokio::pin!(fut);
    tokio::select! {
        r = &mut fut => return Some(r),
        // Отправитель брошен без сигнала — только вместе с концом `fut`: ниже он сразу готов.
        _ = fired => {}
    }
    tokio::time::timeout(bound, fut).await.ok()
}

async fn serve(a: ServeArgs<'_>) -> Result<(), String> {
    let rci_addr = a.rci.map(|v| v.parse::<SocketAddr>().map_err(|e| format!("--rci {v}: {e}"))).transpose()?;
    // Чтение core.json и components.xml — блокирующее, но до того, как рантайм занят
    // работой: задач ещё нет, ждать некому.
    // Битый или чужой файл — отказ старта до NDMS, файл не трогаем (ADR-0011).
    let _store = store::load::<CoreData>(a.data_dir.join(CORE_FILE), CORE_SCHEMA).map_err(|e| e.to_string())?;
    // Без каталога первое сохранение core.json упало бы уже после старта.
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&a.data_dir)
        .map_err(|e| format!("каталог данных {}: {e}", a.data_dir.display()))?;
    // Токен — только ядру и только на ≥ 5.02 (Р1, решает Token по версии).
    let mut rci = RciConfig {
        firmware: firmware::read(Path::new(COMPONENTS_XML)),
        ndmc: Some(Arc::new(SysNdmc)),
        ..RciConfig::router()
    };
    if let Some(addr) = rci_addr {
        rci.addr = addr;
    }
    // Обработчики — до старта канала: сигнал во время старта не убивает процесс мимо shutdown.
    let mut term = signal(SignalKind::terminate()).map_err(|e| format!("SIGTERM: {e}"))?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| format!("SIGINT: {e}"))?;
    // Порт — до канала: занятый порт не должен ставить скрипты хуков и трогать NDMS.
    let l = tokio::net::TcpListener::bind(a.listen).await.map_err(|e| format!("listen {}: {e}", a.listen))?;
    let running = facade::start(NdmsConfig { rci, ..NdmsConfig::router() }).await.map_err(|e| e.to_string())?;
    let (fired_tx, fired) = oneshot::channel();
    let server = axum::serve(l, http::router()).with_graceful_shutdown(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        let _ = fired_tx.send(());
    });
    let served = match bounded_after(server.into_future(), fired, HTTP_DRAIN_BOUND).await {
        Some(r) => r.map_err(|e| format!("serve {}: {e}", a.listen)),
        None => {
            eprintln!("остановка: HTTP-соединения не закрылись за {HTTP_DRAIN_BOUND:?} — сохранение их не ждёт");
            Ok(())
        }
    };
    // Причину (граница или отказ полёта) уже напечатали фасад и координатор сохранения —
    // здесь только итог для кода выхода, без повтора текста.
    let saved = running
        .shutdown()
        .await
        .map_err(|_| "остановка: конфигурация NDMS могла не попасть во флеш (причина — выше)".to_owned());
    served.and(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    // Мутация: без границы после сигнала → внешний timeout, красный.
    #[tokio::test(start_paused = true)]
    async fn serve_drain_bounded_after_signal() {
        let (tx, fired) = oneshot::channel();
        tx.send(()).unwrap();
        let t = Instant::now();
        let r = tokio::time::timeout(HTTP_DRAIN_BOUND * 2, bounded_after(std::future::pending::<()>(), fired, HTTP_DRAIN_BOUND))
            .await
            .expect("дренаж без границы");
        assert_eq!(r, None);
        assert_eq!(t.elapsed(), HTTP_DRAIN_BOUND);
    }

    // Без сигнала граница не действует: сервер работает сколько угодно.
    #[tokio::test(start_paused = true)]
    async fn serve_no_bound_before_signal() {
        let (_tx, fired) = oneshot::channel::<()>();
        let long = HTTP_DRAIN_BOUND * 10;
        let r = bounded_after(tokio::time::sleep(long), fired, HTTP_DRAIN_BOUND).await;
        assert_eq!(r, Some(()));
    }

    // Дренаж, закончившийся до границы, отдаёт итог сервера.
    #[tokio::test(start_paused = true)]
    async fn serve_drain_finishing_in_time_returns_result() {
        let (tx, fired) = oneshot::channel();
        tx.send(()).unwrap();
        let r = bounded_after(async { tokio::time::sleep(HTTP_DRAIN_BOUND / 2).await; 7 }, fired, HTTP_DRAIN_BOUND).await;
        assert_eq!(r, Some(7));
    }
}
