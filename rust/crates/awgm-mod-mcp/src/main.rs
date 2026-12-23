//! Модуль `mcp` (BEHAVIOR.md): старт и остановка по MODULES.md §4. API настроек и ключей — в
//! `api.rs`; транспорта MCP ещё нет.

mod api;
mod log;

use std::fmt::Display;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use awgm_mod_mcp::data::{self, Data};
use awgm_mod_mcp::keys::LastUsed;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use tokio::net::UnixListener;

const NAME: &str = "mcp";

fn main() {
    // B42: вне своих каталогов модуль ничего не меняет — снимать нечего.
    if std::env::args().nth(1).as_deref() == Some("uninstall") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("рантайм tokio");
    let code = rt.block_on(async {
        // Обработчик — до старта: SIGTERM во время старта идёт в `stop`, а не убивает процесс.
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("обработчик SIGTERM");
        let stop = async move {
            term.recv().await;
        };
        run(|k| std::env::var(k).ok(), stop, Arc::default()).await
    });
    std::process::exit(code.into());
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
/// Сокет слушается с самого начала: до `ready` ядро к модулю запросов не проксирует (§4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>, used: Arc<LastUsed>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let store = match awgm_store::load::<Data>(env.data_file.clone(), data::SCHEMA, |w| log::warn(w)) {
        Ok(s) => s,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let listener = match bind(&env.module_sock) {
        Ok(l) => l,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let app = api::router(api::St { store, core: core.clone(), used });
    let (down, down_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let shutdown = async {
            let _ = down_rx.await;
        };
        if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
            log::error(format_args!("сокет модуля: {e}"));
        }
    });
    let code = tokio::select! {
        () = stop => exit::OK,
        c = lifecycle(&core) => c,
    };
    // B45: новых соединений нет, запросы в полёте дорабатывают. Файл сокета снимает ядро.
    let _ = down.send(());
    // Ошибка — только паника задачи сервера; её текст уже в stderr.
    let _ = server.await;
    code
}

fn fail(code: u8, e: impl Display) -> u8 {
    log::error(e);
    code
}

/// Шаги §4 после сокета; возвращается только с кодом отказа. Приводить в системе нечего, сами
/// события модулю пока не нужны: поток открыт, чтобы узнать о конце ядра.
async fn lifecycle(core: &Core) -> u8 {
    let mut events = match core.events().await {
        Ok(ev) => ev,
        Err(gone) => return fail(exit::CORE_GONE, gone),
    };
    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. }) => break,
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
    if let Err(e) = core.ready().await {
        // B41: 409 — версия не та (78); прочее к настройкам модуля не относится (75).
        let code = match e {
            CoreError::Api { status: 409, .. } => exit::CONFIG,
            _ => exit::CORE_GONE,
        };
        return fail(code, format_args!("ready: {e}"));
    }
    log::info("готов");
    loop {
        if let Err(gone) = events.next().await {
            return fail(exit::CORE_GONE, gone);
        }
    }
}

/// Старый файл сокета снимается, новый — 0600. При выходе файл не снимается: по пути может лежать
/// уже сокет следующего экземпляра.
fn bind(path: &Path) -> Result<UnixListener, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(err(e)),
        _ => {}
    }
    let l = UnixListener::bind(path).map_err(err)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(err)?;
    Ok(l)
}

#[cfg(test)]
mod tests;
