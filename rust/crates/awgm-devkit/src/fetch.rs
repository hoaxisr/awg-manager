//! Фейковый `awgm-fetch`: скрипт, которому через FIFO отвечает поток теста (в т.ч. с паузой и
//! обрывом).

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
#[cfg(feature = "rig")]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::{executable, pipe};

/// Что сделал бы `awgm-fetch`.
#[derive(Clone)]
pub struct FakeReply {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
}

impl FakeReply {
    pub fn ok(status: u16, body: impl Into<String>) -> Self {
        Self::with_headers(status, json!({}), body)
    }

    pub fn with_headers(status: u16, headers: Value, body: impl Into<String>) -> Self {
        let head = json!({"status": status, "headers": headers});
        Self { code: 0, stdout: format!("{head}\n{}", body.into()), stderr: String::new() }
    }

    /// Отказ с кодом выхода `code` и причиной в stderr.
    pub fn refused(code: u8, reason: &str) -> Self {
        Self { code, stdout: String::new(), stderr: format!("{reason}\n") }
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
        let (req_fifo, replies) = (dir.join("req.fifo"), dir.join("replies"));
        std::fs::create_dir(&replies).unwrap();
        let req_rw = pipe(&req_fifo);
        let wake_req = req_rw.try_clone().expect("clone req.fifo");

        let script = dir.join("fake-fetch.sh");
        // Клиента сняли раньше, чем он написал запрос: stdin закрыт пустым, отвечать не на что. Ответ у каждого
        // запроса свой (каталог по номеру процесса): ответ снятому не достанется следующему.
        executable(
            &script,
            &format!(
                "#!/bin/sh\n\
                 IFS= read -r line || [ -n \"$line\" ] || exit 1\n\
                 r='{}'/$$\n\
                 mkdir \"$r\" && mkfifo \"$r/ready\" || exit 1\n\
                 printf '%s %s\\n' $$ \"$line\" > '{}'\n\
                 IFS= read -r _ < \"$r/ready\"\n\
                 if [ -s \"$r/stderr\" ]; then cat \"$r/stderr\" >&2; fi\n\
                 if [ -s \"$r/stdout\" ]; then cat \"$r/stdout\"; fi\n\
                 IFS= read -r code < \"$r/code\"\n\
                 exit \"$code\"\n",
                replies.display(),
                req_fifo.display()
            ),
        );

        let calls = Arc::new(Mutex::new(Vec::new()));
        let calls_in = calls.clone();
        let worker = std::thread::spawn(move || {
            // Открыты до конца: у снятого читателя нет, а живой мог до чтения ещё не дойти.
            let mut ready = Vec::new();
            for line in BufReader::new(req_rw).lines() {
                let Ok(line) = line else { break };
                if line == "__DONE__" {
                    break;
                }
                let (pid, request) = line.split_once(' ').expect("номер процесса и запрос");
                let req: Value = serde_json::from_str(request).expect("HttpRequest JSON");
                calls_in.lock().unwrap().push(req.clone());
                let FakeReply { code, stdout, stderr } = responder(&req);
                let r = replies.join(pid);
                for (name, text) in [("stdout", stdout), ("stderr", stderr), ("code", format!("{code}\n"))] {
                    std::fs::write(r.join(name), text).unwrap();
                }
                let mut go = OpenOptions::new().read(true).write(true).open(r.join("ready")).unwrap();
                writeln!(go).unwrap();
                ready.push(go);
            }
        });
        Self { script, calls, wake_req, worker: Some(worker) }
    }

    /// На месте `awgm-fetch` модуля, который ещё не запущен.
    #[cfg(feature = "rig")]
    pub fn install(rig: &mut crate::rig::Rig, responder: impl Fn(&Value) -> (u16, String) + Send + 'static) -> Self {
        Self::install_replies(rig, move |req| {
            let (status, body) = responder(req);
            FakeReply::ok(status, body)
        })
    }

    /// [`install`](Self::install), который отвечает и заголовками, и отказами.
    #[cfg(feature = "rig")]
    pub fn install_replies(rig: &mut crate::rig::Rig, responder: impl Fn(&Value) -> FakeReply + Send + 'static) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let dir = rig.d.join(format!("fs-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&dir).unwrap();
        let server = Self::start(&dir, responder);
        rig.env.insert(awgm_proto::env::FETCH, server.script.to_string_lossy().into_owned());
        server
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    // Мутация: пустой stdin уходит обработчику → поток паникует: красный.
    #[test]
    fn fetch_server_survives_a_client_cut_before_its_request() {
        let dir = crate::TmpDir::new("fetch-cut");
        let server = FetchServer::start(&dir, |_| FakeReply::ok(200, ""));
        let status = Command::new(&server.script).stdin(Stdio::null()).status().unwrap();
        assert_eq!(status.code(), Some(1));
        assert_eq!(server.calls(), Vec::<Value>::new());
    }

    // Мутация: каталог ответа один на всех → второму достаётся ответ снятого: красный.
    #[test]
    fn fetch_server_reply_of_a_cut_client_goes_to_nobody() {
        let dir = crate::TmpDir::new("fetch-stale");
        let (got_tx, got) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        let server = FetchServer::start(&dir, move |req| {
            if req["n"] == 1 {
                got_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            }
            FakeReply::ok(200, req["n"].to_string())
        });
        let ask = |n: u8| {
            let mut child = Command::new(&server.script).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            writeln!(child.stdin.take().unwrap(), "{}", json!({"n": n})).unwrap();
            child
        };
        let mut cut = ask(1);
        got.recv().unwrap();
        cut.kill().unwrap();
        cut.wait().unwrap();
        go.send(()).unwrap();
        let out = ask(2).wait_with_output().unwrap();
        assert!(out.stdout.ends_with(b"\n2"), "{}", String::from_utf8_lossy(&out.stdout));
    }
}
