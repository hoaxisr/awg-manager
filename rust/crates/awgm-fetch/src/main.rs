mod fetch;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [url, out] = args.as_slice() else {
        eprintln!("usage: awgm-fetch <https-url> <out>");
        return ExitCode::from(2);
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    match rt.block_on(fetch::fetch(url, std::path::Path::new(out))) {
        Ok(n) => {
            println!("{n} bytes");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("fetch {url}: {e}");
            ExitCode::FAILURE
        }
    }
}
