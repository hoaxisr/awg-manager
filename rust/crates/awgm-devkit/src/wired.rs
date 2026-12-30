//! Проверки, что каркас `awgm_proto` подключён к модулю целиком: один вызов — один тест модуля.
//! Сам каркас проверен в `awgm-proto`.

use std::future::Future;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::process::{Command, Stdio};
use std::time::Duration;

use awgm_proto::log::take_lines;
use awgm_proto::manifest::{Manifest, stamp};
use awgm_proto::{CONTRACT, HEADER_CORE_VERSION, VERSION, env as ev, exit};
use serde_json::json;

use crate::rig::{Rig, Running, Stop, Vars, ended, exited, has_error, orphan};
use crate::within;

/// Старт, отказы, остановка и коды выхода (MODULES.md §0, §4) — любому модулю, и стороннему. `rig` — фейк
/// ядра, при котором модуль доходит до `ready`; `path` — его путь, у которого нет метода `PATCH`.
pub async fn wired<F>(rig: impl AsyncFn() -> Rig, run: impl Fn(Vars, Stop) -> F, path: &str)
where
    F: Future<Output = u8> + Send + 'static,
{
    refuses_a_bad_environment(&mut rig().await, &run).await;
    for (status, code, want) in [(409, "version_mismatch", exit::CONFIG), (500, "internal", exit::CORE_GONE)] {
        let h = rig().await;
        h.fake.rule("POST", "/ready", status, json!({"code": code, "message": "отказ"}));
        refused(&h, &run, want, &["ready", code]).await;
    }
    serves_and_stops(&rig().await, &run, path).await;

    const LOST: &str = "поток событий ядра оборвался и не восстановился";
    let h = rig().await;
    h.fake.refuse_events(true);
    refused(&h, &run, exit::CORE_GONE, &[LOST]).await;
    assert_eq!(h.count("POST /ready"), 0);

    let h = rig().await;
    let m = h.started(&run).await;
    take_lines();
    h.lose_core();
    assert_eq!(ended(m.task).await, exit::CORE_GONE);
    let lines = take_lines();
    assert!(has_error(&lines, &[LOST]), "{lines:?}");
}

/// Модуль выходит сам: код и строка `E` с `parts`.
async fn refused<F>(h: &Rig, run: impl FnOnce(Vars, Stop) -> F, code: u8, parts: &[&str])
where
    F: Future<Output = u8> + Send + 'static,
{
    take_lines();
    let m = h.spawn(run);
    assert_eq!(ended(m.task).await, code, "{parts:?}");
    let lines = take_lines();
    assert!(has_error(&lines, parts), "{parts:?}: {lines:?}");
}

async fn refuses_a_bad_environment<F>(h: &mut Rig, run: &impl Fn(Vars, Stop) -> F)
where
    F: Future<Output = u8> + Send + 'static,
{
    let sock = h.env.remove(ev::MODULE_SOCK).unwrap();
    refused(h, run, exit::CONFIG, &[ev::MODULE_SOCK]).await;
    let nowhere = format!("{sock}.d/m");
    h.env.insert(ev::MODULE_SOCK, nowhere.clone());
    refused(h, run, exit::CONFIG, &[&nowhere]).await;
    assert_eq!(h.requests(), Vec::<String>::new());
    assert!(!h.data().exists());
}

async fn serves_and_stops<F>(h: &Rig, run: &impl Fn(Vars, Stop) -> F, path: &str)
where
    F: Future<Output = u8> + Send + 'static,
{
    // Сокет прошлого экземпляра снимается; к `ready` новый уже закрыт от чужих.
    std::fs::write(h.sock(), b"old").unwrap();
    let (tx, mut at_ready) = tokio::sync::mpsc::unbounded_channel();
    let sock = h.sock();
    h.fake.on("POST", "/ready", move |r| {
        let m = std::fs::metadata(&sock).unwrap();
        let _ = tx.send((r.body.clone(), m.file_type().is_socket(), m.permissions().mode() & 0o777));
    });
    let m = h.started(run).await;
    assert_eq!(at_ready.recv().await.unwrap(), (json!({"version": VERSION, "contract": CONTRACT}), true, 0o600));
    assert_eq!(h.requests()[0], "GET /events");
    assert!(!h.data().exists(), "файл данных при старте не создаётся");

    let unknown = format!("{path}/no-such");
    for (method, path, want) in [("GET", &*unknown, (404, "not_found")), ("PATCH", path, (405, "method_not_allowed"))] {
        let (status, v) = h.call(method, path, "").await;
        assert_eq!((status, v["code"].as_str().unwrap()), want, "{method} {path}: {v}");
    }

    assert_eq!(m.stop().await, exit::OK);
    // Файл сокета снимает ядро.
    assert!(h.sock().exists());
    refuses_connections(h).await;
}

/// Модуль каталога отвечает только своему ядру (MODULES.md §4 «Работа»): чужому — отказ на чтение `path`, на
/// незнакомый путь и на каждую пишущую ручку. `writes` — их метод, путь и тело, которое своё ядро прислать
/// могло бы; `m` закончил всё, что делает при старте. Файл данных не тронут, у ядра ничего не спрошено.
/// У стороннего модуля версия своя: не звать.
pub async fn foreign_core(h: &Rig, m: Running, path: &str, writes: &[(&str, &str, &str)]) {
    let seen = || (std::fs::read(h.data()).ok(), h.requests());
    let before = seen();
    let unknown = format!("{path}/no-such");
    for (method, path, body) in [("GET", path, ""), ("GET", &unknown, "")].iter().chain(writes) {
        for headers in [&[][..], &[(HEADER_CORE_VERSION, "0.0.0")]] {
            let (status, v) = h.send(method, path, headers, body).await;
            assert_eq!((status, v["code"].as_str()), (409, Some("version_mismatch")), "{method} {path} {headers:?}: {v}");
        }
    }
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(seen(), before);
}

/// Приём закрыт. Повтором: слушателя ненадолго держит и процесс, который соседний тест запустил между
/// `fork` и `exec`, а о его закрытии ничто не сообщает.
pub async fn refuses_connections(h: &Rig) {
    let closed = async {
        while tokio::net::UnixStream::connect(h.sock()).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    within("конец приёма", closed).await;
}

/// Негодный файл данных: код 78, строка `E` с путём и `part`, файл не тронут, копий и сокета нет, ядро
/// не спрошено. К случаям модуля — каталог на месте файла: не читается и под root.
pub async fn refuses_bad_data<F>(h: &Rig, run: impl Fn(Vars, Stop) -> F, cases: &[(&str, &str)])
where
    F: Future<Output = u8> + Send + 'static,
{
    let path = h.data().to_string_lossy().into_owned();
    for (text, part) in cases {
        std::fs::write(h.data(), text).unwrap();
        refused(h, &run, exit::CONFIG, &[&path, part]).await;
        assert_eq!(std::fs::read_to_string(h.data()).unwrap(), *text);
        assert_eq!(std::fs::read_dir(h.d.join("data")).unwrap().count(), 1);
        assert!(!h.sock().exists());
    }
    std::fs::remove_file(h.data()).unwrap();
    std::fs::create_dir(h.data()).unwrap();
    refused(h, &run, exit::CONFIG, &[&path]).await;
    assert_eq!(h.requests(), Vec::<String>::new());
}

/// Настоящий бинарь: SIGTERM после `ready` → код 0, файл сокета остаётся ядру.
pub async fn sigterm(h: &Rig, bin: &str) {
    let mut ready = h.hits("POST", "/ready");
    let child = orphan(&mut h.command(bin));
    let pid = child.id().to_string();
    let mut exited = std::pin::pin!(exited(child));
    tokio::select! {
        _ = ready.recv() => {}
        s = &mut exited => panic!("модуль вышел до ready: {s:?}"),
    }
    assert!(h.sock().exists());
    assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
    let status = exited.await;
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(h.sock().exists());
}

/// Настоящий бинарь с `uninstall` и `release` у модуля, которому нечего снимать: код 0, данные не
/// читаются, ни сокета, ни запросов к ядру.
pub async fn uninstall_is_idle(h: &Rig, bin: &str) {
    std::fs::write(h.data(), "чужое").unwrap();
    // Обычный старт вместо хука кончился бы кодом 75.
    h.fake.refuse_events(true);
    for word in ["uninstall", "release"] {
        let status = exited(h.command(bin).arg(word).stderr(Stdio::inherit()).spawn().unwrap()).await;
        assert_eq!(status.code(), Some(0), "{word}: {status:?}");
        assert!(!h.sock().exists(), "{word}");
        assert_eq!(h.requests(), Vec::<String>::new(), "{word}");
        assert_eq!(std::fs::read_to_string(h.data()).unwrap(), "чужое", "{word}");
    }
}

/// Манифест крейта (`src`), как его увидит ядро: разбирается, имя — `name`, бинарь — пакет.
pub fn manifest(src: &[u8], name: &str, package: &str) -> Manifest {
    let m = Manifest::parse(&stamp(src, VERSION).expect("манифест")).expect("манифест годен");
    assert_eq!((m.name.as_str(), m.bin.as_str()), (name, package));
    m
}
