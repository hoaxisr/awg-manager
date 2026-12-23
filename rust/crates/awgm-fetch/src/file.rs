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
            eprintln!("{}", request::sanitize_line(&e.to_string()));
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
        // Не `eprintln!`: он паникует, когда stderr закрыт.
        let _ = writeln!(std::io::stderr(), "файл на месте, fsync каталога: {e}");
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
mod tests {
    use super::*;
    use crate::fetch::tests::{Act, Pki, Tmp, Validity, ok, pki, serve_once, serve_seq};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use tokio::sync::oneshot;

    /// Каталог с прежним `out`.
    struct Dir(Tmp);

    impl Dir {
        fn new(name: &str) -> Dir {
            let t = Tmp::new(&format!("file-{name}"));
            std::fs::create_dir(&t.0).unwrap();
            std::fs::write(t.0.join("a.bin"), "old").unwrap();
            Dir(t)
        }

        fn at(&self, f: &str) -> PathBuf {
            self.0.0.join(f)
        }

        fn read(&self, f: &str) -> Vec<u8> {
            std::fs::read(self.at(f)).unwrap()
        }

        /// Всё, что в каталоге.
        fn ls(&self) -> Vec<String> {
            let mut l: Vec<String> = std::fs::read_dir(&self.0.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            l.sort();
            l
        }

        /// Прежний `out` цел, рядом ничего нет.
        fn untouched(&self) -> bool {
            self.ls() == ["a.bin"] && self.read("a.bin") == b"old"
        }

        /// Запрос на `localhost:port` в `a.bin`; `more` — поверх.
        fn job(&self, port: u16, more: Value) -> Job {
            let mut v = json!({"url": format!("https://localhost:{port}/p/f?key=SECRET"), "out": self.at("a.bin"), "max": 1 << 20});
            v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            parse(v.to_string().as_bytes()).unwrap()
        }
    }

    fn body(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn sha(b: &[u8]) -> String {
        Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
    }

    fn part(b: &[u8]) -> String {
        format!("a.bin.{}.part", &sha(b)[..16])
    }

    fn reply(status: &str, headers: &str, b: &[u8]) -> Act {
        Act::Respond(format!("HTTP/1.1 {status}\r\n{headers}\r\n"), b.to_vec())
    }

    /// Ответ, оборванный на `n` байт.
    fn torn(b: &[u8], n: usize) -> Act {
        reply("200 OK", &format!("Content-Length: {}\r\n", b.len()), &b[..n])
    }

    async fn go(job: &Job, p: &Pki) -> (Result<(), Fail>, Vec<Progress>) {
        let mut out = Vec::new();
        let r = run(job, &RunConfig::new(p.roots.clone()), &mut out, std::future::pending()).await;
        (r, String::from_utf8(out).unwrap().lines().map(|l| l.parse().unwrap()).collect())
    }

    async fn refused(job: &Job, p: &Pki) -> (u8, String) {
        let e = go(job, p).await.0.unwrap_err();
        (e.code(), e.to_string())
    }

    fn range_of(req: &str) -> Option<String> {
        req.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: ").map(str::to_owned))
    }

    // B3, B5, B11, B18. Мутации: не вызывать `rename`; терять заголовки запроса → красный.
    #[tokio::test]
    async fn file_saved_with_steps_and_headers() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("ok"), body(3000));
        let (port, rx) = serve_once(p.server.clone(), ok(&b)).await;
        let job = d.job(port, json!({"sha256": sha(&b), "size": 3000, "headers": {"X-Token": "t1"}}));
        let (r, steps) = go(&job, &p).await;
        r.unwrap();
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b.clone()));
        let tail = [Progress::Download { done: 3000, total: 3000 }, Progress::Verify, Progress::Saved { sha256: sha(&b), size: 3000 }];
        assert!(steps.ends_with(&tail), "{steps:?}");
        let req = rx.await.unwrap();
        let low = req.to_ascii_lowercase();
        assert!(req.starts_with("GET /p/f?key=SECRET HTTP/1.1\r\n") && low.contains("x-token: t1\r\n") && low.contains("user-agent: awgm-fetch\r\n"), "{req}");
        assert_eq!(range_of(&req), None);
        // Без суммы, размера и длины: до закрытия соединения; сумма — в `done`.
        let (port, _) = serve_once(p.server.clone(), reply("200 OK", "Connection: close\r\n", &b[..7])).await;
        let (r, steps) = go(&d.job(port, json!({})), &p).await;
        r.unwrap();
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b[..7].to_vec()));
        assert_eq!(steps.last(), Some(&Progress::Saved { sha256: sha(&b[..7]), size: 7 }));
    }

    // B19. Мутации: `.part` стирать при обрыве; `Range` не слать; сумму считать без лежащего; 206 писать
    // с нуля → красный.
    #[tokio::test]
    async fn file_resumes_after_cut() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("resume"), body(1000));
        let rest = |v: &str| reply("206 Partial Content", &format!("Content-Range: {v}\r\nContent-Length: 500\r\n"), &b[500..]);
        for (cr, size) in [("bytes 500-999/1000", Some(1000)), ("Bytes 500-999/*", None)] {
            std::fs::write(d.at("a.bin"), "old").unwrap();
            let (port, rx) = serve_seq(p.server.clone(), vec![torn(&b, 500), rest(cr)]).await;
            let job = d.job(port, json!({"sha256": sha(&b), "size": size}));
            let (code, why) = refused(&job, &p).await;
            assert_eq!((code, why.as_str()), (10, "localhost: обрыв тела ответа"));
            assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned(), part(&b)], b"old".to_vec()));
            assert_eq!(d.read(&part(&b)), b[..500]);
            let (r, steps) = go(&job, &p).await;
            r.unwrap();
            assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b.clone()));
            // Ход — от всего файла.
            assert!(matches!(steps[0], Progress::Download { done, total: 1000 } if done > 500), "{steps:?}");
            assert!(steps.contains(&Progress::Download { done: 1000, total: 1000 }), "{steps:?}");
            let mut ranges = Vec::new();
            for r in rx {
                ranges.push(range_of(&r.await.unwrap()));
            }
            assert_eq!(ranges, [None, Some("bytes=500-".to_owned())]);
        }
        // Без суммы докачки нет: `.part` не остаётся.
        std::fs::write(d.at("a.bin"), "old").unwrap();
        let (port, _) = serve_once(p.server.clone(), torn(&b, 500)).await;
        assert_eq!(refused(&d.job(port, json!({"size": 1000})), &p).await.0, 10);
        assert!(d.untouched(), "{:?}", d.ls());
    }

    // B19: 200 на `Range`. Мутация: не обрезать файл → красный.
    #[tokio::test]
    async fn file_restarts_when_range_ignored() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("200"), body(300));
        std::fs::write(d.at(&part(&b)), vec![b'z'; 700]).unwrap();
        let (port, rx) = serve_once(p.server.clone(), ok(&b)).await;
        go(&d.job(port, json!({"sha256": sha(&b)})), &p).await.0.unwrap();
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b));
        assert_eq!(range_of(&rx.await.unwrap()).as_deref(), Some("bytes=700-"));
    }

    // B19. Мутация: не сверять начало, конец или размер в `Content-Range` → красный.
    #[tokio::test]
    async fn file_refuses_wrong_content_range() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("206"), body(1000));
        for cr in [
            "",
            "Content-Range: bytes 0-999/1000\r\n",
            "Content-Range: bytes 501-999/1000\r\n",
            "Content-Range: bytes 500-998/1000\r\n",
            "Content-Range: bytes 500-499/500\r\n",
            "Content-Range: bytes */1000\r\n",
            "Content-Range: rows 500-999/1000\r\n",
            "Content-Range: bytes 500-18446744073709551615/*\r\n",
        ] {
            std::fs::write(d.at(&part(&b)), &b[..500]).unwrap();
            let (port, _) = serve_once(p.server.clone(), reply("206 Partial Content", &format!("{cr}Content-Length: 500\r\n"), &b[500..])).await;
            let (code, why) = refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await;
            assert!(code == 10 && why.contains("Content-Range"), "{cr}: {code} {why}");
            assert!(d.untouched(), "{cr}: {:?}", d.ls());
        }
        // Размер в `Content-Range` — не заявленный.
        std::fs::write(d.at(&part(&b)), &b[..500]).unwrap();
        let (port, _) = serve_once(p.server.clone(), reply("206 Partial Content", "Content-Range: bytes 500-999/1000\r\nContent-Length: 500\r\n", &b[500..])).await;
        assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b), "size": 1001})), &p).await.0, 11);
        assert!(d.untouched(), "{:?}", d.ls());
        // 206, которого не просили, — кусок, а не файл.
        let (port, _) = serve_once(p.server.clone(), reply("206 Partial Content", "Content-Range: bytes 0-4/1000\r\nContent-Length: 5\r\n", &b[..5])).await;
        assert_eq!(refused(&d.job(port, json!({})), &p).await.0, 10);
        assert!(d.untouched(), "{:?}", d.ls());
    }

    // B19: `.part` уже целый — прошлая попытка не дошла до переименования. Мутации: ровно `size` —
    // отказ или запрос к серверу; не сверять сумму → красный.
    #[tokio::test]
    async fn file_whole_part_needs_no_request() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("whole"), body(500));
        for b in [&b[..], b""] {
            std::fs::write(d.at("a.bin"), "old").unwrap();
            std::fs::write(d.at(&part(b)), b).unwrap();
            // Узел не отвечает: до сети не доходит.
            let (r, steps) = go(&d.job(1, json!({"sha256": sha(b), "size": b.len()})), &p).await;
            r.unwrap();
            assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b.to_vec()));
            let n = b.len() as u64;
            assert_eq!(steps, [Progress::Download { done: n, total: n }, Progress::Verify, Progress::Saved { sha256: sha(b), size: n }]);
        }
        std::fs::write(d.at("a.bin"), "old").unwrap();
        std::fs::write(d.at(&part(&b)), &body(501)[1..]).unwrap();
        let (code, why) = refused(&d.job(1, json!({"sha256": sha(&b), "size": 500})), &p).await;
        assert!(code == 11 && why.contains(&sha(&body(501)[1..])), "{code} {why}");
        assert!(d.untouched(), "{:?}", d.ls());
    }

    // B19. Мутации: 416 — как прочие статусы (файл остался); не сверять сумму имеющегося; всегда отказ;
    // не смотреть на превышение → красный.
    #[tokio::test]
    async fn file_416_or_oversized_part() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("416"), body(500));
        let act = || reply("416 Range Not Satisfiable", "Content-Range: bytes */500\r\nContent-Length: 0\r\n", b"");
        // Не тот файл той же длины.
        std::fs::write(d.at(&part(&b)), &body(501)[1..]).unwrap();
        let (port, _) = serve_once(p.server.clone(), act()).await;
        let (code, why) = refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await;
        assert!(code == 10 && why.contains("416"), "{code} {why}");
        assert!(d.untouched(), "{:?}", d.ls());
        // Больше заявленного или предела: до сети.
        for more in [json!({"size": 499}), json!({"max": 499})] {
            std::fs::write(d.at(&part(&b)), &b).unwrap();
            let mut more = more;
            more["sha256"] = json!(sha(&b));
            let (code, why) = refused(&d.job(1, more), &p).await;
            assert!(code == 10 && why.contains("удалён"), "{code} {why}");
            assert!(d.untouched(), "{:?}", d.ls());
        }
        // Весь файл уже здесь; ровно предел — не превышение.
        std::fs::write(d.at(&part(&b)), &b).unwrap();
        let (port, rx) = serve_once(p.server.clone(), act()).await;
        go(&d.job(port, json!({"sha256": sha(&b), "max": 500})), &p).await.0.unwrap();
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b));
        assert_eq!(range_of(&rx.await.unwrap()).as_deref(), Some("bytes=500-"));
    }

    // B18, B19. Мутации: не сверять сумму; ставить `out` до сверки; оставить `.part` → красный.
    #[tokio::test]
    async fn file_mismatch_is_11_and_removes_part() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("hash"), body(1000));
        let mut bad = b.clone();
        bad[999] ^= 1;
        let (port, _) = serve_once(p.server.clone(), ok(&bad)).await;
        let (code, why) = refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await;
        assert!(code == 11 && why.contains(&sha(&bad)), "{code} {why}");
        assert!(d.untouched(), "{:?}", d.ls());
        // Продолжение верное, а начало чужое.
        std::fs::write(d.at(&part(&b)), &body(501)[1..]).unwrap();
        let act = reply("206 Partial Content", "Content-Range: bytes 500-999/1000\r\nContent-Length: 500\r\n", &b[500..]);
        let (port, _) = serve_once(p.server.clone(), act).await;
        assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await.0, 11);
        assert!(d.untouched(), "{:?}", d.ls());
        // Размер: по длине — до тела (сервер его не шлёт), по потоку — лишнее и недостача.
        let declared = || Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![]);
        let open = || reply("200 OK", "Connection: close\r\n", &b);
        for (act, size) in [(declared(), 999), (declared(), 1001), (open(), 999), (open(), 1001)] {
            let (port, _) = serve_once(p.server.clone(), act).await;
            assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b), "size": size})), &p).await.0, 11, "{size}");
            assert!(d.untouched(), "{size}: {:?}", d.ls());
        }
    }

    // B16. Мутации: не смотреть `Content-Length`; не держать предел на потоке → красный.
    #[tokio::test]
    async fn file_max_by_length_and_stream() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("max"), body(1000));
        // По длине — до записи: сервер тело не шлёт, и ждать его не пришлось.
        let act = Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![]);
        let (port, _) = serve_once(p.server.clone(), act).await;
        let (code, why) = refused(&d.job(port, json!({"max": 999, "sha256": sha(&b)})), &p).await;
        assert!(code == 10 && why.contains("размер 1000 больше предела 999"), "{code} {why}");
        assert!(d.untouched(), "{:?}", d.ls());
        let (port, _) = serve_once(p.server.clone(), reply("200 OK", "Connection: close\r\n", &b)).await;
        let (code, why) = refused(&d.job(port, json!({"max": 999, "sha256": sha(&b)})), &p).await;
        assert!(code == 10 && why.contains("тело больше предела 999"), "{code} {why}");
        assert!(d.untouched(), "{:?}", d.ls());
        // Ровно предел — годен.
        let (port, _) = serve_once(p.server.clone(), reply("200 OK", "Connection: close\r\n", &b)).await;
        go(&d.job(port, json!({"max": 1000})), &p).await.0.unwrap();
        assert_eq!(d.read("a.bin"), b);
    }

    // B18. Мутации: оставить `.part` при нехватке места; отдать отказ записи как сетевой; не смотреть на
    // отказ последней записи перед обрывом → красный.
    #[tokio::test]
    async fn file_no_space_is_13_and_frees_it() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("full"), body(1000));
        let mut cfg = RunConfig::new(p.roots.clone());
        cfg.test_no_space = true;
        for act in [ok(&b), torn(&b, 500)] {
            let (port, _) = serve_once(p.server.clone(), act).await;
            let e = run(&d.job(port, json!({"sha256": sha(&b)})), &cfg, &mut Vec::new(), std::future::pending()).await.unwrap_err();
            assert_eq!((e.code(), e.to_string().as_str()), (13, "временный файл: закончилось место"));
            assert!(d.untouched(), "{:?}", d.ls());
        }
    }

    /// Писатель, на строке с образцом отдающий итог функции.
    struct At<'a>(&'static str, &'a dyn Fn() -> std::io::Result<()>);

    impl Write for At<'_> {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if String::from_utf8_lossy(b).contains(self.0) {
                (self.1)()?;
            }
            Ok(b.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // B18, B19: сверка сошлась. Мутации: стирать целый `.part`, когда закрыт stdout или отказал `rename`;
    // беречь его и без места; отказ на `done` → красный.
    #[tokio::test]
    async fn file_broken_stdout_keeps_whole_part() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("stdout"), body(1000));
        let whole = || vec!["a.bin".to_owned(), part(&b)];
        let closed = || Err(ErrorKind::BrokenPipe.into());
        for at in ["download", "verify"] {
            // Тело идёт без длины: `download` одна — после всей загрузки.
            let (port, _) = serve_once(p.server.clone(), reply("200 OK", "Connection: close\r\n", &b)).await;
            let job = d.job(port, json!({"sha256": sha(&b)}));
            let e = run(&job, &RunConfig::new(p.roots.clone()), &mut At(at, &closed), std::future::pending()).await.unwrap_err();
            assert!(e.code() == 1 && e.to_string().starts_with("stdout:"), "{at}: {e}");
            assert_eq!((d.ls(), d.read("a.bin"), d.read(&part(&b))), (whole(), b"old".to_vec(), b.clone()), "{at}");
        }
        // Без суммы продолжать нечего.
        let (port, _) = serve_once(p.server.clone(), ok(&b)).await;
        run(&d.job(port, json!({})), &RunConfig::new(p.roots.clone()), &mut At("verify", &closed), std::future::pending()).await.unwrap_err();
        assert!(!d.at("a.bin.part").exists());
        // `out` нельзя заменить: за время загрузки на его месте появился каталог.
        std::fs::write(d.at(&part(&b)), &b).unwrap();
        let job = d.job(1, json!({"sha256": sha(&b), "size": 1000}));
        let swap = || std::fs::remove_file(d.at("a.bin")).and_then(|()| std::fs::create_dir(d.at("a.bin")));
        let e = run(&job, &RunConfig::new(p.roots.clone()), &mut At("verify", &swap), std::future::pending()).await.unwrap_err();
        assert!(e.code() == 1 && e.to_string().starts_with("out:"), "{e}");
        assert_eq!((d.ls(), d.read(&part(&b))), (whole(), b.clone()));
        std::fs::remove_dir(d.at("a.bin")).unwrap();
        // Нет места — и целый не остаётся.
        let full = || Err(std::io::Error::from_raw_os_error(libc::ENOSPC));
        let e = run(&job, &RunConfig::new(p.roots.clone()), &mut At("verify", &full), std::future::pending()).await.unwrap_err();
        assert_eq!((e.code(), d.ls()), (13, vec![]));
        // Файл встал на место — отказа нет, и `done` не прочитан.
        std::fs::write(d.at(&part(&b)), &b).unwrap();
        run(&job, &RunConfig::new(p.roots.clone()), &mut At("done", &closed), std::future::pending()).await.unwrap();
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b));
    }

    // B10, B19. Мутации: заголовки запроса — и на другой узел; `Range` терять вместе с ними → красный.
    #[tokio::test]
    async fn file_redirect_drops_headers_keeps_range() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("redir"), body(1000));
        std::fs::write(d.at(&part(&b)), &b[..500]).unwrap();
        let act = reply("206 Partial Content", "Content-Range: bytes 500-999/1000\r\nContent-Length: 500\r\n", &b[500..]);
        let (other, rx_other) = serve_once(p.server.clone(), act).await;
        let redir = |to: &str| reply("302 Found", &format!("Location: {to}\r\nContent-Length: 0\r\n"), b"");
        let (port, rx) = serve_seq(p.server.clone(), vec![redir("../g"), redir(&format!("https://localhost:{other}/h"))]).await;
        go(&d.job(port, json!({"sha256": sha(&b), "headers": {"Authorization": "Bearer t1", "User-Agent": "mine"}})), &p).await.0.unwrap();
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b.clone()));
        let mut same = Vec::new();
        for r in rx {
            same.push(r.await.unwrap().to_ascii_lowercase());
        }
        assert!(same[1].starts_with("get /g http/1.1") && same.iter().all(|r| r.contains("authorization: bearer t1\r\n") && r.contains("user-agent: mine\r\n")), "{same:?}");
        let there = rx_other.await.unwrap().to_ascii_lowercase();
        assert!(!there.contains("authorization") && !there.contains("mine") && !there.contains("t1"), "{there}");
        assert_eq!(range_of(&there).as_deref(), Some("bytes=500-"));
        // На http — отказ; больше пяти — тоже.
        std::fs::write(d.at("a.bin"), "old").unwrap();
        let (port, _) = serve_once(p.server.clone(), redir("http://localhost:1/SECRET")).await;
        let (code, why) = refused(&d.job(port, json!({})), &p).await;
        assert!(code == 10 && !why.contains("SECRET"), "{code} {why}");
        let (port, rx) = serve_seq(p.server.clone(), (0..7).map(|_| redir("/l")).collect()).await;
        assert_eq!(refused(&d.job(port, json!({})), &p).await.0, 10);
        let mut asked = 0;
        for mut r in rx {
            asked += usize::from(r.try_recv().is_ok());
        }
        assert_eq!(asked, 6);
        assert!(d.untouched(), "{:?}", d.ls());
    }

    // B6, B7, B22: узел и статус — в причине, остального нет; недокачанное при отказе узла цело.
    // Мутации: статус не смотреть; `Cert` — как сеть; стирать `.part` на 503 → красный.
    #[tokio::test]
    async fn file_reasons_name_host_only() {
        let (d, b) = (Dir::new("why"), body(1000));
        let good = pki(Validity::Ok);
        std::fs::write(d.at(&part(&b)), &b[..500]).unwrap();
        for (p, act, code, text) in [
            (pki(Validity::Ok), reply("503 Unavailable", "Content-Length: 0\r\n", b""), 10, "localhost: http 503"),
            (pki(Validity::Ok), reply("302 Found", "Content-Length: 0\r\n", b""), 10, "localhost: http 302"),
            (pki(Validity::NotYet), ok(b"x"), 14, "localhost: сертификат ещё не действует"),
            (Pki { roots: rustls::RootCertStore::empty(), server: pki(Validity::Ok).server }, ok(b"x"), 14, "localhost: неизвестный издатель сертификата"),
        ] {
            let (port, _) = serve_once(p.server.clone(), act).await;
            assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b), "headers": {"X-T": "SECRET"}})), &p).await, (code, text.to_owned()));
            assert_eq!(d.read(&part(&b)), b[..500], "{text}");
        }
        // Узел не отвечает; негодный адрес — отказ разбора.
        let (code, why) = refused(&d.job(1, json!({"sha256": sha(&b)})), &good).await;
        assert!(code == 10 && why.starts_with("localhost: ") && !why.contains("SECRET"), "{code} {why}");
    }

    // B14: тишина. Мутация: ждать тело без срока → тест не кончается.
    #[tokio::test]
    async fn file_silence_keeps_part() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("idle"), body(1000));
        let (port, _) = serve_once(p.server.clone(), Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), b[..100].to_vec())).await;
        let mut job = d.job(port, json!({"sha256": sha(&b)}));
        assert_eq!((job.http.timeout, job.idle), (Duration::from_secs(15), Duration::from_secs(30)));
        job.idle = Duration::from_millis(300);
        assert_eq!(refused(&job, &p).await, (10, "localhost: таймаут".to_owned()));
        assert_eq!((d.read("a.bin"), d.read(&part(&b))), (b"old".to_vec(), b[..100].to_vec()));
    }

    /// Первая строка хода — сигнал.
    struct OnStep(Option<oneshot::Sender<()>>);

    impl Write for OnStep {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if let Some(tx) = self.0.take() {
                let _ = tx.send(());
            }
            Ok(b.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // B19, B21: SIGTERM посреди тела. Мутация: не слушать `stop` → тест не кончается; `.part` — одинаково
    // с суммой и без → красный.
    #[tokio::test]
    async fn file_stop_keeps_part_only_with_sha() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("stop"), body(1000));
        for with_sha in [false, true] {
            let (port, _) = serve_once(p.server.clone(), Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), b[..100].to_vec())).await;
            let (tx, rx) = oneshot::channel();
            let job = d.job(port, if with_sha { json!({"sha256": sha(&b)}) } else { json!({}) });
            let stop = async {
                let _ = rx.await;
            };
            let e = run(&job, &RunConfig::new(p.roots.clone()), &mut OnStep(Some(tx)), stop).await.unwrap_err();
            assert_eq!((e.code(), e.to_string().as_str()), (10, "прервано"));
            assert_eq!(d.read("a.bin"), b"old");
            assert_eq!(d.at(&part(&b)).exists(), with_sha);
            assert_eq!(d.ls().len(), 1 + usize::from(with_sha), "{:?}", d.ls());
        }
    }

    // Мутации: не проверять `out` до сети → код 10 (узел не отвечает); проверять цель ссылки → красный.
    #[tokio::test]
    async fn file_out_must_be_regular_in_existing_dir() {
        let (p, d) = (pki(Validity::Ok), Dir::new("out"));
        std::fs::create_dir(d.at("dir")).unwrap();
        std::os::unix::fs::symlink(d.at("a.bin"), d.at("link")).unwrap();
        for (out, code) in [("dir", 2), ("link", 2), ("none/f", 1), ("a.bin/f", 1)] {
            assert_eq!(refused(&d.job(1, json!({"out": d.at(out)})), &p).await.0, code, "{out}");
        }
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned(), "dir".to_owned(), "link".to_owned()], b"old".to_vec()));
        assert!(d.at("link").is_symlink());
    }

    // B19: перед началом — и когда до узла не дошло. Мутации: не убирать чужие суммы; убирать всё, что
    // кончается на `.part`; идти по ссылке → красный.
    #[tokio::test]
    async fn file_sweeps_only_its_old_parts() {
        let (p, d, b) = (pki(Validity::Ok), Dir::new("sweep"), body(10));
        let foreign = ["a.bin.tar.part", "a.bin.0123456789ABCDEF.part", "a.bin.0123456789abcdef0.part", "a.bin2.0123456789abcdef.part", "b.part"];
        for f in foreign.iter().copied().chain(["a.bin.part", "a.bin.0123456789abcdef.part", &part(&b)]) {
            std::fs::write(d.at(f), "x").unwrap();
        }
        let with = |more: &[&str]| {
            let mut l: Vec<String> = foreign.iter().chain(&["a.bin"]).chain(more).map(|s| (*s).to_owned()).collect();
            l.sort();
            l
        };
        assert_eq!(refused(&d.job(1, json!({"sha256": sha(&b)})), &p).await.0, 10);
        assert_eq!(d.ls(), with(&[&part(&b)]));
        assert_eq!(refused(&d.job(1, json!({})), &p).await.0, 10);
        assert_eq!(d.ls(), with(&[]));
        // Ссылка под именем временного файла: её цель не пишется.
        std::os::unix::fs::symlink(d.at("b.part"), d.at(&part(&b))).unwrap();
        let (port, _) = serve_once(p.server.clone(), ok(&b)).await;
        assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await.0, 1);
        assert_eq!((d.ls(), d.read("b.part")), (with(&[]), b"x".to_vec()));
    }

    // B3, B8, B11, B13. Мутации: убрать `deny_unknown_fields`; не проверять `Range`, `sha256`, `max` → красный.
    #[test]
    fn file_bad_request_is_2_without_values() {
        let good = json!({"url": "https://h/p?k=SECRET", "out": "/d/a", "max": 10, "sha256": "0".repeat(64), "size": 10, "headers": {"X-T": "SECRET"}, "interface": "wg0", "dns": ["10.2.0.1"]});
        let j = parse(good.to_string().as_bytes()).unwrap();
        assert_eq!((j.out, j.part), (PathBuf::from("/d/a"), PathBuf::from("/d/a.0000000000000000.part")));
        for (k, v) in [
            ("x", json!(1)),
            ("url", json!("http://h/SECRET")),
            ("url", json!("https://u:SECRET@h/")),
            ("url", json!("https:///SECRET")),
            ("out", json!("/")),
            ("out", json!("")),
            ("out", json!("/d/..")),
            ("max", json!(9)),
            ("max", Value::Null),
            ("sha256", json!("0".repeat(63))),
            ("sha256", json!("A".repeat(64))),
            ("headers", json!({"Range": "SECRET"})),
            ("headers", json!({"if-range": "SECRET"})),
            ("headers", json!({"Host": "SECRET"})),
            ("headers", json!({"X-T": "SECRET\r\nA: b"})),
            ("dns", Value::Null),
            ("interface", json!("a/b")),
        ] {
            let mut bad = good.clone();
            bad[k] = v.clone();
            let e = parse(bad.to_string().as_bytes()).err().unwrap_or_else(|| panic!("{k}: {v}"));
            assert!(e.code() == 2 && !e.to_string().contains("SECRET"), "{k} {v}: {e}");
        }
        assert_eq!(parse(br#"{"url":"https://h/","out":"/d/a","max":0}"#).err().unwrap().code(), 2);
        let two = format!("{good}\n{good}");
        assert_eq!(parse(two.as_bytes()).err().unwrap().code(), 2);
    }

    // B12: на прямой путь не переходит. Мутация: терять `interface` в `parse` → запрос ушёл, красный.
    #[tokio::test]
    async fn file_missing_interface_never_goes_direct() {
        let (p, d) = (pki(Validity::Ok), Dir::new("iface"));
        let (port, mut rx) = serve_once(p.server.clone(), ok(b"x")).await;
        let (code, why) = refused(&d.job(port, json!({"interface": "awgm_missing0", "dns": ["10.2.0.1"]})), &p).await;
        assert!(code == 10 && why.contains("интерфейс"), "{code} {why}");
        assert!(rx.try_recv().is_err() && d.untouched());
    }
}
