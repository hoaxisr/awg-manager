mod http;
// Хранилище подключает `serve` в P2 Task 10; до тех пор оно не используется.
#[allow(dead_code)]
mod data;
#[allow(dead_code)]
mod store;
// Канал к NDMS подключает `serve` в P2 Task 10; до тех пор он не используется.
#[allow(dead_code)]
mod ndms;
#[cfg(test)]
mod testutil;

use std::process::ExitCode;

/// Версия выпуска из файла VERSION (через build.rs или AWGM_VERSION сборщика).
pub(crate) const VERSION: &str = env!("AWGM_VERSION");

const USAGE: &str = "usage: awgm-core --version | serve --listen <addr>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match args.as_slice() {
        ["--version"] => {
            println!("{VERSION}");
            Ok(())
        }
        ["serve", "--listen", addr] => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime")
            .block_on(serve(addr)),
        _ => Err(USAGE.to_owned()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(addr: &str) -> Result<(), String> {
    let l = tokio::net::TcpListener::bind(addr).await.map_err(|e| format!("listen {addr}: {e}"))?;
    axum::serve(l, http::router()).await.map_err(|e| format!("serve {addr}: {e}"))
}
