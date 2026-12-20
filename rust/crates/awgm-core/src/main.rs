mod cli;
mod data;
mod http;
mod log;
mod ndms;
mod store;
mod sys;
#[cfg(test)]
mod testutil;
mod tunnel;

use std::future::IntoFuture;
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use cli::USAGE;
use data::{CORE_SCHEMA, CoreData};
use ndms::facade::{self, NdmsConfig};
use ndms::firmware::{self, COMPONENTS_XML};
use ndms::token::SysNdmc;
use ndms::transport::RciConfig;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

/// Версия выпуска из файла VERSION (через build.rs или AWGM_VERSION сборщика).
pub(crate) const VERSION: &str = env!("AWGM_VERSION");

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
            Some(a) => {
                let r = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("tokio runtime")
                    .block_on(serve(a));
                // Отказ serve — строка журнала ядра с уровнем; usage и вывод CLI — без него.
                if let Err(e) = r {
                    log::error(e);
                    return ExitCode::FAILURE;
                }
                Ok(())
            }
            None => Err(USAGE.to_owned()),
        },
        ["ndms", rest @ ..] => cli::run(rest),
        _ => Err(USAGE.to_owned()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Текст usage и отказы CLI стенда — как есть, без уровня журнала.
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Срок дренажа HTTP после сигнала: долгое соединение (будущий SSE) не должно съесть время
/// сохранения. Остановка целиком: HTTP_DRAIN_BOUND 10 с + SHUTDOWN_FLUSH_BOUND 60 с = 70 с <
/// STOP_WAIT 90 с init-скрипта (Go 2.x, entware/files/etc/init.d/S99awg-manager), после
/// которого SIGKILL: сохранение успевает закончиться или упасть по своей границе. Сигнал во
/// время старта канала (первый список ждёт до 45 + 30 с) старт бросает сразу — время старта
/// в эту сумму не входит.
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

/// Без каталога первое сохранение core.json упало бы уже после старта. Созданным нами
/// каталогам 0700 ставится явно: `mode` у `DirBuilder` режется umask. Существующий не
/// трогается — его делит Go 2.x.
fn create_data_dir(dir: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("каталог данных {}: {e}", dir.display());
    let missing: Vec<&Path> =
        dir.ancestors().take_while(|p| !p.as_os_str().is_empty() && std::fs::symlink_metadata(p).is_err()).collect();
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(err)?;
    for p in missing {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).map_err(err)?;
    }
    Ok(())
}

async fn serve(a: ServeArgs<'_>) -> Result<(), String> {
    let rci_addr = a.rci.map(|v| v.parse::<SocketAddr>().map_err(|e| format!("--rci {v}: {e}"))).transpose()?;
    // Чтение core.json и components.xml — блокирующее, но до того, как рантайм занят
    // работой: задач ещё нет, ждать некому.
    // Битый или чужой файл — отказ старта до NDMS, файл не трогаем (ADR-0011).
    let _store = store::load::<CoreData>(a.data_dir.join(CORE_FILE), CORE_SCHEMA).map_err(|e| e.to_string())?;
    create_data_dir(&a.data_dir)?;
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
    let stop = async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    };
    serve_with(l, NdmsConfig { rci, ..NdmsConfig::router() }, stop).await
}

/// Канал NDMS и HTTP до `stop` или до конца читателя хуков. Порядок: старт канала (`stop` во
/// время старта бросает его: Drop читателя снимает spool) → HTTP → дренаж с границей →
/// сохранение несохранённого и снятие spool. Конец читателя — та же остановка, но код ≠ 0:
/// без хуков карта молча устаревает (Р6).
pub(crate) async fn serve_with(
    l: tokio::net::TcpListener,
    cfg: NdmsConfig,
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    let addr = l.local_addr().map_err(|e| format!("listen: {e}"))?;
    let mut stop = Box::pin(stop);
    // Приёмник хуков брошен: потребителя в serve ещё нет (P4) — насос ведёт карту, наружу ничего.
    let (running, _) = tokio::select! {
        r = facade::start(cfg) => r.map_err(|e| e.to_string())?,
        () = &mut stop => {
            log::info("остановка во время старта канала NDMS: старт брошен");
            return Ok(());
        }
    };
    let reader_end = running.reader_end();
    let (fired_tx, fired) = oneshot::channel();
    let (died_tx, mut died) = oneshot::channel();
    let server = axum::serve(l, http::router()).with_graceful_shutdown(async move {
        tokio::select! {
            () = stop => {}
            () = reader_end => {
                log::error("хуки ndm: читатель spool остановился — остановка ядра");
                let _ = died_tx.send(());
            }
        }
        let _ = fired_tx.send(());
    });
    let served = match bounded_after(server.into_future(), fired, HTTP_DRAIN_BOUND).await {
        Some(r) => r.map_err(|e| format!("serve {addr}: {e}")),
        None => {
            log::warn(format_args!("остановка: HTTP-соединения не закрылись за {HTTP_DRAIN_BOUND:?} — сохранение их не ждёт"));
            Ok(())
        }
    };
    // Причину (граница или отказ полёта) уже напечатали фасад и координатор сохранения —
    // здесь только итог для кода выхода, без повтора текста.
    let saved = running
        .shutdown()
        .await
        .map_err(|_| "остановка: конфигурация NDMS могла не попасть во флеш (причина — выше)".to_owned());
    let hooks = match died.try_recv() {
        Ok(()) => Err("остановка: читатель spool хуков ndm остановился (причина — выше)".to_owned()),
        Err(_) => Ok(()),
    };
    served.and(saved).and(hooks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    // storage B1 (Go AtomicWrite…Parent…): каталог данных и недостающие родители — 0700.
    #[test]
    fn data_dir_created_0700() {
        use std::os::unix::fs::PermissionsExt;
        let t = crate::testutil::TmpDir::new("datadir");
        let d = t.join("a/b");
        create_data_dir(&d).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        for p in [t.join("a"), d.clone()] {
            assert_eq!(mode(&p), 0o700, "{p:?}");
        }
        create_data_dir(&d).unwrap();
        // Существующий каталог (2.x делит его с ядром) и родитель над созданным не трогаются.
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&*t, std::fs::Permissions::from_mode(0o751)).unwrap();
        create_data_dir(&d).unwrap();
        create_data_dir(&t.join("c")).unwrap();
        assert_eq!(mode(&d), 0o755);
        assert_eq!(mode(&t), 0o751);
        assert_eq!(mode(&t.join("c")), 0o700);
    }

    // На месте родителя файл — отказ старта с путём, а не паника или молчание.
    #[test]
    fn data_dir_parent_is_file_errors_with_path() {
        let t = crate::testutil::TmpDir::new("datadir-file");
        std::fs::write(t.join("f"), b"").unwrap();
        let d = t.join("f/data");
        let e = create_data_dir(&d).unwrap_err();
        assert!(e.contains(&d.display().to_string()), "{e}");
    }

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
