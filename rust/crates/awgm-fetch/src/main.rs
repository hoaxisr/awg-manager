mod fetch;
mod file;
mod frame;
mod module;
mod phobos;
mod request;
mod tarball;
#[cfg(test)]
mod testkit;
mod unpack;

use std::io::Write;
use std::process::ExitCode;

use awgm_proto::fetch::exit;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("module") => module_cmd(&args[1..]),
        Some("file") => orphan_dies(|| file::cmd(&args[1..])),
        Some("request") => orphan_dies(|| request::cmd(&args[1..])),
        Some("phobos-package") => orphan_dies(|| phobos::cmd(&args[1..])),
        // Аргументов не повторяем: в них могла оказаться ссылка с ключом.
        _ => {
            complain("usage: awgm-fetch module|file|request|phobos-package < запрос.json");
            ExitCode::from(exit::USAGE)
        }
    }
}

/// Причина — строкой в stderr. Не `eprintln!`: он паникует, когда читать уже некому, и код отказа терялся бы.
fn complain(line: impl std::fmt::Display) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Запускает модуль: он умер — процессу незачем жить (B21). Сигнал привязан к потоку, запустившему
/// процесс. `module` запускает ядро, оно ставит то же до `exec`.
fn orphan_dies(cmd: impl FnOnce() -> ExitCode) -> ExitCode {
    // SAFETY: системные вызовы без указателей.
    let (parent, set, now) = unsafe { (libc::getppid(), libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong), libc::getppid()) };
    // Запустивший умер раньше `prctl`: сигнала уже не будет.
    let why = match set {
        0 if parent != 1 && now == parent => return cmd(),
        0 => "запустивший процесс уже завершился".to_owned(),
        _ => format!("PR_SET_PDEATHSIG: {}", std::io::Error::last_os_error()),
    };
    complain(why);
    ExitCode::FAILURE
}

/// `awgm-fetch module`: запрос — JSON в stdin, ход — строки в stdout, причина отказа — строка в stderr.
fn module_cmd(args: &[String]) -> ExitCode {
    use std::io::Read;
    let fail = |f: module::Fail| {
        complain(&f);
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
    match rt.block_on(module::run(req, &request::RunConfig::web(), &mut out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => fail(f),
    }
}
