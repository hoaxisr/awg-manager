//! Дескрипторы ядра (B18): предел поднимается при старте, а нехватка приёма не останавливает и цикла не крутит.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use awgm_devkit::{TmpDir, spawn_lines};

/// Срок-предохранитель ожиданий: зависание — провал, а не вечный тест.
const WAIT: Duration = Duration::from_secs(60);

/// `serve` с пределом дескрипторов `ulimit`; RCI принимает и молчит: старт канала ждёт, HTTP уже отвечает.
struct Core {
    child: Child,
    lines: mpsc::Receiver<String>,
    rci: TcpListener,
    _t: TmpDir,
}

impl Core {
    fn start(ulimit: &str) -> Core {
        let t = TmpDir::new("nofile");
        std::fs::create_dir_all(t.join("root/sys/class/net")).unwrap();
        let rci = TcpListener::bind("127.0.0.1:0").unwrap();
        let (child, lines) = spawn_lines(
            Command::new("sh")
                .args(["-c", &format!("ulimit {ulimit}; exec \"$0\" \"$@\""), env!("CARGO_BIN_EXE_awgm-core")])
                .args(["serve", "--listen", "127.0.0.1:0", "--rci", &rci.local_addr().unwrap().to_string(), "--data-dir"])
                .arg(t.join("data"))
                .arg("--sys-root")
                .arg(t.join("root")),
        );
        Core { child, lines, rci, _t: t }
    }

    /// Соединение за первым списком интерфейсов: дальше старт стоит, свои дескрипторы он уже взял.
    fn list_asked(&self) -> TcpStream {
        self.rci.set_nonblocking(true).unwrap();
        let mut got = None;
        until("ядро не спросило список", || {
            got = self.rci.accept().ok();
            got.is_some()
        });
        got.unwrap().0
    }

    /// Адрес из строки `HTTP:` и строки журнала до неё.
    fn addr(&self) -> (String, Vec<String>) {
        let mut seen = Vec::new();
        loop {
            let l = self.lines.recv_timeout(WAIT).unwrap_or_else(|_| panic!("нет строки HTTP: {seen:#?}"));
            if let Some(addr) = l.strip_prefix("I HTTP: ") {
                return (addr.to_owned(), seen);
            }
            seen.push(l);
        }
    }

    fn proc(&self, file: &str) -> String {
        format!("/proc/{}/{file}", self.child.id())
    }

    /// Занятые номера ниже предела: он — о номерах, а унаследованные от запустившего тесты бывают и выше.
    fn descriptors(&self, limit: usize) -> usize {
        let fds = std::fs::read_dir(self.proc("fd")).unwrap();
        fds.filter(|e| e.as_ref().unwrap().file_name().to_str().unwrap().parse::<usize>().unwrap() < limit).count()
    }

    /// `utime + stime`, в сотых секунды.
    fn cpu(&self) -> u64 {
        let stat = std::fs::read_to_string(self.proc("stat")).unwrap();
        let fields: Vec<&str> = stat.rsplit_once(") ").unwrap().1.split(' ').collect();
        fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let from = Instant::now();
    while !done() {
        assert!(from.elapsed() < WAIT, "{what}");
        thread::yield_now();
    }
}

fn ask(addr: &str, path: &str) -> TcpStream {
    let mut c = TcpStream::connect(addr).unwrap();
    c.set_read_timeout(Some(WAIT)).unwrap();
    c.write_all(format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes()).unwrap();
    c
}

// Потоки событий до готовности ядра ждут без срока: сами дескрипторов не вернут. Мутации: на отказе `accept` —
// сразу снова; конец приёма; без побудки концом соединения → красный.
#[test]
fn serve_survives_descriptor_shortage() {
    // Меньше, чем занято при старте (15) вместе с местами роутера: иначе приём ждал бы места, а не дескриптора.
    const LIMIT: usize = 32;
    let core = Core::start(&format!("-n {LIMIT}"));
    let (addr, said) = core.addr();
    assert!(said.iter().any(|l| l.starts_with("W ") && l.contains(&format!(" {LIMIT},")) && l.contains(" 960")), "{said:#?}");
    // Нехватка посреди старта кончает его отказом (скрипты хуков не встали) — здесь она после него.
    let _list = core.list_asked();
    let mut held: Vec<TcpStream> = (0..30).map(|_| ask(&addr, "/api/events")).collect();
    let mut waiting: Vec<TcpStream> = (0..50).map(|_| ask(&addr, "/api/health")).collect();
    until("дескрипторы не кончились", || core.descriptors(LIMIT) == LIMIT);
    let before = core.cpu();
    thread::sleep(Duration::from_secs(2));
    let spent = core.cpu() - before;
    assert!(spent < 20, "цикл крутится: {spent}");
    assert_eq!(core.descriptors(LIMIT), LIMIT);
    held.drain(..20);
    let mut got = [0; 12];
    waiting[0].read_exact(&mut got).unwrap();
    assert_eq!(&got, b"HTTP/1.1 200");
}

// Мутация: предел не поднимать → красный.
#[test]
fn serve_raises_soft_descriptor_limit() {
    let core = Core::start("-S -n 256");
    let (_, said) = core.addr();
    let limits = std::fs::read_to_string(core.proc("limits")).unwrap();
    let files: Vec<&str> = limits.lines().find_map(|l| l.strip_prefix("Max open files")).unwrap().split_whitespace().collect();
    assert_eq!(files[0], "960", "{limits}");
    assert!(!said.iter().any(|l| l.contains("дескриптор")), "{said:#?}");
}
