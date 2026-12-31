//! Обновление от нажатия до итога. `awgm-fetch` заменяет `FetchServer`, сценарий — скрипт на месте
//! `/opt/bin/awgm-core`: сообщает аргументы, ждёт `gate`, кладёт итог из `result.json`, если он есть.

use std::fs::File;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::Path;

use awgm_devkit::fetch::FakeReply;
use awgm_devkit::{pipe_line, soon};
use axum::response::IntoResponse;
use serde_json::Value;

use super::*;
use crate::bus::SubKind;
use crate::module::Modules;
use crate::testutil::{access, app, installer, status_text, streamed};
use crate::update::rig::{NOW, Rig, index_of, rig};
use crate::update::via_kit::{UP, lower, up};

const NEW: &str = "999.0.0";
const PLENTY: fn(&Path) -> Option<(u64, bool)> = |_| Some((u64::MAX, false));

struct Bed {
    r: Rig,
    inst: Installer,
    at: Option<File>,
    gate: File,
}

/// Загрузчик, у которого всё вышло.
fn saved(out: &Path) -> FakeReply {
    std::fs::write(out, "package").unwrap();
    FakeReply { code: 0, stdout: "download 3 7\nverify\n".into(), stderr: String::new() }
}

/// Ядро после первой проверки: в индексе `latest`, `file` отвечает на загрузку пакета.
async fn bed_of(latest: &'static str, space: fn(&Path) -> Option<(u64, bool)>, file: impl Fn(&Path) -> FakeReply + Send + 'static) -> Bed {
    let mut r = rig(Some("http://h/x"), move |req| req["out"].as_str().map_or_else(|| index_of(latest), |out| file(Path::new(out)))).await;
    r.told("checked").await;
    let body = format!(
        "cd '{}'\necho \"$*\" > at\nread -r _ < gate\nrm -f root/opt/tmp/*.ipk\n[ ! -e result.json ] || cp result.json root{RUN_DIR}/update.json",
        r.d.display()
    );
    r.d.script("root/opt/bin/awgm-core", &body);
    for dir in ["root/opt/tmp", "root/proc", &format!("root{RUN_DIR}")] {
        std::fs::create_dir_all(r.d.join(dir)).unwrap();
    }
    let a = app(&r.w, &r.d, r.updates.0.via.0.clone(), Modules::fixed(Vec::new()), access(&r.w, &r.d));
    Bed { inst: installer(&a, &r.w, &r.d, space), at: Some(r.d.pipe("at").1), gate: r.d.pipe("gate").1, r }
}

async fn bed(file: impl Fn(&Path) -> FakeReply + Send + 'static) -> Bed {
    bed_of(NEW, PLENTY, file).await
}

impl Bed {
    async fn press(&self) -> Result<(), ApiError> {
        soon(self.r.updates.install(&self.inst, NEW.to_owned())).await
    }

    async fn refused(&self) -> (u16, Value) {
        let (status, text) = status_text(self.press().await.unwrap_err().into_response()).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap())
    }

    /// Аргументы запущенного сценария.
    async fn script(&mut self) -> String {
        pipe_line(self.at.take().unwrap()).await
    }

    fn release(&mut self) {
        writeln!(self.gate).unwrap();
    }

    /// Что оставит сценарий.
    fn result(&self, o: &Outcome) {
        self.r.d.file("result.json", serde_json::to_vec(o).unwrap());
    }

    /// Запросов на пакет (не на индекс).
    fn fetched(&self) -> Vec<Value> {
        self.r.server.calls().into_iter().filter(|c| c.get("out").is_some()).collect()
    }

    fn ipk(&self) -> PathBuf {
        package::path(&self.r.d.join("root"), NEW)
    }

    /// Ядро, запущенное на том же роутере заново.
    async fn reborn(&self) -> Updates {
        let i = &self.r.updates.0;
        super::super::spawn(i.root.clone(), i.fetch.clone(), super::super::Via(i.via.0.clone()), self.r.bus.clone(), i.via.0.wan_ups(), || NOW).await
    }

    async fn end(self) {
        soon(async { tokio::join!(self.inst.shutdown(), self.r.updates.shutdown()) }).await;
    }
}

async fn json_of(u: &Updates) -> Value {
    serde_json::to_value(u.view().await).unwrap()
}

// B29–B35 целиком. Мутации: имя файла из `Filename`; без `sha256`, `size`; слот не занят; второе нажатие
// принято; `operation` не снята; итог не прочитан; ход и без зрителей; событие раньше свободного слота → красный.
#[tokio::test]
async fn b29_from_press_to_result() {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let mut b = bed(move |out| {
        wait.recv().unwrap();
        saved(out)
    }).await;
    let _viewer = b.r.bus.subscribe(SubKind::Panel).unwrap();
    b.r.told("checked").await;
    let done = Outcome { opkg_code: Some(0), ..Outcome::done(NEW, 5) };
    b.result(&done);
    let mut tap = b.r.bus.tap();
    b.press().await.unwrap();
    let op = |step: &str, done: u64, total: u64| json!({"version": NEW, "step": step, "done": done, "total": total});
    assert_eq!(b.r.json().await["operation"], op("download", 0, 7));
    assert_eq!(b.refused().await, (409, json!({"code": "conflict", "message": "идёт другая операция"})));
    assert!(matches!(b.inst.reserve("backup"), Err(Refused::Busy)));

    go.send(()).unwrap();
    let ipk = b.ipk();
    assert!(ipk.to_str().unwrap().contains("/opt/tmp/awgm_999.0.0_"), "{ipk:?}");
    let root = b.r.d.join("root");
    assert_eq!(b.script().await, format!("self-update --version {NEW} --ipk {} --sys-root {}", ipk.display(), root.display()));
    assert_eq!(b.r.json().await["operation"], op("install", 0, 0));
    assert!(flock::holder(&under(&root, RUN_DIR).join(LOCK_FILE)).unwrap().is_some());
    let want = json!({"url": "https://h/x/awgm_1.ipk", "out": ipk, "max": MAX_IPK, "sha256": "0".repeat(64), "size": 7});
    assert_eq!(b.fetched(), [want]);

    b.release();
    let told = b.r.told("finished").await;
    let steps = ["update operation"; 3];
    assert_eq!(told, [&["modules core", "update checking", "update checked"][..], &steps, &["modules finished", "update finished"]].concat());
    drop(b.inst.reserve("backup").unwrap());
    let v = b.r.json().await;
    assert_eq!((v.get("operation"), &v["lastResult"]), (None, &json!({"version": NEW, "ok": true, "at": 5, "stage": "install", "opkgCode": 0})));
    let ran = [op("download", 0, 7), op("download", 3, 7), op("verify", 0, 0), op("install", 0, 0)];
    assert_eq!(streamed(&mut tap, "update:progress"), ran);
    b.end().await;
}

// Отказ до загрузки: ничего не скачано, слот свободен, прежний итог цел. Мутации: версия с индексом не сверена;
// отказ проверки — `stale`; место не проверено; слот не освобождён → красный.
#[tokio::test]
async fn b29_refusals_before_download() {
    let stale = |latest: Value| (409, json!({"code": "stale", "message": "в репозитории уже другая версия", "details": {"latest": latest}}));
    let need = 7 + (4 << 20);
    for (latest, space, want) in [
        ("999.0.1", PLENTY, stale(json!("999.0.1"))),
        ("1.0", PLENTY, stale(Value::Null)),
        ("не версия", PLENTY, (502, json!({"code": "download_failed", "message": "в записи awgm нет годного поля Version"}))),
        (NEW, |_| Some((1, false)), (409, json!({"code": "no_space"}))),
    ] {
        let b = bed_of(latest, space, saved).await;
        let before = Outcome::failed(NEW, 1, Stage::Install, Code::Internal, "прежний".into());
        outcome::write(&b.r.d.join(format!("root{RUN_DIR}")), &before).unwrap();
        let (status, mut v) = b.refused().await;
        if status == 409 && want.1["code"] == "no_space" {
            let d = v["details"].take();
            assert!(d["have"] == 1 && d["need"].as_u64().unwrap() > need, "{d}");
            v = json!({"code": v["code"]});
        }
        assert_eq!((status, v), want, "{latest}");
        assert!(b.fetched().is_empty());
        assert_eq!(b.r.json().await.get("operation"), None);
        assert_eq!(outcome::read(&b.r.d.join(format!("root{RUN_DIR}"))), Some(before));
        drop(b.inst.reserve("backup").unwrap());
        b.end().await;
    }
}

// Идёт операция с компонентами. Мутация: слот не берётся → загрузка пошла, красный.
#[tokio::test]
async fn b29_busy_with_modules() {
    let mut b = bed(saved).await;
    let slot = b.inst.reserve("backup").unwrap();
    assert_eq!(b.refused().await.0, 409);
    drop(slot);
    while b.r.tap.try_recv().is_ok() {}
    b.r.quiet(1).await;
    b.end().await;
}

// Отказ загрузки: причина и код, недокачанное ждёт следующей попытки, сценария нет; следующее нажатие стирает итог.
// Мутации: сценарий после отказа; `.part` убран; слот занят; коды не различаются; итог прежней попытки цел → красный.
#[tokio::test]
async fn b30_download_failures() {
    for (exit, code) in [(10, "download_failed"), (13, "no_space"), (11, "hash_mismatch")] {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let mut b = bed(move |out| {
            wait.recv().unwrap();
            std::fs::write(format!("{}.{}.part", out.display(), "0".repeat(16)), "pac").unwrap();
            FakeReply::refused(exit, "h: причина")
        }).await;
        for _ in 0..2 {
            b.press().await.unwrap();
            assert_eq!(b.r.json().await.get("lastResult"), None);
            go.send(()).unwrap();
            b.r.told("finished").await;
            let want = json!({"version": NEW, "ok": false, "at": NOW, "stage": "download", "code": code, "message": "h: причина"});
            assert_eq!(b.r.json().await["lastResult"], want);
        }
        let part = PathBuf::from(format!("{}.{}.part", b.ipk().display(), "0".repeat(16)));
        assert_eq!(std::fs::read(&part).unwrap(), b"pac");
        assert!(!under(&b.r.d.join("root"), RUN_DIR).join(LOCK_FILE).exists(), "сценарий запущен");
        b.end().await;
    }
}

// Q6: загрузка идёт выбранным туннелем; лёг — напрямую не переходит. Мутации: `interface` не передан; отказ
// туннеля — прямой путь → красный.
#[tokio::test]
async fn q6_package_goes_through_the_tunnel() {
    let mut b = bed(|_| FakeReply::refused(10, "h: таймаут")).await;
    up(&b.r.w, &b.r.f).await;
    b.r.updates.edit(None, Some(UP.parse().unwrap())).await.unwrap();
    b.r.told("checked").await;
    b.press().await.unwrap();
    b.r.told("finished").await;
    assert_eq!(b.fetched()[0]["interface"], crate::update::via_kit::DEV);

    let (slot, job) = (b.inst.reserve("core").unwrap(), b.r.updates.0.prepare(NEW.into(), b.inst.clone()).await.ok().unwrap());
    lower(&b.r.w, &b.r.f);
    b.r.updates.0.run(slot, job).await;
    let v = b.r.json().await;
    assert_eq!((&v["lastResult"]["code"], &v["lastResult"]["message"]), (&json!("download_failed"), &json!("туннель «tun» не работает")));
    assert_eq!(b.fetched().len(), 1);
    b.end().await;
}

// Сценарий кончился без итога либо не запустился: причина есть, скачанного нет, слот свободен. Мутации: нет итога —
// успех; IPK остался; занятый замок не проверен → красный.
#[tokio::test]
async fn b32_script_without_result() {
    let mut b = bed(saved).await;
    b.r.d.script("root/opt/bin/awgm-core", "exit 9");
    b.press().await.unwrap();
    b.r.told("finished").await;
    let v = b.r.json().await["lastResult"].take();
    assert_eq!((&v["ok"], &v["stage"], &v["message"]), (&json!(false), &json!("install"), &json!("сценарий обновления прерван: код 9")));
    assert!(!b.ipk().exists());

    let mut other = script(&b.r.d.join("root"), &["cat"]);
    b.press().await.unwrap();
    b.r.told("finished").await;
    let v = b.r.json().await["lastResult"].take();
    assert_eq!(v["message"], format!("сценарий обновления: уже идёт, процесс {}", other.id()));
    assert!(!b.ipk().exists());
    other.kill().unwrap();
    other.wait().unwrap();
    b.end().await;
}

/// Живой сценарий прежнего ядра: держит замок, пока не закроют его stdin.
fn script(root: &Path, args: &[&str]) -> std::process::Child {
    let mut cmd = std::process::Command::new(args[0]);
    cmd.args(&args[1..]).stdin(Stdio::piped()).stdout(Stdio::null());
    // SAFETY: `hold` пригоден между `fork` и `exec`.
    unsafe { cmd.pre_exec(flock::hold(&under(root, RUN_DIR).join(LOCK_FILE)).unwrap()) };
    cmd.spawn().unwrap()
}

// B33: ядро, запущенное ещё идущим сценарием: ждёт его, скачанного не трогает. Мутации: уборка при занятом замке;
// итог прочитан раньше конца; обновление принято; версия не из аргументов → красный.
#[tokio::test]
async fn b33_new_core_waits_for_the_script() {
    let mut b = bed(saved).await;
    let root = b.r.d.join("root");
    let mut old = script(&root, &["cat"]);
    b.r.d.file(&format!("root/proc/{}/cmdline", old.id()), format!("awgm-core\0self-update\0--version\0{}\0--ipk\0x\0", "999.1"));
    std::fs::write(b.ipk(), "x").unwrap();
    outcome::write(&under(&root, RUN_DIR), &Outcome::failed(NEW, 1, Stage::Install, Code::Internal, "м".into())).unwrap();
    let u = b.reborn().await;
    let v = json_of(&u).await;
    assert_eq!((&v["operation"], v.get("lastResult")), (&json!({"version": "999.1", "step": "install", "done": 0, "total": 0}), None));
    let busy = soon(u.install(&b.inst, NEW.into())).await.unwrap_err();
    assert_eq!(busy.message(), "идёт другая операция");
    assert!(b.ipk().exists());

    outcome::write(&under(&root, RUN_DIR), &Outcome::done(crate::VERSION, 5)).unwrap();
    drop(old.stdin.take());
    b.r.told("finished").await;
    old.wait().unwrap();
    let v = json_of(&u).await;
    assert_eq!((v.get("operation"), &v["lastResult"]["ok"]), (None, &json!(true)));
    assert!(!b.ipk().exists());
    u.shutdown().await;
    b.end().await;
}

// B33: сценария нет — итог читается сразу, остатки убраны; итог о прошлом не показан. Мутации: уборки нет; `told` без
// отбора; отбор по одному `ok` → красный.
#[tokio::test]
async fn b33_new_core_after_the_script() {
    let b = bed(saved).await;
    let run = under(&b.r.d.join("root"), RUN_DIR);
    let failed = |v: &str| Outcome::failed(v, 1, Stage::Install, Code::Internal, "м".into());
    for (o, shown) in [(Outcome::done(crate::VERSION, 1), true), (Outcome::done("0.1", 1), false), (failed(NEW), true), (failed(crate::VERSION), false), (failed("0.1"), false)] {
        outcome::write(&run, &o).unwrap();
        let part = PathBuf::from(format!("{}.{}.part", b.ipk().display(), "0".repeat(16)));
        for p in [&b.ipk(), &part] {
            std::fs::write(p, "x").unwrap();
        }
        let u = b.reborn().await;
        let v = json_of(&u).await;
        assert_eq!((v.get("lastResult").is_some(), v.get("operation")), (shown, None), "{o:?}");
        assert!(!b.ipk().exists() && !part.exists());
        u.shutdown().await;
    }
    b.end().await;
}

// Остановка ядра снимает загрузку, а сценарий — нет. Мутации: загрузка остановки не видит → висит; `kill_on_drop`
// → итога сценария нет; прерванное записано отказом → красный.
#[tokio::test]
async fn b32_core_stops_midway() {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let b = bed(move |out| {
        let _ = wait.recv();
        saved(out)
    }).await;
    b.press().await.unwrap();
    while b.fetched().is_empty() {
        tokio::task::yield_now().await;
    }
    soon(b.inst.clone().shutdown()).await;
    let v = b.r.json().await;
    assert_eq!((v.get("operation"), v.get("lastResult")), (None, None));
    assert!(!under(&b.r.d.join("root"), RUN_DIR).join(LOCK_FILE).exists(), "сценарий запущен");
    assert_eq!(b.refused().await.0, 503);
    drop(go);
    b.end().await;

    let mut b = bed(saved).await;
    b.result(&Outcome::done(NEW, 5));
    let mut tap = b.r.bus.tap();
    b.press().await.unwrap();
    b.script().await;
    assert_eq!(streamed(&mut tap, "update:progress"), [Value::Null; 0], "зрителей нет");
    soon(b.inst.clone().shutdown()).await;
    let run = under(&b.r.d.join("root"), RUN_DIR);
    let gone = flock::released(&run.join(LOCK_FILE)).unwrap();
    assert!(flock::holder(&run.join(LOCK_FILE)).unwrap().is_some(), "сценарий снят вместе с ядром");
    b.release();
    soon(gone).await.unwrap();
    assert_eq!(outcome::read(&run), Some(Outcome::done(NEW, 5)));
    b.end().await;
}

// Обрыв клиента, пока идёт проверка. Мутация: без `detached` → загрузки нет, красный.
#[tokio::test]
async fn b29_client_gone_does_not_stop_it() {
    let mut b = bed(|_| FakeReply::refused(10, "h: таймаут")).await;
    let press = b.r.updates.install(&b.inst, NEW.to_owned());
    assert!(tokio::time::timeout(std::time::Duration::ZERO, press).await.is_err());
    b.r.told("finished").await;
    assert_eq!(b.fetched().len(), 1);
    b.end().await;
}

// Прерванная установка видна, пока запись `opkg` не сойдётся с программой. Мутации: признак при равных версиях; без
// записи; во время обновления → красный.
#[tokio::test]
async fn incomplete_package() {
    let b = bed(saved).await;
    let seen = async || b.r.json().await.get("incomplete").cloned();
    assert_eq!(seen().await, None);
    for (v, want) in [(crate::VERSION, None), (NEW, Some(json!(true)))] {
        b.r.d.file("root/opt/lib/opkg/info/awgm.control", format!("Package: awgm\nVersion: {v}\n"));
        assert_eq!(seen().await, want);
    }
    b.r.updates.0.step(NEW, Step::Install, 0, 0);
    assert_eq!(seen().await, None);
    b.end().await;
}

// Место (B31): пакет без уже скачанного, прирост установленного, прежняя программа и запас; на ubifs распакованное
// пополам. Остатки прежних попыток убраны раньше подсчёта, пакет человека цел. Мутации: любое слагаемое убрано; ubifs не учтён; остатки целы;
// убран и пакет человека → красный.
#[test]
fn b31_room() {
    let d = crate::testutil::TmpDir::new("room");
    let e = Entry { version: NEW.into(), filename: "awgm_1.ipk".into(), size: 1000, installed_size: 900, sha256: "ab".repeat(32) };
    d.file("opt/lib/opkg/info/awgm.control", "Package: awgm\nInstalled-Size: 400\n");
    d.file("opt/bin/awgm-core", [0; 100]);
    std::fs::create_dir(d.join("proc")).unwrap();
    let part = PathBuf::from(format!("{}.abababababababab.part", package::path(&d, NEW).display()));
    d.file("opt/tmp/awgm_998_x.update.ipk", "x");
    let own = d.file("opt/tmp/awgm_998_x.ipk", "положил человек");
    std::fs::write(&part, [0; 300]).unwrap();
    std::fs::write(package::path(&d, NEW), "целый от прерванной попытки").unwrap();
    const FREE: u64 = 4 << 20;
    for (ubifs, need) in [(false, 700 + 600 + FREE), (true, 700 + 300 + FREE)] {
        assert_eq!(package::no_room(&d, &e, |_| Some((need, ubifs))), None);
        assert_eq!(package::no_room(&d, &e, |_| Some((need - 1, ubifs))), Some((need, need - 1)));
    }
    assert_eq!(package::no_room(&d, &e, |_| None), None);
    let mut left: Vec<_> = std::fs::read_dir(d.join("opt/tmp")).unwrap().map(|f| f.unwrap().path()).collect();
    left.sort();
    assert_eq!(left, [own, part]);
}
