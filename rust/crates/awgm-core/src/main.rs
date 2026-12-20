mod fetch;
mod http;

use std::process::ExitCode;

/// Версия выпуска: `AWGM_VERSION` при сборке (из файла VERSION), иначе версия крейта.
pub(crate) const VERSION: &str = match option_env!("AWGM_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

const USAGE: &str = "usage: awgm-core --version | serve --listen <addr> | fetch <url> <out>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args == ["--version"] {
        println!("{VERSION}");
        return ExitCode::SUCCESS;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let r: Result<(), String> = match args.as_slice() {
        ["serve", "--listen", addr] => rt.block_on(serve(addr)),
        ["fetch", url, out] => rt
            .block_on(fetch::fetch(url, std::path::Path::new(out)))
            .map(|n| println!("{n} bytes"))
            .map_err(|e| format!("fetch {url}: {e}")),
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
