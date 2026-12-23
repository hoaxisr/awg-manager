mod dns;
mod fetch;
mod module;
mod request;
mod unpack;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("module") => return module_cmd(&args[1..]),
        Some("request") => return request::cmd(&args[1..]),
        _ => {}
    }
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

/// `awgm-fetch module`: запрос — JSON в stdin, ход — строки в stdout, причина отказа — строка в stderr.
fn module_cmd(args: &[String]) -> ExitCode {
    use std::io::Read;
    let fail = |f: module::Fail| {
        eprintln!("{f}");
        ExitCode::from(f.code())
    };
    if !args.is_empty() {
        return fail(module::Fail::Usage("usage: awgm-fetch module < запрос.json".into()));
    }
    let mut s = Vec::new();
    // Запрос — несколько сотен байт; мегабайта с запасом.
    if let Err(e) = std::io::stdin().take(1 << 20).read_to_end(&mut s) {
        return fail(module::io_fail("stdin", e));
    }
    let req = match module::parse_request(&s) {
        Ok(r) => r,
        Err(f) => return fail(f),
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let mut out = std::io::stdout().lock();
    match rt.block_on(module::run(req, &fetch::Opts::web(), &mut out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => fail(f),
    }
}
