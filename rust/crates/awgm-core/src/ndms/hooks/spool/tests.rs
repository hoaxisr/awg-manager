use super::*;
use crate::ndms::hooks::HookKind;
use crate::testutil::{TmpDir, ino};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

/// Читатель со своим замком.
fn spawn_reader(d: PathBuf) -> io::Result<(SpoolReader, mpsc::Receiver<Hook>)> {
    spawn_reader_with(d, SPOOL_CAP)
}

fn spawn_reader_with(d: PathBuf, cap: u64) -> io::Result<(SpoolReader, mpsc::Receiver<Hook>)> {
    super::spawn_reader_with(Arc::new(SpoolLock::take(d)?), cap)
}

fn append(p: &Path, s: &str) {
    let mut f = std::fs::OpenOptions::new().append(true).create(true).open(p).unwrap();
    f.write_all(s.as_bytes()).unwrap();
}

async fn recv(rx: &mut mpsc::Receiver<Hook>) -> Hook {
    awgm_devkit::within("нет Hook", rx.recv()).await.expect("канал закрыт")
}

/// Ничего не пришло за 200 мс реального времени (inotify — настоящий, время не подменяем).
async fn silent(rx: &mut mpsc::Receiver<Hook>) {
    if let Ok(h) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
        panic!("лишний Hook: {h:?}");
    }
}

fn line(id: &str) -> String {
    format!("type=iflayerchanged&id={id}&system_name=nwg0&layer=conf&level=running&address=&t=12.5\n")
}

// Причина без пути не говорит, что чинить. Мутация: без `map_err` в `take` → пути нет, красный.
#[test]
fn spool_lock_error_names_path() {
    let t = TmpDir::new("lock-path");
    std::fs::write(t.join("run"), "x").unwrap();
    for d in ["run", "run/awgm-core"] {
        let e = SpoolLock::take(t.join(d).join("spool")).map(drop).unwrap_err();
        assert!(e.to_string().starts_with(&format!("{}: ", t.join(d).display())), "{e}");
    }
}

#[tokio::test]
async fn rci_b13_empty_and_garbage_lines_skipped() {
    let t = TmpDir::new("garbage");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader(d.clone()).unwrap();
    // Стартовый drain прошёл: дальше строки приходят только по событию inotify.
    silent(&mut rx).await;
    let f = d.join(SPOOL_FILE);
    let mut bytes = b"\n\ngarbage\ntype=bogus&id=Z\n\xff\xfe&=\n".to_vec();
    bytes.extend_from_slice(line("Good").as_bytes());
    std::fs::OpenOptions::new().append(true).open(&f).unwrap().write_all(&bytes).unwrap();
    assert_eq!(recv(&mut rx).await.id, "Good");
    silent(&mut rx).await;
    r.stop().await;
}

#[tokio::test]
async fn rci_b13_partial_line_buffered() {
    let t = TmpDir::new("partial");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader(d.clone()).unwrap();
    let f = d.join(SPOOL_FILE);
    let full = "type=ifipchanged&id=Wireguard3&system_name=nwg3&layer=ipv6&level=running&address=fe80::3%br0&t=7\n";
    let (a, b) = full.split_at(40);
    append(&f, a);
    silent(&mut rx).await;
    append(&f, b);
    let h = recv(&mut rx).await;
    assert_eq!(
        h,
        Hook {
            kind: HookKind::IfIpChanged,
            id: "Wireguard3".into(),
            system_name: "nwg3".into(),
            layer: "ipv6".into(),
            level: "running".into(),
            address: "fe80::3%br0".into(),
        }
    );
    silent(&mut rx).await;
    r.stop().await;
}

#[tokio::test]
async fn rci_b13_rotation_keeps_lines_of_writer_on_old_fd() {
    let t = TmpDir::new("rotate");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader_with(d.clone(), 64).unwrap();
    let f = d.join(SPOOL_FILE);
    let old = d.join(format!("{SPOOL_FILE}.1"));
    let first_ino = ino(&f);
    // Писатель A держит дескриптор старого файла, как скрипт посреди `>>`.
    let mut a = std::fs::OpenOptions::new().append(true).open(&f).unwrap();
    a.write_all(line("First").as_bytes()).unwrap(); // > cap: читатель ротирует
    assert_eq!(recv(&mut rx).await.id, "First");
    for _ in 0..200 {
        if old.exists() && f.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(ino(&old), first_ino, "ndm-hooks.1 — прежний файл");
    assert_ne!(ino(&f), first_ino, "ndm-hooks — новый inode, а не усечённый старый");
    a.write_all(line("OldFd").as_bytes()).unwrap();
    append(&f, &line("NewFile"));
    let mut got = vec![recv(&mut rx).await.id, recv(&mut rx).await.id];
    got.sort();
    assert_eq!(got, ["NewFile", "OldFd"]);
    silent(&mut rx).await;
    r.stop().await;
}

#[tokio::test]
async fn rci_b13_reader_starts_at_end() {
    let t = TmpDir::new("end");
    let d = t.join("hooks");
    std::fs::create_dir(&d).unwrap();
    append(&d.join(SPOOL_FILE), &line("Before"));
    let (r, mut rx) = spawn_reader(d.clone()).unwrap();
    // Стартовый drain прошёл и ничего не отдал; «After» может прийти только по inotify.
    silent(&mut rx).await;
    append(&d.join(SPOOL_FILE), &line("After"));
    assert_eq!(recv(&mut rx).await.id, "After");
    silent(&mut rx).await;
    r.stop().await;
}

#[tokio::test]
async fn rci_b13_stop_removes_spool_dir() {
    let t = TmpDir::new("stop");
    let d = t.join("hooks");
    let (r, _rx) = spawn_reader(d.clone()).unwrap();
    assert!(d.join(SPOOL_FILE).exists());
    r.stop().await;
    assert!(!d.exists());
}

/// Стенд: после остановки оставался пустой `/var/run/awgm-core`. Каталог над spool — наш:
/// снимается, если пуст; чужое в нём остаётся вместе с каталогом; выше не поднимаемся.
#[tokio::test]
async fn rci_b13_stop_removes_empty_spool_parent() {
    let t = TmpDir::new("stop-parent");
    let root = t.join("awgm-core");
    let (r, _rx) = spawn_reader(root.join("hooks")).unwrap();
    // Там же `core.sock`. Мутация: 0755 → красный.
    assert_eq!(std::fs::metadata(&root).unwrap().permissions().mode() & 0o7777, 0o700);
    r.stop().await;
    assert!(!root.exists(), "пустой каталог над spool остался");
    assert!(t.exists(), "снесён каталог выше нашего");

    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("foreign"), b"x").unwrap();
    let (r, _rx) = spawn_reader(root.join("hooks")).unwrap();
    drop(r);
    assert!(!root.join("hooks").exists());
    assert_eq!(std::fs::read(root.join("foreign")).unwrap(), b"x", "чужой файл тронут");
}

/// Замок взят на иноде, который уже не лежит по пути (каталог снесли и создали заново
/// между open и flock): такой замок никого не исключает — отказ.
// Мутация: без сверки инода → Ok, красный.
#[test]
fn rci_b13_lock_on_replaced_dir_refused() {
    let t = TmpDir::new("lock-stale");
    let d = t.join("run");
    std::fs::create_dir(&d).unwrap();
    let f = File::open(&d).unwrap();
    std::fs::remove_dir(&d).unwrap();
    std::fs::create_dir(&d).unwrap();
    let e = locked_at(f, &d).expect_err("замок на старом иноде принят");
    assert!(e.to_string().contains("заменён"), "{e}");
    assert!(locked_at(File::open(&d).unwrap(), &d).is_ok());
}

/// M-6: каталог над spool, существовавший до старта, — не наш: остановка его не снимает,
/// даже пустой.
// Мутация: снос родителя без отметки «создан здесь» → красный.
#[tokio::test]
async fn rci_b13_stop_keeps_preexisting_spool_parent() {
    let t = TmpDir::new("keep-parent");
    let root = t.join("run");
    std::fs::create_dir(&root).unwrap();
    let (r, _rx) = spawn_reader(root.join("hooks")).unwrap();
    r.stop().await;
    assert!(!root.join("hooks").exists());
    assert!(root.is_dir(), "снят каталог, который создал не читатель");
}

/// I-1: второй читатель того же spool (`ndms watch` рядом с `serve`) отказывает на старте
/// и ничего не трогает: первый читает дальше, каталог на месте.
// Мутация: без flock → второй стартует, красный.
#[tokio::test]
async fn rci_b13_second_reader_refused_first_keeps_reading() {
    let t = TmpDir::new("second");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader(d.clone()).unwrap();
    let e = spawn_reader(d.clone()).err().expect("второй читатель стартовал");
    assert!(e.to_string().contains("занят другим процессом awgm-core"), "{e}");
    assert!(d.join(SPOOL_FILE).exists(), "каталог spool снят вторым");
    append(&d.join(SPOOL_FILE), &line("Still"));
    assert_eq!(recv(&mut rx).await.id, "Still");
    r.stop().await;
    // Остановленный отпускает spool: следующий стартует.
    let (r, _rx) = spawn_reader(d.clone()).unwrap();
    r.stop().await;
}

/// M-7: каталог снесли и тут же создали заново (до пробуждения читателя): watch остался на
/// старом иноде, событий больше не будет — читатель обязан кончиться по событию сноса,
/// а не по `exists()` (новый каталог есть).
async fn closed(r: SpoolReader, mut rx: mpsc::Receiver<Hook>) {
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), rx.recv()).await, Ok(None), "канал не закрылся");
    r.stop().await;
}

// Мутация: проверка `exists()` вместо маски события → канал не закрывается, красный.
#[tokio::test]
async fn rci_b13_spool_dir_recreated_ends_reader() {
    let t = TmpDir::new("recreated-dir");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader(d.clone()).unwrap();
    silent(&mut rx).await;
    // Без await между шагами: читатель просыпается уже при новом каталоге.
    std::fs::remove_dir_all(&d).unwrap();
    std::fs::create_dir(&d).unwrap();
    closed(r, rx).await;
}

/// Go TestSpool_OrderPreserved: порядок строк файла = порядок Hook, много строк подряд
/// (больше ёмкости канала — читатель ждёт потребителя, строки ждут в файле).
#[tokio::test]
async fn rci_b13_spool_order_preserved() {
    let t = TmpDir::new("order");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader(d.clone()).unwrap();
    let f = d.join(SPOOL_FILE);
    let n = HOOKS_CAP * 3;
    for i in 0..n {
        append(&f, &line(&format!("I{i}")));
    }
    for i in 0..n {
        assert_eq!(recv(&mut rx).await.id, format!("I{i}"));
    }
    silent(&mut rx).await;
    r.stop().await;
}

/// Go TestSpool_RotationNotBlockedByPartial: недописанная строка не держит ротацию.
#[tokio::test]
async fn rci_b13_rotation_not_blocked_by_partial_line() {
    let t = TmpDir::new("rot-partial");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader_with(d.clone(), 1 << 10).unwrap();
    let f = d.join(SPOOL_FILE);
    append(&f, &format!("type=ifcreated&id={}", "A".repeat(2 << 10)));
    let old = d.join(format!("{SPOOL_FILE}.1"));
    for _ in 0..200 {
        if old.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(old.exists(), "ротации не было: недописанная строка держит её");
    append(&f, &line("After"));
    assert_eq!(recv(&mut rx).await.id, "After");
    silent(&mut rx).await;
    r.stop().await;
}

/// Go TestSpool_RotateFailureWarnedOnce: отказ ротации не останавливает чтение текущего
/// файла; после снятия препятствия ротация проходит.
#[tokio::test]
async fn rci_b13_rotation_failure_keeps_reading() {
    let t = TmpDir::new("rot-fail");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader_with(d.clone(), 1).unwrap();
    let f = d.join(SPOOL_FILE);
    let old = d.join(format!("{SPOOL_FILE}.1"));
    // Непустой каталог на месте `.1` — rename файла поверх него отказывает.
    std::fs::create_dir_all(old.join("x")).unwrap();
    for i in 0..5 {
        append(&f, &line(&format!("I{i}")));
        assert_eq!(recv(&mut rx).await.id, format!("I{i}"));
    }
    std::fs::remove_dir_all(&old).unwrap();
    append(&f, &line("I5"));
    assert_eq!(recv(&mut rx).await.id, "I5");
    for _ in 0..200 {
        if old.is_file() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(old.is_file(), "ротация после снятия препятствия не прошла");
    r.stop().await;
}

/// Журнал отказа ротации — один раз на серию отказов (флаг `rotate_warned`, им гейтится
/// eprintln); успешная ротация флаг сбрасывает.
#[test]
fn rci_b13_rotation_failure_warned_once() {
    let d = TmpDir::new("rot-warn");
    let path = d.join(SPOOL_FILE);
    let (tx, _rx) = mpsc::channel(1);
    let mut r = Reader { dir: d.to_path_buf(), path: path.clone(), cap: 1, cur: Some(SpoolFile::new(open_spool(&path).unwrap(), 0)), prev: None, rotate_warned: false, tx };
    let old = d.join(format!("{SPOOL_FILE}.1"));
    std::fs::create_dir_all(old.join("x")).unwrap();
    let warned = (0..5).filter(|_| r.rotate()).count();
    assert_eq!(warned, 1, "предупреждений за серию отказов");
    assert!(r.prev.is_none(), "отказ сменил состояние");
    std::fs::remove_dir_all(&old).unwrap();
    assert!(!r.rotate());
    assert!(r.prev.is_some() && old.is_file());
    // Новая серия отказов — снова одно предупреждение.
    std::fs::remove_file(&old).unwrap();
    std::fs::create_dir_all(old.join("x")).unwrap();
    let warned = (0..3).filter(|_| r.rotate()).count();
    assert_eq!(warned, 1, "после успешной ротации");
}

/// §6: порванная запись без `\n` не растит буфер без границы и не съедает следующую строку.
#[test]
fn rci_b13_oversized_partial_line_dropped() {
    let mut sf = SpoolFile::new(File::open("/dev/null").unwrap(), 0);
    for _ in 0..40 {
        sf.buf.extend_from_slice(&[b'x'; 4096]);
        assert!(take_lines(&mut sf).is_empty());
        assert!(sf.buf.len() <= MAX_PENDING_LINE);
    }
    sf.buf.extend_from_slice(format!("&type=ifcreated&id=Tail\n{}", line("Next")).as_bytes());
    let got = take_lines(&mut sf);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "Next");
    assert!(sf.buf.is_empty() && !sf.skip);
}

#[tokio::test]
async fn rci_b13_drop_removes_spool_dir() {
    let t = TmpDir::new("drop");
    let d = t.join("hooks");
    let (r, _rx) = spawn_reader(d.clone()).unwrap();
    assert!(d.exists());
    drop(r);
    assert!(!d.exists());
}

#[tokio::test]
async fn rci_b13_spool_dir_removed_ends_reader() {
    let t = TmpDir::new("gone");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader(d.clone()).unwrap();
    silent(&mut rx).await;
    std::fs::remove_dir_all(&d).unwrap();
    closed(r, rx).await;
}

/// Файл удалён, каталог остался, скрипт тут же дописал строку в новый файл: удаление,
/// создание и запись приходят одной пачкой событий — строка обязана прийти без
/// следующего события (новый файл открывается в том же проходе).
#[tokio::test]
async fn rci_b13_recreated_spool_file_read_at_once() {
    let t = TmpDir::new("recreate");
    let d = t.join("hooks");
    let (r, mut rx) = spawn_reader(d.clone()).unwrap();
    silent(&mut rx).await;
    // Без await между шагами: задача читателя не успевает проснуться, события копятся.
    std::fs::remove_file(d.join(SPOOL_FILE)).unwrap();
    append(&d.join(SPOOL_FILE), &line("Recreated"));
    assert_eq!(recv(&mut rx).await.id, "Recreated");
    silent(&mut rx).await;
    r.stop().await;
}

/// Снос в два шага с паузой (файлы, затем каталог) — как чужой `rm -rf`, между шагами
/// которого читатель успел проснуться: удалённые файлы (текущий и `.1`) должны быть отпущены, иначе
/// открытый дескриптор держит каталог и IN_DELETE_SELF не приходит.
#[tokio::test]
async fn rci_b13_spool_file_then_dir_removed_ends_reader() {
    let t = TmpDir::new("gone2");
    let d = t.join("hooks");
    // cap мал: первая строка ротирует файл, и открытыми оказываются оба — `.1` и новый.
    let (r, mut rx) = spawn_reader_with(d.clone(), 64).unwrap();
    append(&d.join(SPOOL_FILE), &line("First"));
    assert_eq!(recv(&mut rx).await.id, "First");
    silent(&mut rx).await;
    assert!(d.join(format!("{SPOOL_FILE}.1")).exists());
    std::fs::remove_file(d.join(SPOOL_FILE)).unwrap();
    std::fs::remove_file(d.join(format!("{SPOOL_FILE}.1"))).unwrap();
    silent(&mut rx).await;
    std::fs::remove_dir(&d).unwrap();
    closed(r, rx).await;
}
