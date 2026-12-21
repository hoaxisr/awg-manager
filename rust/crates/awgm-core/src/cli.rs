//! CLI стенда: `awgm-core ndms get|post|save|watch` — те же куски канала NDMS, что у `serve`,
//! без HTTP и без core.json. Нужен для проверки на живом роутере (задача 12); запись идёт
//! только через `write::post_checked`, как и у фасада. `awgm-core api` — запрос к HTTP API
//! работающего `serve` (Р2: на стенде API только через loopback).

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;
use tokio::signal::unix::{SignalKind, signal};

use crate::ndms::bus::{self, BUS_SOCKET};
use crate::ndms::firmware::{self, COMPONENTS_XML};
use crate::ndms::hooks::{self, NDM_DIR, SPOOL_DIR, SPOOL_FILE};
use crate::ndms::save::{self, SaveClose};
use crate::ndms::token::SysNdmc;
use crate::ndms::transport::{self, RciConfig};
use crate::ndms::write::{WriteError, post_checked, tolerate_none};

pub(crate) const USAGE: &str = "usage: awgm-core --version
       awgm-core serve --listen <addr> [--data-dir <dir>] [--rci <addr>] [--sys-root <dir>]
       awgm-core api --listen <addr> <METHOD> <path> [json]
       awgm-core ndms get <path> [--rci <addr>] [--token]
       awgm-core ndms post <json> [--rci <addr>] [--token]
       awgm-core ndms save [--rci <addr>] [--token]
       awgm-core ndms watch";

pub(crate) const CLI_TOKEN_DESCRIPTION: &str = "awgm-core-cli";

/// Общие флаги подкоманд `ndms`.
#[derive(Debug, Default)]
pub(crate) struct Flags {
    pub rci: Option<SocketAddr>,
    pub token: bool,
}

/// Без `--token` поле `ndmc` пусто: токен не выпускается и `ndmc` не запускается — на стенде
/// это отличает «ходил без токена» от «ходил с токеном». С `--token` — как у `serve`: решает
/// `Token` по версии прошивки (≥ 5.02).
pub(crate) fn rci_config(flags: &Flags) -> RciConfig {
    let mut c = RciConfig::router();
    if let Some(addr) = flags.rci {
        c.addr = addr;
    }
    if flags.token {
        // Своё описание: выпуск CLI снимает прежние токены CLI, но не токен работающего `serve`.
        c.token_description = CLI_TOKEN_DESCRIPTION;
        c.ndmc = Some(Arc::new(SysNdmc));
        c.firmware = firmware::read(Path::new(COMPONENTS_XML));
    }
    c
}

/// Флаги и позиционные аргументы: `--rci <addr>` и `--token` в любом месте.
fn parse<'a>(args: &[&'a str]) -> Option<(Flags, Vec<&'a str>)> {
    let mut flags = Flags::default();
    let mut rest = Vec::new();
    let mut it = args.iter().copied();
    while let Some(a) = it.next() {
        match a {
            "--rci" if flags.rci.is_none() => flags.rci = Some(it.next()?.parse().ok()?),
            "--token" if !flags.token => flags.token = true,
            _ if a.starts_with("--") => return None,
            _ => rest.push(a),
        }
    }
    Some((flags, rest))
}

/// `args` — всё после `ndms`.
pub(crate) fn run(args: &[&str]) -> Result<(), String> {
    let usage = || USAGE.to_owned();
    let (cmd, args) = args.split_first().ok_or_else(usage)?;
    let (flags, pos) = parse(args).ok_or_else(usage)?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    match (*cmd, pos.as_slice()) {
        ("get", [path]) => rt.block_on(get(&flags, path)),
        ("post", [json]) => {
            // Битый аргумент — до любого запроса.
            let body: Value = serde_json::from_str(json).map_err(|e| format!("json: {e}"))?;
            rt.block_on(post(&flags, &body))
        }
        ("save", []) => rt.block_on(save(&flags)),
        // `watch` без `--rci`/`--token`: RCI он не трогает.
        ("watch", []) if !flags.token && flags.rci.is_none() => rt.block_on(watch_until_signal()),
        _ => Err(usage()),
    }
}

fn pretty(v: &Value) -> String {
    // Value сериализуется всегда: ключи — строки.
    serde_json::to_string_pretty(v).expect("Value serializes")
}

async fn get(flags: &Flags, path: &str) -> Result<(), String> {
    let rci = transport::spawn(rci_config(flags));
    let v = rci.get(path.trim_start_matches('/')).await.map_err(|e| e.to_string())?;
    println!("{}", pretty(&v));
    Ok(())
}

/// Сохранение не заказывается (Р7): запись и сохранение на стенде — отдельные шаги.
async fn post(flags: &Flags, body: &Value) -> Result<(), String> {
    let rci = transport::spawn(rci_config(flags));
    match post_checked(&rci, body, tolerate_none).await {
        Ok(v) => {
            println!("{}", pretty(&v));
            Ok(())
        }
        // Ответ печатается и при отказе: по нему видно, что NDMS всё же применил.
        Err(e) => {
            if let WriteError::Status { response, .. } = &e {
                println!("{}", pretty(response));
            }
            Err(e.to_string())
        }
    }
}

async fn save(flags: &Flags) -> Result<(), String> {
    let rci = transport::spawn(rci_config(flags));
    let saver = save::spawn(rci, bus::spawn(PathBuf::from(BUS_SOCKET)), save::read_uptime);
    let t = Instant::now();
    saver.request();
    // flush — полёт сразу, без окна склейки, и ожидание его конца.
    saver.flush().await.map_err(|e| e.to_string())?;
    // Заказ ушёл в канал раньше flush: полёт был, и причина записана до ответа flush.
    // Пусто — нарушение этого порядка: отказ, а не тихий успех.
    let close: SaveClose = saver.last_close().ok_or("сохранение: полёт закрыт без причины")?;
    println!("saved in {:.1}s, closed by {close}", t.elapsed().as_secs_f64());
    Ok(())
}

async fn watch_until_signal() -> Result<(), String> {
    let mut term = signal(SignalKind::terminate()).map_err(|e| format!("SIGTERM: {e}"))?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| format!("SIGINT: {e}"))?;
    let stop = async {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    };
    let paths = WatchPaths {
        spool_dir: PathBuf::from(SPOOL_DIR),
        ndm_dir: PathBuf::from(NDM_DIR),
        bus_socket: PathBuf::from(BUS_SOCKET),
    };
    watch(paths, |l| println!("{l}"), stop).await
}

pub(crate) struct WatchPaths {
    pub spool_dir: PathBuf,
    pub ndm_dir: PathBuf,
    pub bus_socket: PathBuf,
}

/// Порядок B13 без карты интерфейсов: читатель spool → скрипты хуков. Печатает каждый хук и
/// каждый `ConfigurationSaved`. Скрипты из `ndm_dir` не снимает — это дело установщика.
pub(crate) async fn watch(
    p: WatchPaths,
    mut emit: impl FnMut(String),
    stop: impl Future<Output = ()>,
) -> Result<(), String> {
    let (reader, mut hooks_rx) = hooks::spawn_reader(p.spool_dir.clone()).map_err(|e| format!("хуки ndm: spool: {e}"))?;
    let spool_file = p.spool_dir.join(SPOOL_FILE);
    let ndm_dir = p.ndm_dir;
    let installed = tokio::task::spawn_blocking(move || hooks::install(&ndm_dir, &spool_file))
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e)));
    if let Err(e) = installed {
        reader.stop().await;
        return Err(format!("хуки ndm: установка скриптов: {e}"));
    }
    let bus = bus::spawn(p.bus_socket);
    let mut saved = bus.subscribe();
    let mut bus_open = true;
    tokio::pin!(stop);
    let r = loop {
        tokio::select! {
            () = &mut stop => break Ok(()),
            h = hooks_rx.recv() => match h {
                Some(h) => emit(format!("hook {h:?}")),
                None => break Err("хуки ndm: читатель spool остановился".to_owned()),
            },
            e = saved.recv(), if bus_open => match e {
                Ok(e) => emit(format!("ConfigurationSaved raise_time={}", e.raise_time)),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => emit(format!("ConfigurationSaved: пропущено {n}")),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => bus_open = false,
            },
        }
    };
    reader.stop().await;
    r
}

/// `args` — всё после `api`: запрос к ядру, печать статуса и тела. Код ≠ 0 — статус ≥ 400
/// или нет соединения.
pub(crate) fn api(args: &[&str]) -> Result<(), String> {
    let ["--listen", addr, method, path, rest @ ..] = args else { return Err(USAGE.to_owned()) };
    let body = match rest {
        [] => String::new(),
        [json] => (*json).to_owned(),
        _ => return Err(USAGE.to_owned()),
    };
    let method: hyper::Method = method.parse().map_err(|_| USAGE.to_owned())?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let (status, text) = rt.block_on(request(addr, method, path, body))?;
    println!("{}", status.as_u16());
    if !text.is_empty() {
        println!("{text}");
    }
    if status.as_u16() >= 400 { Err(format!("api: {status}")) } else { Ok(()) }
}

async fn request(addr: &str, method: hyper::Method, path: &str, body: String) -> Result<(hyper::StatusCode, String), String> {
    use http_body_util::{BodyExt, Full};
    let fail = |e: &dyn std::fmt::Display| format!("api {addr}: {e}");
    let s = tokio::net::TcpStream::connect(addr).await.map_err(|e| fail(&e))?;
    let (mut send, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(s)).await.map_err(|e| fail(&e))?;
    tokio::spawn(conn);
    let req = hyper::Request::builder()
        .method(method)
        .uri(path)
        .header(hyper::header::HOST, addr)
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(Full::new(hyper::body::Bytes::from(body)))
        .map_err(|e| fail(&e))?;
    let resp = send.send_request(req).await.map_err(|e| fail(&e))?;
    let status = resp.status();
    let b = resp.into_body().collect().await.map_err(|e| fail(&e))?.to_bytes();
    Ok((status, String::from_utf8_lossy(&b).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::bus::tests::{listen, send_saved, sock_path};
    use crate::testutil::TmpDir;
    use std::time::Duration;
    use tokio::sync::{mpsc, oneshot};

    #[test]
    fn cli_token_only_with_flag() {
        assert!(rci_config(&Flags::default()).ndmc.is_none());
        assert!(rci_config(&Flags { rci: None, token: true }).ndmc.is_some());
        // I-2: у CLI своё описание токена — выпуск не снимает токен работающего `serve`.
        assert_eq!(rci_config(&Flags { rci: None, token: true }).token_description, "awgm-core-cli");
        assert_eq!(RciConfig::router().token_description, crate::ndms::token::TOKEN_DESCRIPTION);
        let addr: SocketAddr = "127.0.0.1:1".parse().unwrap();
        assert_eq!(rci_config(&Flags { rci: Some(addr), token: false }).addr, addr);
    }

    #[test]
    fn cli_parse_flags_anywhere_and_reject_unknown() {
        let (f, pos) = parse(&["show/version/", "--token", "--rci", "127.0.0.1:5"]).unwrap();
        assert!(f.token && f.rci.is_some());
        assert_eq!(pos, ["show/version/"]);
        assert!(parse(&["--nope"]).is_none());
        assert!(parse(&["--rci"]).is_none());
        assert!(parse(&["--rci", "не-адрес"]).is_none());
    }

    async fn within<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), f).await.expect("не дождались")
    }

    // I-1: `ndms watch` рядом с работающим `serve` — отказ на старте; скрипты не ставятся,
    // spool владельца не снимается, владелец читает дальше.
    #[tokio::test]
    async fn cli_watch_refused_while_spool_owned_touches_nothing() {
        let d = TmpDir::new("cli-watch-busy");
        let spool = d.join("spool");
        let (owner, mut rx) = hooks::spawn_reader(spool.clone()).unwrap();
        let paths = WatchPaths { spool_dir: spool.clone(), ndm_dir: d.join("ndm"), bus_socket: d.join("no-bus.sock") };
        let e = within(watch(paths, |_| {}, std::future::pending())).await.unwrap_err();
        assert!(e.contains("занят другим процессом awgm-core"), "{e}");
        assert!(!d.join("ndm").exists(), "скрипты поставлены");
        let mut f = std::fs::OpenOptions::new().append(true).open(spool.join(SPOOL_FILE)).unwrap();
        std::io::Write::write_all(&mut f, b"type=ifcreated&id=Owner&system_name=x&layer=&level=&address=\n").unwrap();
        assert_eq!(within(rx.recv()).await.unwrap().id, "Owner");
        owner.stop().await;
    }

    // watch на временных каталогах: реальные /opt/etc/ndm и /var/run не трогаются.
    #[tokio::test]
    async fn cli_watch_prints_hooks_and_saved_then_stops_reader() {
        let d = TmpDir::new("cli-watch");
        let (_bd, bus_sock) = sock_path();
        let (mut acc, listener) = listen(&bus_sock);
        let paths = WatchPaths { spool_dir: d.join("spool"), ndm_dir: d.join("ndm"), bus_socket: bus_sock };
        let (spool, script) = (d.join("spool"), d.join("ndm/ifcreated.d").join(hooks::SCRIPT_NAME));
        let (out_tx, mut out) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(watch(
            paths,
            move |l| {
                let _ = out_tx.send(l);
            },
            async move {
                let _ = stop_rx.await;
            },
        ));
        // Скрипт ставится после читателя (B13): появился — читатель уже в конце файла.
        within(async {
            while !script.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let mut f = std::fs::OpenOptions::new().append(true).open(spool.join(SPOOL_FILE)).unwrap();
        std::io::Write::write_all(&mut f, b"type=ifcreated&id=Wireguard0&system_name=nwg0&layer=conf&level=running&address=\n").unwrap();
        let line = within(out.recv()).await.unwrap();
        assert!(line.starts_with("hook ") && line.contains("Wireguard0") && line.contains("IfCreated"), "{line}");
        let mut conn = within(acc.recv()).await.unwrap();
        send_saved(&mut conn, "123.5").await;
        let line = within(out.recv()).await.unwrap();
        assert_eq!(line, "ConfigurationSaved raise_time=123.5");
        stop_tx.send(()).unwrap();
        within(task).await.unwrap().unwrap();
        assert!(!spool.exists(), "каталог spool не снят");
        assert!(script.exists(), "скрипты хуков не снимаются");
        listener.abort();
    }
}
