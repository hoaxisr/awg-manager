use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::sync::mpsc::{Receiver, Sender};

use awgm_devkit::{TmpDir, assert_reaped};

use super::*;

const SECRET: &str = "тайна";

#[derive(Debug, PartialEq)]
enum Said {
    /// Строка на печать и совпала ли она на деле с `готов`.
    Line(String, bool),
    Ended,
}

/// Скрипт с телом `body`: процесс и всё, что он сказал владельцу.
fn start(dir: &TmpDir, body: &str) -> (Process, Receiver<Said>) {
    let (tx, said) = mpsc::channel();
    let end: Sender<Said> = tx.clone();
    let line = move |l: &Line<'_>| tx.send(Said::Line(l.to_string(), l.is(|raw| raw == "тайна готова"))).unwrap();
    let command = Command::new(dir.script("run", body));
    let process = Process::spawn("run", command, SECRET.to_owned(), line, move || end.send(Said::Ended).unwrap());
    (process.unwrap(), said)
}

fn line(text: &str) -> Said {
    Said::Line(text.to_owned(), false)
}

// Мутации: не вырезать секрет; сверять строку после вырезания; не читать stdout; `ended` до последней строки →
// красный. Дважды `ended` не позвать: он `FnOnce`.
#[test]
fn child_lines_come_without_the_secret_and_the_end_comes_last() {
    let dir = TmpDir::new("child-lines");
    let (process, said) = start(&dir, "echo 'тайна готова'\necho 'ключ тайна' >&2\nprintf конец\nexit 7");
    let pid = process.id();
    assert_eq!(process.wait().unwrap().code(), Some(7));
    assert_reaped(pid);
    let want = [Said::Line("*** готова".into(), true), line("ключ ***"), line("конец"), Said::Ended];
    assert_eq!(said.try_iter().collect::<Vec<_>>(), want);
}

// Мутация: сразу SIGKILL вместо SIGTERM → красный.
#[test]
fn child_shutdown_asks_first() {
    let dir = TmpDir::new("child-term");
    let (process, said) = start(&dir, "trap 'echo просят; exit 3' TERM\necho готов\nwhile :; do sleep 1 >/dev/null 2>&1 & wait $!; done");
    let pid = process.id();
    assert_eq!(said.recv(), Ok(line("готов")));
    assert_eq!(process.shutdown().unwrap().code(), Some(3));
    assert_reaped(pid);
    assert_eq!(said.try_iter().collect::<Vec<_>>(), [line("просят"), Said::Ended]);
}

// Мутации: не слать SIGKILL → процесс доживает до своего кода 0: красный; ждать вывода, который держит потомок
// → `Ended` к возврату уже есть: красный.
#[test]
fn child_that_ignores_sigterm_is_killed() {
    let dir = TmpDir::new("child-kill");
    let (process, said) = start(&dir, "trap '' TERM; sleep 30 & echo готов; wait; exit 0");
    let pid = process.id();
    assert_eq!(said.recv(), Ok(line("готов")));
    assert_eq!(process.shutdown().unwrap().signal(), Some(libc::SIGKILL));
    assert_reaped(pid);
    assert_eq!(said.try_iter().collect::<Vec<_>>(), []);
}

// Мутации: обрезанную строку не дочищать; чистить и короткую; забыть о разрезанном символе; резать по первому
// совпавшему началу, а не по длинному → красный.
#[test]
fn child_line_cut_inside_the_secret_shows_none_of_it() {
    let pad = "x".repeat(lines::MAX_LINE - 4);
    assert_eq!(redacted(&format!("{pad}abab"), "ababc"), format!("{pad}***"));
    assert_eq!(redacted(&format!("{pad}ab\u{fffd}"), "abя"), format!("{pad}***"));
    assert_eq!(redacted(&format!("{pad}конец"), "abc"), format!("{pad}конец"));
    assert_eq!(redacted("короткая ab", "abc"), "короткая ab");
}

// Мутация: `Drop` ничего не делает → конца не приходит: красный (по сроку).
#[test]
fn child_dropped_by_its_owner_is_stopped() {
    let dir = TmpDir::new("child-drop");
    let (process, said) = start(&dir, "echo готов; exec sleep 60");
    assert_eq!(said.recv(), Ok(line("готов")));
    drop(process);
    assert_eq!(said.recv_timeout(Duration::from_secs(30)), Ok(Said::Ended));
}

// Мутация: отказ без пути программы → красный.
#[test]
fn child_that_cannot_start_names_the_program() {
    let dir = TmpDir::new("child-none");
    let refused = Process::spawn("run", Command::new(dir.join("нет-такого")), String::new(), |_| {}, || {});
    assert!(refused.unwrap_err().to_string().contains("нет-такого"));
}

// Мутации: не снимать прежний файл → права прежние; не 0600 → красный.
#[test]
fn child_config_is_private_whatever_lay_there() {
    let dir = TmpDir::new("child-conf");
    let path = dir.file("c.conf", "прежний и длиннее нового");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    write_config(&path, "новый").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "новый");
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
}
