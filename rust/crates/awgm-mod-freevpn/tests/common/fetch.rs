//! Фейковый `awgm-fetch`: скрипт, которому через пару FIFO отвечает поток теста (в т.ч. с паузой и
//! обрывом). Один на интеграционные тесты и `src/api/tests.rs`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use awgm_devkit::{executable, pipe};
use serde_json::{Value, json};

/// Что сделал бы `awgm-fetch`.
#[derive(Clone)]
pub struct FakeReply {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
}

impl FakeReply {
    pub fn ok(status: u16, body: impl Into<String>) -> Self {
        let head = json!({"status": status, "headers": {}});
        Self { code: 0, stdout: format!("{head}\n{}", body.into()), stderr: String::new() }
    }
}

pub struct FetchServer {
    /// Исполняемый файл вместо `awgm-fetch`.
    pub script: PathBuf,
    calls: Arc<Mutex<Vec<Value>>>,
    wake_req: std::fs::File,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FetchServer {
    /// Скрипт, FIFO и ответы — в `dir`.
    pub fn start(dir: &Path, responder: impl Fn(&Value) -> FakeReply + Send + 'static) -> Self {
        let (req_fifo, resp_fifo) = (dir.join("req.fifo"), dir.join("resp.fifo"));
        let req_rw = pipe(&req_fifo);
        let wake_req = req_rw.try_clone().expect("clone req.fifo");
        let mut resp_rw = pipe(&resp_fifo);

        let script = dir.join("fake-fetch.sh");
        executable(
            &script,
            &format!(
                "#!/bin/sh\n\
                 IFS= read -r line\n\
                 printf '%s\\n' \"$line\" > '{}'\n\
                 IFS= read -r rdir < '{}'\n\
                 if [ -s \"$rdir/stderr\" ]; then cat \"$rdir/stderr\" >&2; fi\n\
                 if [ -s \"$rdir/stdout\" ]; then cat \"$rdir/stdout\"; fi\n\
                 IFS= read -r code < \"$rdir/code\"\n\
                 exit \"$code\"\n",
                req_fifo.display(),
                resp_fifo.display()
            ),
        );

        let calls = Arc::new(Mutex::new(Vec::new()));
        let calls_in = calls.clone();
        let replies = dir.join("replies");
        let worker = std::thread::spawn(move || {
            for (n, line) in BufReader::new(req_rw).lines().enumerate() {
                let Ok(line) = line else { break };
                if line == "__DONE__" {
                    break;
                }
                let req: Value = serde_json::from_str(&line).expect("HttpRequest JSON");
                calls_in.lock().unwrap().push(req.clone());
                let FakeReply { code, stdout, stderr } = responder(&req);
                let rdir = replies.join(n.to_string());
                std::fs::create_dir_all(&rdir).unwrap();
                for (name, text) in [("stdout", stdout), ("stderr", stderr), ("code", format!("{code}\n"))] {
                    std::fs::write(rdir.join(name), text).unwrap();
                }
                let _ = writeln!(resp_rw, "{}", rdir.display());
            }
        });
        Self { script, calls, wake_req, worker: Some(worker) }
    }

    pub fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for FetchServer {
    fn drop(&mut self) {
        let _ = self.wake_req.write_all(b"__DONE__\n");
        // При панике теста прогон не ждёт: обработчик может быть ещё заблокирован.
        if let (Some(worker), false) = (self.worker.take(), std::thread::panicking()) {
            worker.join().expect("поток FetchServer завершился с паникой");
        }
    }
}
