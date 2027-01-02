//! Раздача файлов панели и страниц модулей (`docs/rust/behavior/panel.md`, B1–B9, B25). Файл ищется на
//! диске на каждый запрос: ни списка файлов, ни содержимого ядро в памяти не держит. Отдаётся без входа,
//! поэтому наружу из `ui/` не выводит ни путь, ни ссылка. Всё, кроме `index.html` оболочки, — с CSP
//! `sandbox`: файл, открытый как документ, скрипты не исполняет.

use std::fs::{File, Metadata};
use std::future::Future;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use awgm_proto::error::Code;
use awgm_proto::name::ModuleName;
use awgm_proto::package::{MODULES_DIR, UI_DIR};
use axum::body::{Body, Bytes, HttpBody};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use hyper::body::{Frame, SizeHint};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::http::ApiError;
use crate::log;

/// Кусок тела. Медленному клиенту hyper копит до 16 кусков.
const CHUNK: u64 = 16 << 10;

const NO_SHELL: &str = "файлы панели не найдены";

#[derive(Clone)]
#[cfg_attr(test, derive(Default))]
pub struct Ui {
    shell: PathBuf,
    modules: PathBuf,
}

/// Что нашлось по пути.
enum Hit {
    File(Found),
    /// `index.html` оболочки: сам по себе или на адрес страницы.
    Index(Found),
    Nothing,
    NoShell,
}

struct Found {
    file: File,
    meta: Metadata,
    gz: bool,
}

impl Ui {
    /// Нет `index.html` — строка `W`: пакет повреждён, но API работает (B8). Блокирующее.
    pub fn new(sys_root: &Path) -> Ui {
        let ui = Ui { shell: crate::under(sys_root, UI_DIR), modules: crate::under(sys_root, MODULES_DIR) };
        if !matches!(ui.find(&[], &[]), Ok(Hit::Index(_))) {
            log::warn(format_args!("{NO_SHELL}: {}", ui.shell.display()));
        }
        ui
    }

    /// Ответ на запрос вне `/api/*`. `live` — модули не `outdated`, по алфавиту, и их версии: файлы
    /// модуля — по `/_x/<имя>/<версия>/` (B2, B25). Куски страниц модулей каталога — ещё и по `/_app/`: их туда
    /// относит разрез общей сборки.
    pub async fn serve(&self, method: &Method, path: &str, headers: &HeaderMap, live: &[(ModuleName, Option<String>)]) -> Response {
        let mut r = self.answer(method, path, headers, live).await;
        let h = r.headers_mut();
        h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        // Чего ответ не выбрал сам — строгое: новый вид ответа не окажется без защиты.
        h.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
        h.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static("sandbox"));
        r
    }

    async fn answer(&self, method: &Method, path: &str, headers: &HeaderMap, live: &[(ModuleName, Option<String>)]) -> Response {
        if method != Method::GET && method != Method::HEAD {
            let e = ApiError::new(Code::MethodNotAllowed, "метод не поддерживается");
            return ([(header::ALLOW, "GET, HEAD")], e).into_response();
        }
        let (ui, owned, live) = (self.clone(), path.to_owned(), live.to_vec());
        let find = move || resolve(&owned).map_or(Ok(Hit::Nothing), |segs| ui.find(&segs, &live));
        let (f, index) = match spawn_blocking(find).await.unwrap_or_else(|e| Err(e.into())) {
            Ok(Hit::File(f)) => (f, false),
            Ok(Hit::Index(f)) => (f, true),
            Ok(Hit::Nothing) => return ApiError::new(Code::NotFound, "нет такого файла").into_response(),
            Ok(Hit::NoShell) => return ApiError::new(Code::Internal, NO_SHELL).into_response(),
            Err(e) => return ApiError::new(Code::Internal, format!("файл панели не читается: {e}")).into_response(),
        };
        if f.gz && !accepts_gzip(headers) {
            return (StatusCode::NOT_ACCEPTABLE, [(header::VARY, "Accept-Encoding")], "нужен клиент с Accept-Encoding: gzip\n").into_response();
        }

        let mut out = HeaderMap::new();
        if f.gz {
            out.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            out.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        if index {
            out.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
            out.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("frame-ancestors 'none'"));
        } else if path.starts_with("/_app/immutable/") {
            out.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
        } else if path != "/_app/version.json" && !path.starts_with("/_x/") {
            out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            let tag = etag(&f);
            let same = matches(headers, &tag);
            out.insert(header::ETAG, HeaderValue::try_from(tag).expect("в метке только ASCII"));
            if same {
                return (StatusCode::NOT_MODIFIED, out).into_response();
            }
        }
        out.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind(if index { "index.html" } else { path })));
        out.insert(header::CONTENT_LENGTH, f.meta.len().into());
        let body = if method == Method::HEAD { Body::empty() } else { Body::new(Chunks { file: Arc::new(f.file), left: f.meta.len(), read: None }) };
        (out, body).into_response()
    }

    /// Порядок B2. Блокирующее.
    fn find(&self, segs: &[&str], live: &[(ModuleName, Option<String>)]) -> io::Result<Hit> {
        let shell = |segs: &[&str]| open(|| self.shell.canonicalize(), segs);
        // `current` переключает установщик: ссылка раскрывается один раз, и весь поиск идёт в одной
        // версии. Сам `ui` ссылкой быть не может — `open` её не примет.
        let module = |n: &ModuleName, at: &str, segs: &[&str]| open(|| Ok(self.modules.join(n.as_str()).join(at).canonicalize()?.join("ui")), segs);
        let found = match segs {
            ["_app", ..] => {
                let mut found = shell(segs)?;
                for (n, _) in live.iter().filter(|(n, _)| !n.is_third_party()) {
                    if found.is_some() {
                        break;
                    }
                    found = module(n, "current", segs)?;
                }
                found
            }
            ["_x", name, version, rest @ ..] => match live.iter().find(|(n, v)| n.as_str() == *name && v.as_deref() == Some(*version)) {
                // Не `current`: при обновлении ссылка уходит на новую версию раньше реестра.
                Some((n, _)) => module(n, version, rest)?,
                None => None,
            },
            ["_x", ..] => None,
            _ => {
                if *segs != ["index.html"] && let Some(f) = shell(segs)? {
                    return Ok(Hit::File(f));
                }
                return Ok(shell(&["index.html"])?.map_or(Hit::NoShell, Hit::Index));
            }
        };
        Ok(found.map_or(Hit::Nothing, Hit::File))
    }
}

/// Есть ли у версии модуля вход `ui/index.js` (или `.gz`) — тем же поиском, что и раздача. Блокирующее.
pub(crate) fn has_entry(version: &Path) -> io::Result<bool> {
    Ok(open(|| Ok(version.canonicalize()?.join("ui")), &["index.js"])?.is_some())
}

/// Сегменты пути (B4). Путь — сырой: `%2e%2e` — имя, а не «выше», файлов с `%` в сборке нет. С чертой на конце —
/// адрес страницы, не файла: сегментов нет, это `index.html`; под `/_app` и `/_x` страниц нет.
fn resolve(path: &str) -> Option<Vec<&str>> {
    let mut segs: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    let page = segs.ends_with(&[""]) && !matches!(segs[0], "_app" | "_x");
    if page {
        segs.pop();
    }
    let good = segs.iter().all(|s| !matches!(*s, "" | "." | "..") && !s.contains(['\0', '\\']));
    good.then(|| if page { Vec::new() } else { segs })
}

/// Файл под корнем: `<путь>.gz`, затем `<путь>` (B6). Нет его, это не файл или он вне корня — `None`; прочий
/// отказ — ошибка: нехватка дескрипторов не должна сойти за «нет файла». `O_NONBLOCK` — чтобы не ждать
/// писателя у FIFO. Блокирующее.
fn open(root: impl FnOnce() -> io::Result<PathBuf>, segs: &[&str]) -> io::Result<Option<Found>> {
    let Some((name, dirs)) = segs.split_last() else { return Ok(None) };
    let dir = root().and_then(|r| Ok((r.join(dirs.iter().collect::<PathBuf>()).canonicalize()?, r)));
    let Some((dir, root)) = present(dir)? else { return Ok(None) };
    if !dir.starts_with(&root) {
        return Ok(None);
    }
    for gz in [true, false] {
        let p = dir.join(format!("{name}{}", if gz { ".gz" } else { "" }));
        if let Some(file) = present(File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p))? {
            let meta = file.metadata()?;
            if meta.is_file() {
                return Ok(Some(Found { file, meta, gz }));
            }
        }
    }
    Ok(None)
}

/// Отказы, которые значат «такого файла нет»; `ELOOP` — ссылка под `O_NOFOLLOW`.
fn present<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP | libc::ENAMETOOLONG)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `Content-Type` по расширению (B7).
fn kind(name: &str) -> &'static str {
    match name.rsplit_once('.').map_or("", |(_, ext)| ext) {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Метка файла: размер и время изменения. Сжатый и исходный — разные представления, метки у них разные.
fn etag(f: &Found) -> String {
    format!("\"{:x}-{:x}.{:x}{}\"", f.meta.len(), f.meta.mtime(), f.meta.mtime_nsec(), if f.gz { "-gz" } else { "" })
}

/// Элементы списков через запятую во всех строках заголовка.
fn items(h: &HeaderMap, name: header::HeaderName) -> impl Iterator<Item = &str> {
    h.get_all(name).into_iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).map(str::trim)
}

/// `If-None-Match` (RFC 9110 §13.1.2): сравнение слабое — прокси по дороге вправе ослабить метку.
fn matches(h: &HeaderMap, tag: &str) -> bool {
    items(h, header::IF_NONE_MATCH).any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == tag)
}

/// `gzip;q=0` — отказ от gzip.
fn accepts_gzip(h: &HeaderMap) -> bool {
    items(h, header::ACCEPT_ENCODING).any(|t| {
        let (coding, q) = t.split_once(';').unwrap_or((t, ""));
        let zero = q.trim().strip_prefix("q=").and_then(|q| q.parse::<f32>().ok()) == Some(0.0);
        coding.trim().eq_ignore_ascii_case("gzip") && !zero
    })
}

/// Тело — файл кусками по `CHUNK`, каждый читается, когда его просят: медленный клиент не держит ни
/// потока, ни файла в памяти. Файл стал короче обещанного — обрыв, а не конец тела.
struct Chunks {
    file: Arc<File>,
    left: u64,
    read: Option<JoinHandle<io::Result<Bytes>>>,
}

impl HttpBody for Chunks {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        let me = &mut *self;
        if me.left == 0 {
            return Poll::Ready(None);
        }
        let n = me.left.min(CHUNK);
        let read = me.read.get_or_insert_with(|| {
            let file = me.file.clone();
            spawn_blocking(move || {
                let mut b = vec![0; n as usize];
                (&*file).read_exact(&mut b)?;
                Ok(b.into())
            })
        });
        let r = ready!(Pin::new(read).poll(cx)).unwrap_or_else(|e| Err(e.into()));
        me.read = None;
        me.left -= n;
        Poll::Ready(Some(r.map(Frame::data)))
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

#[cfg(test)]
mod tests;
