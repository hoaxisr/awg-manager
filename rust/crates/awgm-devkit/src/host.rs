//! Процессы и порты машины, на которой идут тесты.

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use tokio::net::TcpSocket;

/// Процесс и строки его stderr — в канал, по мере появления.
pub fn spawn_lines(cmd: &mut Command) -> (Child, mpsc::Receiver<String>) {
    let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
    let (tx, lines) = mpsc::channel();
    let err = child.stderr.take().unwrap();
    // Читать до конца и без получателя: иначе процесс встанет на полной трубе.
    std::thread::spawn(move || BufReader::new(err).lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
    (child, lines)
}

/// Порт, свободный на `127.0.0.1`–`127.0.0.3`. Ниже тех, что ядро Linux раздаёт само: между выбором и занятием его не
/// возьмёт соседний тест. Проба не слушает: её копия у процесса, который сейчас запускает другой тест, порт не займёт.
pub fn free_port() -> u16 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let free = |a: SocketAddr| {
        let s = TcpSocket::new_v4().unwrap();
        s.set_reuseaddr(true).unwrap();
        s.bind(a).is_ok()
    };
    loop {
        let p = 20_000 + ((std::process::id() as usize + NEXT.fetch_add(1, Ordering::Relaxed)) % 10_000) as u16;
        if (1..=3).all(|n| free(([127, 0, 0, n], p).into())) {
            return p;
        }
    }
}
