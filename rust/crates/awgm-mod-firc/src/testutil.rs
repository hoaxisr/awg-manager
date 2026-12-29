//! Фейковые ответы `GET/POST/DELETE /exclusive` и сторона `fircd` для тестов FIRC.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use awgm_devkit::TmpDir;

use awgm_proto::testkit::FakeCore;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

/// Типовой каталог тестового корня FIRC и run-dir (общий для lib- и bin-тестов).
#[allow(dead_code)]
pub(crate) fn layout(d: &TmpDir) {
    for rel in [
        "root/opt/lib/opkg/info",
        "root/opt/bin",
        "root/opt/etc/firc",
        "root/opt/etc/init.d",
        "run",
        "data",
    ] {
        fs::create_dir_all(d.join(rel)).unwrap();
    }
}

/// Метаданные установленного пакета `firc` под корнем.
pub(crate) fn write_control(root: &Path, version: &str) {
    let info = root.join("opt/lib/opkg/info");
    fs::create_dir_all(&info).unwrap();
    fs::write(info.join("firc.control"), format!("Package: firc\nVersion: {version}\n")).unwrap();
}

/// Тело ответа `GET /exclusive` с указанным держателем группы.
pub(crate) fn exclusive_body(holder: &Option<String>) -> Value {
    match holder {
        Some(name) => json!({"group": "routing", "holder": name}),
        None => json!({"group": "routing"}),
    }
}

/// Фейковые `GET/POST/DELETE /exclusive` с общим держателем группы. `delete_fail`
/// заставляет `DELETE` вернуть указанный HTTP-код, не освобождая право.
pub(crate) fn exclusive_rules(
    fake: &FakeCore,
    holder: Arc<Mutex<Option<String>>>,
    delete_fail: Option<Arc<Mutex<Option<u16>>>>,
) {
    fake.rule("GET", "/exclusive", 200, exclusive_body(&holder.lock().unwrap()));
    let f = fake.clone();
    let h = Arc::clone(&holder);
    fake.on("POST", "/exclusive", move |_| {
        let mut guard = h.lock().unwrap();
        let (status, body) = match guard.as_deref() {
            None => {
                *guard = Some("firc".to_owned());
                (204, json!(null))
            }
            Some("firc") => (204, json!(null)),
            Some(name) => {
                let mut body = json!({"code": "conflict", "message": format!("включён модуль {name}")});
                if name == "shoes" {
                    body["details"] = json!({"holder": name});
                }
                (409, body)
            }
        };
        f.rule("GET", "/exclusive", 200, exclusive_body(&guard));
        f.rule("POST", "/exclusive", status, body);
    });
    let f = fake.clone();
    let h = Arc::clone(&holder);
    fake.on("DELETE", "/exclusive", move |_| {
        if let Some(fail) = &delete_fail
            && let Some(status) = *fail.lock().unwrap()
        {
            f.rule(
                "DELETE",
                "/exclusive",
                status,
                json!({"code": "internal", "message": "delete failed"}),
            );
            return;
        }
        *h.lock().unwrap() = None;
        f.rule("GET", "/exclusive", 200, exclusive_body(&None));
        f.rule("DELETE", "/exclusive", 204, json!(null));
    });
    fake.rule("DELETE", "/exclusive", 204, json!(null));
}

/// Ждёт `ready` без опроса: проверяет сразу и после каждого `POST /events` ядру.
pub(crate) async fn wait_until(fake: &FakeCore, ready: impl Fn() -> bool) -> bool {
    let event = Arc::new(tokio::sync::Notify::new());
    let hook = Arc::clone(&event);
    fake.on("POST", "/events", move |_| hook.notify_one());
    awgm_devkit::within("ожидание события", async {
        while !ready() {
            event.notified().await;
        }
    })
    .await;
    true
}

/// Поток уведомлений `fircd` (B42).
pub(crate) const CHANGES: &str = "/api/v1/system/changes";

/// Сторона `fircd`: дождаться запроса к `path` и прочитать его заголовки; прочие запросы оборваны.
pub(crate) async fn accept(fircd: &UnixListener, path: &str) -> UnixStream {
    awgm_devkit::within(path, async {
        loop {
            let (mut s, _) = fircd.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                assert!(s.read_buf(&mut head).await.unwrap() > 0, "запрос оборван");
            }
            if String::from_utf8(head).unwrap().split(' ').nth(1) == Some(path) {
                return s;
            }
        }
    })
    .await
}

/// [`accept`] и начало ответа `text/event-stream`.
pub(crate) async fn accept_stream(fircd: &UnixListener, path: &str) -> UnixStream {
    let mut s = accept(fircd, path).await;
    s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n").await.unwrap();
    s
}
