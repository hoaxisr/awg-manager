use super::*;
use crate::testkit::{Act, Pki, Tmp, Validity, ok, pki, serve_once, serve_seq};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

mod interrupt;
mod network;
mod request;
mod resume;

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
