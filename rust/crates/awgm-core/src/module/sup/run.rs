//! Один прогон процесса модуля: что о нём известно и чем он кончился.

use super::*;

/// Процесс модуля этого запуска или хук его удаления.
pub(super) struct Run {
    pub(super) child: Child,
    pub(super) pid: i32,
    pub(super) chld: Signal,
    pub(super) err: pipe::Receiver,
    pub(super) err_open: bool,
    /// Недочитанная строка stderr; `skip` — строка уже отрезана, ждём `\n`.
    pub(super) line: Vec<u8>,
    pub(super) skip: bool,
    pub(super) ready: bool,
    pub(super) deadline: Option<Instant>,
    pub(super) stop: Option<Stop>,
    /// `POST /blocked` этого запуска и чем зависимость уже выполнена (`None` — ещё нет).
    pub(super) blocked: Option<(Dep, Option<Met>)>,
    /// Хук удаления и кто ждёт его итога; `None` — сам модуль. Состояния модуля хук не меняет:
    /// `/ready` от него не считается, `/blocked` и код 69 до ожидания не доходят (`on_exit`).
    pub(super) hook: Option<Vec<oneshot::Sender<Result<(), HookError>>>>,
}

/// Чем выполнена зависимость.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Met {
    /// Прочитанным на `POST /blocked` состоянием: запуск по нему — один на зависимость (`Owner::spent`).
    State,
    /// Событием о ней.
    Event,
}

/// Проверка «туннель поднят» в полёте.
pub(super) struct Check {
    pub(super) dep: Dep,
    pub(super) by: Met,
    /// Повод, пришедший за время полёта: ответ мог быть прочитан до него — проверить ещё раз.
    pub(super) again: Option<Met>,
}

pub(super) enum RunEv {
    Chld,
    Stderr,
    Deadline,
    Kill,
}

impl Run {
    pub(super) async fn next(&mut self) -> RunEv {
        let now = Instant::now();
        let (deadline, kill) = (self.deadline, self.stop.as_ref().and_then(|s| s.kill_at));
        tokio::select! {
            _ = self.chld.recv() => RunEv::Chld,
            _ = self.err.readable(), if self.err_open => RunEv::Stderr,
            _ = sleep_until(deadline.unwrap_or(now)), if deadline.is_some() => RunEv::Deadline,
            _ = sleep_until(kill.unwrap_or(now)), if kill.is_some() => RunEv::Kill,
        }
    }

    /// Полные строки из куска stderr; строка не длиннее `STDERR_LINE_MAX`.
    pub(super) fn feed(&mut self, mut b: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        while !b.is_empty() {
            let nl = b.iter().position(|&c| c == b'\n');
            let (seg, end) = match nl {
                Some(i) => (&b[..i], true),
                None => (b, false),
            };
            b = nl.map_or(&[][..], |i| &b[i + 1..]);
            if self.skip {
                self.skip = !end;
                continue;
            }
            let room = STDERR_LINE_MAX - self.line.len();
            self.line.extend_from_slice(&seg[..seg.len().min(room)]);
            if seg.len() > room || end {
                out.push(text(std::mem::take(&mut self.line)));
                self.skip = seg.len() > room && !end;
            }
        }
        out
    }

    /// После выхода лидера: всё, что он записал, уже в трубе — дочитать без ожидания (не
    /// больше, чем в трубе сейчас: сбежавший из группы писатель не задержит), и хвост без `\n`.
    pub(super) fn drain(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let mut left = if self.err_open { buffered(&self.err) } else { 0 };
        let mut buf = [0u8; STDERR_LINE_MAX];
        while left > 0 {
            // `try_read` tokio отвечает `WouldBlock` по кэшу готовности, не спросив ядро: байты
            // в трубе уже есть, читаем дескриптор напрямую (он неблокирующий).
            let want = left.min(STDERR_LINE_MAX);
            // SAFETY: запись не больше `want` байт в живой `buf`; дескриптор жив (`self.err`).
            let n = unsafe { libc::read(self.err.as_raw_fd(), buf.as_mut_ptr().cast(), want) };
            let Ok(n @ 1..) = usize::try_from(n) else { break };
            left -= n.min(left);
            out.extend(self.feed(&buf[..n]));
        }
        if !self.skip && !self.line.is_empty() {
            out.push(text(std::mem::take(&mut self.line)));
        }
        out
    }
}

pub(super) fn push_tail(tail: &mut std::collections::VecDeque<String>, line: String) {
    if tail.len() == STDERR_TAIL {
        tail.pop_front();
    }
    tail.push_back(line);
}

/// Байты строки — текст с заменой не-UTF-8; замена может удлинить строку, граница — по
/// символу.
pub(in crate::module) fn text(b: Vec<u8>) -> String {
    let mut s = String::from_utf8_lossy(&b).into_owned();
    let mut n = s.len().min(STDERR_LINE_MAX);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.truncate(n);
    s
}

/// Байт в трубе сейчас (`FIONREAD`); отказ — 0.
fn buffered(r: &pipe::Receiver) -> usize {
    let mut n: libc::c_int = 0;
    // SAFETY: FIONREAD пишет один `int` по переданному указателю; дескриптор жив (`r`).
    let rc = unsafe { libc::ioctl(r.as_raw_fd(), libc::FIONREAD, &mut n) };
    if rc == 0 { usize::try_from(n).unwrap_or(0) } else { 0 }
}

/// Процесс вышел (зомби) — без подбора. Отказ `waitid` (процесса нет среди детей) — тоже
/// «вышел»: дальше `reap` даст статус или его отсутствие.
pub(super) fn exited(pid: i32) -> bool {
    // SAFETY: `siginfo_t` — POD, нули — допустимое значение; ядро заполняет его в `waitid`.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: указатель на живой `info`; WNOWAIT оставляет процесс неподобранным.
    let rc = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
    // SAFETY: после успешного `waitid` поле `si_pid` определено (0 — состояние не менялось).
    rc != 0 || unsafe { info.si_pid() } != 0
}

/// Подбор процесса и снятие pid из реестра — под одним замком: между ними `Modules::pid`
/// не прочитает номер, который ядро могло выдать заново.
pub(super) fn reap(child: &mut Child, sh: &Mutex<Shared>) -> Option<ExitStatus> {
    let mut s = lock(sh);
    s.pid = None;
    child.try_wait().ok().flatten()
}

/// `target` > 0 — процесс, < 0 — группа.
pub(in crate::module) fn kill(target: i32, sig: libc::c_int) {
    // SAFETY: kill(2) без указателей; ESRCH (процесса или группы уже нет) — не ошибка.
    unsafe { libc::kill(target, sig) };
}

/// Чем кончился процесс, кроме кода 0: текст причины.
pub(in crate::module) fn ended(status: Option<ExitStatus>) -> String {
    match (status.and_then(|s| s.code()), status.and_then(|s| s.signal())) {
        (Some(c), _) => format!("код {c}"),
        (None, Some(s)) => format!("сигнал {s}"),
        (None, None) => "статус выхода не получен".to_owned(),
    }
}

/// Причина `failed`: прежний процесс держит замок и после SIGKILL.
pub(super) fn survived(pid: i32) -> String {
    format!("прежний процесс компонента (pid {pid}) не завершился")
}
