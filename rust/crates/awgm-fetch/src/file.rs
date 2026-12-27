//! `awgm-fetch file`: скачать по HTTPS в файл, сверить и положить на место целым (MODULES.md §8).
//!
//! Пишется временный файл рядом с `out`. Задан `sha256` — он переживает обрыв, и следующая попытка
//! продолжает с его конца; сумма считается по всему файлу, поэтому чужое продолжение не пройдёт.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use awgm_proto::fetch::{FileRequest, HttpRequest, MAX_REDIRECTS, Progress, is_sha256};
use hyper::header::{CONTENT_LENGTH, CONTENT_RANGE, HeaderName, IF_RANGE, RANGE};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::Instant;

use crate::fetch::{self, CONNECT_TIMEOUT, FetchError, Got, IDLE_TIMEOUT, Sum};
use crate::module::{self, Fail, Pace, io_fail};
use crate::request::{self, RequestError, RunConfig, ValidatedRequest};

/// Проверенный запрос.
pub(crate) struct Job {
    http: ValidatedRequest,
    idle: Duration,
    out: PathBuf,
    /// Временный файл: `<out>.part`, с `sha256` — `<out>.<первые 16 знаков>.part`.
    part: PathBuf,
    max: u64,
    sha256: Option<String>,
    size: Option<u64>,
}

/// Отказ загрузки. `cut` — обрыв: скачанное годно для продолжения.
struct Stop {
    why: Fail,
    cut: bool,
}

fn cut(why: Fail) -> Stop {
    Stop { why, cut: true }
}

fn spoiled(why: Fail) -> Stop {
    Stop { why, cut: false }
}

/// `host` — узел, давший отказ; пуст, если до него не дошло.
fn fail(host: &str, e: RequestError) -> Fail {
    let at = |m: String| if host.is_empty() { m } else { format!("{host}: {m}") };
    match e {
        RequestError::Usage(m) => Fail::Usage(m),
        RequestError::Network(m) => Fail::Download(at(m)),
        RequestError::Cert(m) => Fail::Cert(at(m)),
        RequestError::Io(m) => Fail::Other(m),
    }
}

pub(crate) fn cmd(args: &[String]) -> ExitCode {
    match start(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            crate::complain(request::sanitize_line(&e.to_string()));
            ExitCode::from(e.code())
        }
    }
}

fn start(args: &[String]) -> Result<(), Fail> {
    if !args.is_empty() {
        return Err(Fail::Usage("usage: awgm-fetch file < запрос.json".into()));
    }
    let mut input = Vec::new();
    std::io::stdin().lock().take(request::MAX_STDIN + 1).read_to_end(&mut input).map_err(|e| io_fail("stdin", e))?;
    if input.len() as u64 > request::MAX_STDIN {
        return Err(Fail::Usage("запрос больше предела".into()));
    }
    let job = parse(&input)?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| io_fail("runtime", e))?;
    let r = rt.block_on(async {
        let mut term = signal(SignalKind::terminate()).map_err(|e| io_fail("SIGTERM", e))?;
        let stop = async {
            term.recv().await;
        };
        run(&job, &RunConfig::web(), &mut std::io::stdout().lock(), stop).await
    });
    // Drop рантайма ждал бы getaddrinfo дольше срока соединения.
    rt.shutdown_background();
    r
}

pub(crate) fn parse(input: &[u8]) -> Result<Job, Fail> {
    let usage = |m: &str| Err(Fail::Usage(m.to_owned()));
    let line = request::extract_single_line(input).map_err(|e| fail("", e))?;
    let r: FileRequest = serde_json::from_slice(line).map_err(|e| fail("", request::json_error(&e)))?;
    // Адрес, заголовки, интерфейс и DNS — по правилам `request`.
    let http = request::validate_request(HttpRequest {
        method: "GET".to_owned(),
        url: r.url,
        headers: r.headers,
        body: String::new(),
        max: None,
        timeout_sec: Some(CONNECT_TIMEOUT.as_secs()),
        redirects: Some(MAX_REDIRECTS),
        interface: r.interface,
        dns: r.dns,
    })
    .map_err(|e| fail("", e))?;
    // Часть файла просит только докачка: иначе кусок лёг бы на место целого.
    if http.headers.iter().any(|(n, _): &(HeaderName, _)| n == RANGE || n == IF_RANGE) {
        return usage("заголовок не разрешён");
    }
    if r.max == 0 {
        return usage("неверный предел max");
    }
    if r.size.is_some_and(|s| s > r.max) {
        return usage("size больше max");
    }
    if r.sha256.as_deref().is_some_and(|h| !is_sha256(h)) {
        return usage("неверный sha256");
    }
    let Some(name) = r.out.file_name() else { return usage("неверный out") };
    let mut tmp = name.to_owned();
    if let Some(h) = &r.sha256 {
        tmp.push(".");
        tmp.push(&h[..16]);
    }
    tmp.push(".part");
    let dir = fetch::dir_of(&r.out);
    Ok(Job { http, idle: IDLE_TIMEOUT, out: dir.join(name), part: dir.join(tmp), max: r.max, sha256: r.sha256, size: r.size })
}

/// Имя временного файла для `out`: `<out>.part` или `<out>.<16 знаков sha256>.part`.
fn is_part(out: &OsStr, name: &OsStr) -> bool {
    let Some(mid) = name.as_bytes().strip_prefix(out.as_bytes()).and_then(|r| r.strip_suffix(b".part")) else { return false };
    mid.is_empty() || mid.len() == 17 && mid[0] == b'.' && mid[1..].iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// До сети: `out` годен, временных файлов прежних попыток нет — кроме того, что продолжаем.
fn sweep(job: &Job) -> Result<(), Fail> {
    // `rename` поставил бы файл вместо ссылки, а цель ссылки осталась бы прежней.
    match std::fs::symlink_metadata(&job.out) {
        Ok(m) if !m.is_file() => return Err(Fail::Usage("out — не обычный файл".into())),
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(io_fail("out", e)),
        _ => {}
    }
    let name = job.out.file_name().unwrap_or_default();
    for e in std::fs::read_dir(fetch::dir_of(&job.out)).map_err(|e| io_fail("каталог out", e))? {
        let p = e.map_err(|e| io_fail("каталог out", e))?.path();
        let keep = job.sha256.is_some() && p == job.part;
        if !keep && is_part(name, p.file_name().unwrap_or_default()) {
            std::fs::remove_file(&p).map_err(|e| io_fail("прежний временный файл", e))?;
        }
    }
    Ok(())
}

/// `stop` — SIGTERM: соединение закрывается, временный файл — как при обрыве.
pub(crate) async fn run(job: &Job, cfg: &RunConfig, out: &mut dyn Write, stop: impl Future<Output = ()>) -> Result<(), Fail> {
    sweep(job)?;
    let mut pace = Pace::new();
    let r = tokio::select! {
        biased;
        () = stop => Err(cut(Fail::Download("прервано".into()))),
        r = download(job, cfg, out, &mut pace) => r,
    };
    // Дальше не прервать: файл либо встал на место, либо нет.
    let r = match r {
        Ok(got) => settle(job, got, &pace, out).await,
        Err(s) => Err(s),
    };
    r.map_err(|s| {
        // Нет места — освободить его, чем бы ни кончилось.
        if !s.cut || job.sha256.is_none() || matches!(s.why, Fail::NoSpace(_)) {
            let _ = std::fs::remove_file(&job.part);
        }
        s.why
    })
}

/// Скачанное целиком негодно, только если не сошлась сверка: закрытый stdout и отказ `rename` — причины
/// не в файле, следующая попытка обойдётся без загрузки.
async fn settle(job: &Job, got: Got, pace: &Pace, out: &mut dyn Write) -> Result<(), Stop> {
    module::verify(job.sha256.as_deref(), job.size, &got, pace, out).map_err(|why| Stop { cut: !matches!(why, Fail::Hash(_)), why })?;
    tokio::fs::rename(&job.part, &job.out).await.map_err(|e| cut(io_fail("out", e)))?;
    // `out` уже новый: отказ после этого означал бы, что остался прежний.
    if let Err(e) = fetch::sync_dir(&job.out).await {
        crate::complain(format_args!("файл на месте, fsync каталога: {e}"));
    }
    let _ = module::emit(out, &Progress::Saved { sha256: got.sha256, size: got.bytes });
    Ok(())
}

/// Недокачанное прошлой попытки: файл открыт на дописывание, `Sum` — то, что в нём есть.
async fn kept(job: &Job) -> Result<Option<(File, Sum)>, Stop> {
    let io = |e| spoiled(io_fail("временный файл", e));
    let f = match OpenOptions::new().read(true).append(true).custom_flags(libc::O_NOFOLLOW).open(&job.part) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        f => f.map_err(io)?,
    };
    let len = f.metadata().map_err(io)?.len();
    if len > job.limit() {
        return Err(spoiled(Fail::Download("недокачанный файл больше ожидаемого, удалён".into())));
    }
    let mut f = File::from_std(f);
    let sum = module::sum_file(&mut f, len).await.map_err(io)?;
    Ok(Some((f, sum)))
}

/// Имеющееся — загрузка целиком: до диска, а сверка и переименование — в `settle`.
async fn whole(f: &File, sum: Sum) -> Result<Got, Stop> {
    f.sync_all().await.map_err(|e| spoiled(io_fail("временный файл", e)))?;
    Ok(sum.got())
}

/// `Content-Range` продолжения с байта `from` до конца файла; возврат — размер файла.
fn rest_of(v: &str, from: u64) -> Option<u64> {
    let (unit, v) = v.split_once(' ')?;
    let (range, total) = v.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let end = last.parse::<u64>().ok()?.checked_add(1)?;
    let ok = unit.eq_ignore_ascii_case("bytes") && first.parse() == Ok(from) && end > from && (total == "*" || total.parse() == Ok(end));
    ok.then_some(end)
}

impl Job {
    fn limit(&self) -> u64 {
        self.size.unwrap_or(self.max)
    }
}

async fn download(job: &Job, cfg: &RunConfig, out: &mut dyn Write, pace: &mut Pace) -> Result<Got, Stop> {
    let mut left = if job.sha256.is_some() { kept(job).await? } else { None };
    // Прошлая попытка не дошла до переименования: спрашивать сервер не о чем.
    if let Some((f, sum)) = left.take_if(|(_, s)| job.size == Some(s.bytes)) {
        return whole(&f, sum).await;
    }
    let from = left.as_ref().map_or(0, |(_, s)| s.bytes);
    let mut host = String::new();
    let deadline = || Instant::now() + job.http.timeout;
    let resp = request::open(&job.http, (from > 0).then_some(from), cfg, deadline, &mut host).await.map_err(|e| cut(fail(&host, e)))?;
    let refuse = |m: &str| Fail::Download(format!("{host}: {m}"));
    let header = |n: HeaderName| resp.headers().get(n).and_then(|v| v.to_str().ok());
    let status = resp.status();
    if from > 0 && status.as_u16() == 416 {
        // Дальше байт нет: имеющееся — либо весь файл, либо не тот.
        if let Some((f, sum)) = left {
            let got = whole(&f, sum).await?;
            if job.sha256.as_ref() == Some(&got.sha256) {
                return Ok(got);
            }
        }
        return Err(spoiled(refuse("http 416 на докачку")));
    }
    let resumed = from > 0 && status.as_u16() == 206;
    let total = if resumed {
        match header(CONTENT_RANGE).and_then(|v| rest_of(v, from)) {
            Some(n) => Some(n),
            // Оставить файл — следующая попытка получит то же.
            None => return Err(spoiled(refuse("неверный Content-Range"))),
        }
    } else if !status.is_success() || status.as_u16() == 206 {
        return Err(cut(refuse(&format!("http {}", status.as_u16()))));
    } else {
        header(CONTENT_LENGTH).and_then(|v| v.parse().ok())
    };
    // До записи: заведомо не тот файл на диск не идёт.
    if let Some(n) = total {
        if let Some(want) = job.size.filter(|s| *s != n) {
            return Err(spoiled(Fail::Hash(format!("{host}: размер {n} вместо {want}"))));
        }
        if n > job.max {
            return Err(spoiled(refuse(&format!("размер {n} больше предела {}", job.max))));
        }
    }
    let io = |e| spoiled(io_fail("временный файл", e));
    let (mut file, sum) = match left {
        Some(l) if resumed => l,
        // Сервер отдал файл целиком: с нуля в тот же файл.
        Some((f, _)) => {
            f.set_len(0).await.map_err(io)?;
            (f, Sum::default())
        }
        None => {
            let f = OpenOptions::new().write(true).create_new(true).open(&job.part).map_err(io)?;
            (File::from_std(f), Sum::default())
        }
    };
    #[cfg(test)]
    if cfg.test_no_space {
        file = File::options().write(true).open("/dev/full").await.map_err(io)?;
    }
    let total = total.or(job.size).unwrap_or(0);
    let mut on = |done, total| pace.step(done, total).map_or(Ok(()), |(done, total)| module::emit_io(out, &Progress::Download { done, total }));
    let r = fetch::write_body(resp.into_body(), &mut file, job.idle, job.limit(), total, sum, &mut on).await;
    let mut e = match r {
        Ok(got) => return Ok(got),
        Err(e) => e,
    };
    // Пришедшее до обрыва — в файл: запись у tokio идёт в фоне, и её отказ виден только здесь.
    if let Err(f) = file.flush().await {
        e = FetchError::Fs(f);
    }
    Err(match e {
        FetchError::Fs(e) => io(e),
        FetchError::Sink(e) => cut(io_fail("stdout", e)),
        FetchError::TooLarge if job.size.is_some() => spoiled(Fail::Hash(format!("{host}: тело больше заявленного размера"))),
        FetchError::TooLarge => spoiled(refuse(&format!("тело больше предела {}", job.max))),
        FetchError::Timeout => cut(refuse("таймаут")),
        _ => cut(refuse("обрыв тела ответа")),
    })
}

#[cfg(test)]
mod tests;
