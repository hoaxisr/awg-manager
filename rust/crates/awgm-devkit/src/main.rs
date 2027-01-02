//! `awgm-devkit`: ядро dev-сборки с модулем из исходников или с каталогом упакованных модулей
//! против фейков роутера (`up`), хук ndm руками (`hook`), принятые фейком записи (`ndms`); шаги
//! упаковки — контракт в манифест (`stamp`), каталог выпуска (`catalog`), запись одного компонента (`entry`)
//! и каталог из записей (`index`);
//! проверка стилей стороннего модуля (`css`). На роутер не ставится.

mod component;
mod package;
mod up;

use component::*;
use package::*;
use up::*;

mod css;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use awgm_devkit::auth::{AuthSeed, FakeAuth, Scheme, random_bytes};
use awgm_devkit::{FakeNdms, KN1810, SPOOL_FILE, push_hook_line};
use awgm_proto::catalog::{Archive, Catalog, Entry, External, FILE_URL_DEV_ONLY, Light};
use awgm_proto::manifest::{self, Manifest};
use awgm_proto::name::ModuleName;
use awgm_proto::package::{CATALOG_FILE, UI_DIR};
use awgm_proto::{RUN_DIR, SPOOL_DIR, VERSION, module_sock_file};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::signal::unix::{SignalKind, signal};

/// Вывод devkit: stdout — итог команды, stderr — отказы и строки журнала ядра.
mod log {
    use std::fmt::Display;

    pub fn out(s: impl Display) {
        println!("{s}");
    }

    pub fn err(s: impl Display) {
        eprintln!("{s}");
    }
}

const USAGE: &str = "usage: awgm-devkit up (--module <имя> | --release <каталог архивов>) [--dir <каталог>] [--listen <addr>] [--auth ndw2|ndw4]
       awgm-devkit hook [--module <имя> | --dir <каталог>] <ifcreated|ifdestroyed|iflayerchanged|ifipchanged> <id> [ключ=значение…]
       awgm-devkit hook [--module <имя> | --dir <каталог>] time
       awgm-devkit ndms [--module <имя> | --dir <каталог>]
       awgm-devkit stamp <manifest.json>
       awgm-devkit catalog --version <v> --base-url <url> [--external <файл>] <каталог архивов>
       awgm-devkit entry --arch <a> --base-url <url> --changelog <CHANGELOG.md> <каталог архивов>
       awgm-devkit index [--external <файл>] <entry.json>…
       awgm-devkit css <имя> <каталог ui>
       ключи hook: layer, level, address, system_name
       up без --dir: rust/target/dev/<имя>, с --release — rust/target/dev/.release; данные и
       установленные модули остаются там до следующего запуска. Для hook и ndms при up --release
       или --dir каталог задаётся через --dir
       --auth: чем впускает фейк /auth — ndw4 (KeeneticOS 5.2, по умолчанию) или ndw2 (прежние)";

/// Учётная запись фейка `/auth`.
const LOGIN: &str = "admin";
const PASSWORD: &str = "devkit";
/// Счёт дешёвый: ждать его в разработке незачем.
const NDW4: Scheme = Scheme::Ndw4 { iter: 1, memcost_kib: 64 };
const DEFAULT_LISTEN: &str = "127.0.0.1:8090";
/// Файл запущенного `up` в его каталоге: адреса фейков для `hook` и `ndms`.
const UP_FILE: &str = ".up.json";
/// Замок каталога: держит работающий `up`. Файл не удаляется — замок на удалённом иноде
/// никого не исключает.
const LOCK_FILE: &str = ".up.lock";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let r = match args.as_slice() {
        ["up", rest @ ..] => match parse_up(rest) {
            Some(a) => repo_root().and_then(|repo| rt.block_on(up(&repo, a))),
            None => Err(USAGE.to_owned()),
        },
        ["hook", rest @ ..] => hook(rest),
        ["ndms", rest @ ..] => rt.block_on(ndms(rest)),
        ["stamp", file] => stamp(Path::new(file)).map(log::out),
        ["css", name, dir] => css::check(name, Path::new(dir)),
        ["catalog", "--version", v, "--base-url", url, dir] => catalog(v, url, Path::new(dir), None).map(|c| log::out(to_json(&c))),
        ["catalog", "--version", v, "--base-url", url, "--external", f, dir] => catalog(v, url, Path::new(dir), Some(Path::new(f))).map(|c| log::out(to_json(&c))),
        ["entry", "--arch", a, "--base-url", url, "--changelog", f, dir] => entry(a, url, Path::new(f), Path::new(dir)).map(|e| log::out(format!("{:#}", json!(e)))),
        ["index", "--external", f, files @ ..] if !files.is_empty() => print_index(files, Some(Path::new(f))),
        ["index", files @ ..] if files.first().is_some_and(|f| !f.starts_with("--")) => print_index(files, None),
        _ => Err(USAGE.to_owned()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::err(e);
            ExitCode::FAILURE
        }
    }
}

fn print_index(files: &[&str], external: Option<&Path>) -> Result<(), String> {
    let files: Vec<&Path> = files.iter().map(Path::new).collect();
    index(&files, external).map(|c| log::out(format!("{c:#}")))
}

/// Корень репозитория — первый каталог над текущим с `rust/Cargo.toml`.
fn repo_root() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("текущий каталог: {e}"))?;
    cwd.ancestors()
        .find(|p| p.join("rust/Cargo.toml").is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("от {} не найден корень репозитория (rust/Cargo.toml): запускайте из репозитория", cwd.display()))
}

const HOOK_KINDS: [&str; 4] = ["ifcreated", "ifdestroyed", "iflayerchanged", "ifipchanged"];

fn hook(args: &[&str]) -> Result<(), String> {
    let (dir, pos) = parse_target(args)?;
    let (kind, id, pairs) = match pos.as_slice() {
        // Сверка часов — не об интерфейсе.
        ["time"] => ("time", "", &[][..]),
        [kind, id, pairs @ ..] if HOOK_KINDS.contains(kind) => (*kind, *id, pairs),
        _ => return Err(USAGE.to_owned()),
    };
    let sysname = if kind == "time" { Some(String::new()) } else { system_name(id) };
    let (mut layer, mut level, mut address, mut sysname) = ("", "", "", sysname);
    for p in pairs {
        match p.split_once('=') {
            Some(("layer", v)) => layer = v,
            Some(("level", v)) => level = v,
            Some(("address", v)) => address = v,
            Some(("system_name", v)) => sysname = Some(v.to_owned()),
            _ => return Err(format!("{p}: нужно ключ=значение с ключом layer, level, address или system_name")),
        }
    }
    let sysname = sysname.ok_or_else(|| format!("{id}: имя устройства не выводится по id — задайте system_name="))?;
    // `&` и перевод строки дали бы лишнее поле или вторую строку в spool.
    if let Some(v) = [id, &sysname, layer, level, address].into_iter().find(|v| v.contains(|c: char| c == '&' || c.is_control())) {
        return Err(format!("{v:?}: `&` и управляющие символы в строке хука недопустимы"));
    }
    let up = read_up(&dir)?;
    let root = PathBuf::from(up["dir"].as_str().ok_or("в .up.json нет dir")?).join("root");
    let file = spool_file(&root);
    push_hook_line(&file, kind, id, &sysname, layer, level, address).map_err(|e| format!("{}: {e}", file.display()))
}

/// Запрос к фейку: голова и тело; одно соединение на запрос.
async fn http(addr: SocketAddr, method: &str, path: &str, body: &str) -> Result<(String, String), String> {
    let err = |e: std::io::Error| format!("{addr}: {e}");
    let mut s = tokio::net::TcpStream::connect(addr).await.map_err(err)?;
    let req = format!("{method} {path} HTTP/1.1\r\nhost: {addr}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).await.map_err(err)?;
    s.shutdown().await.map_err(err)?;
    let mut out = String::new();
    s.read_to_string(&mut out).await.map_err(err)?;
    let (h, b) = out.split_once("\r\n\r\n").ok_or_else(|| format!("{addr}: ответ без головы"))?;
    Ok((h.to_owned(), b.to_owned()))
}

async fn ndms(args: &[&str]) -> Result<(), String> {
    let (dir, pos) = parse_target(args)?;
    if !pos.is_empty() {
        return Err(USAGE.to_owned());
    }
    let up = read_up(&dir)?;
    let rci: SocketAddr = up["rci"].as_str().and_then(|v| v.parse().ok()).ok_or("в .up.json нет адреса rci")?;
    let (_, body) = http(rci, "GET", "/devkit/requests", "").await?;
    let posts: Vec<Value> = serde_json::from_str(&body).map_err(|e| format!("/devkit/requests: {e}"))?;
    for p in posts {
        log::out(p);
    }
    Ok(())
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
