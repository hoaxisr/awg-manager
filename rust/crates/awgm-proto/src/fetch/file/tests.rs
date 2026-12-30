use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;

use awgm_devkit::{TmpDir, assert_reaped, within};
use tokio::sync::oneshot;

use super::*;

const LONG: Duration = Duration::from_secs(60);

fn request(d: &TmpDir) -> FileRequest {
    FileRequest {
        url: "https://h/a?k=1".to_owned(),
        out: d.join("out"),
        max: 9,
        sha256: Some("ab".repeat(32)),
        size: Some(3),
        headers: BTreeMap::new(),
        interface: None,
        dns: None,
    }
}

fn never() -> std::future::Pending<()> {
    std::future::pending()
}

#[tokio::test]
async fn request_reaches_stdin_and_success_leaves_file() {
    let d = TmpDir::new("fetch-file-ok");
    let out = d.join("out");
    let program = d.script(
        "fetch",
        &format!(
            "cat > '{}'; printf '%s\\n' \"$*\" > '{}'; echo 'done x 3'; printf abc > '{}'",
            d.join("stdin").display(),
            d.join("argv").display(),
            out.display()
        ),
    );
    let req = request(&d);
    file(&program, &req, LONG, never()).await.unwrap();
    let mut want = serde_json::to_vec(&req).unwrap();
    want.push(b'\n');
    assert_eq!(fs::read(d.join("stdin")).unwrap(), want);
    assert_eq!(fs::read_to_string(d.join("argv")).unwrap(), "file\n");
    assert_eq!(fs::read(out).unwrap(), b"abc");
}

// Мутации: не звать `watch`; кончить чтение на первой незнакомой строке → красный.
#[tokio::test]
async fn watched_hands_over_the_steps() {
    let d = TmpDir::new("fetch-file-steps");
    let program = d.script("fetch", "cat >/dev/null; printf 'download 1 3\\nnoise\\ndownload 3 3\\nverify\\n'");
    let mut seen = Vec::new();
    file_watched(&program, &request(&d), LONG, never(), |p| seen.push(p)).await.unwrap();
    assert_eq!(seen, [Progress::Download { done: 1, total: 3 }, Progress::Download { done: 3, total: 3 }, Progress::Verify]);
}

#[tokio::test]
async fn exit_code_names_the_reason() {
    let d = TmpDir::new("fetch-file-code");
    for (code, fail, reason) in [
        (2, Fail::Usage, "запрос отклонён"),
        (10, Fail::Download, "загрузка не удалась"),
        (11, Fail::Hash, "сумма не сошлась"),
        (13, Fail::NoSpace, "нет места"),
        (14, Fail::Tls, "сертификат узла не принят"),
        (1, Fail::Other, "сбой загрузчика"),
    ] {
        let program = d.script("fetch", &format!("cat >/dev/null; echo причина >&2; exit {code}"));
        let e = file(&program, &request(&d), LONG, never()).await.unwrap_err();
        assert!(matches!(e.kind, FileErrorKind::Failed { fail: f, status } if f == fail && status.code() == Some(code)), "{code}: {e:?}");
        assert_eq!((fail.reason(), e.stderr.as_slice()), (reason, "причина\n".as_bytes()));
    }
    let e = file(&d.join("none"), &request(&d), LONG, never()).await.unwrap_err();
    assert!(matches!(e.kind, FileErrorKind::Io(_)), "{e:?}");
}

/// Загрузчик с потомком, оба держат FIFO `alive` и висят. Второе значение — «запустился»,
/// третье — «писать в FIFO некому»: мертвы оба.
fn hanging(d: &TmpDir) -> (PathBuf, oneshot::Receiver<()>, oneshot::Receiver<()>) {
    let alive = d.fifo("alive");
    let program = d.script(
        "fetch",
        &format!(
            "echo причина >&2; echo $$ > '{}'; exec 3> '{}'; sleep 1000 & printf x >&3; wait",
            d.join("pid").display(),
            alive.display()
        ),
    );
    let ((started_tx, started), (ended_tx, ended)) = (oneshot::channel(), oneshot::channel());
    std::thread::spawn(move || {
        let mut read = fs::File::open(alive).unwrap();
        read.read_exact(&mut [0]).unwrap();
        let _ = started_tx.send(());
        read.read_to_end(&mut Vec::new()).unwrap();
        let _ = ended_tx.send(());
    });
    (program, started, ended)
}

/// Потомок мёртв, сам загрузчик ещё и подобран.
async fn gone(d: &TmpDir, ended: oneshot::Receiver<()>) {
    within("конец FIFO", ended).await.unwrap();
    assert_reaped(fs::read_to_string(d.join("pid")).unwrap().trim().parse().unwrap());
}

#[tokio::test]
async fn stop_leaves_no_process() {
    let d = TmpDir::new("fetch-file-stop");
    let (program, started, ended) = hanging(&d);
    let req = request(&d);
    let stop = async {
        let _ = started.await;
    };
    let e = within("file", file(&program, &req, LONG, stop)).await.unwrap_err();
    assert!(matches!(e.kind, FileErrorKind::Stopped), "{e:?}");
    gone(&d, ended).await;
}

#[tokio::test]
async fn overdue_leaves_no_process_and_keeps_stderr() {
    let d = TmpDir::new("fetch-file-late");
    let (program, _started, ended) = hanging(&d);
    let e = file(&program, &request(&d), Duration::from_secs(3), never()).await.unwrap_err();
    assert!(matches!(e.kind, FileErrorKind::Timeout), "{e:?}");
    assert_eq!(e.stderr, "причина\n".as_bytes());
    gone(&d, ended).await;
}
