//! Один прогон процесса модуля: что о нём известно и чем он кончился.

use super::*;

/// Процесс модуля этого запуска или вызов его бинаря с аргументом (`Verb`).
pub(super) struct Run {
    pub(super) child: Child,
    pub(super) pid: i32,
    pub(super) chld: Signal,
    pub(super) err: Lines,
    /// stdout `backup-scope`; у прочих он никуда не идёт.
    // ponytail: читается после выхода — больше, чем вмещает труба (64 КиБ), модуль не напечатает и упрётся в срок.
    pub(super) out: Option<Lines>,
    pub(super) ready: bool,
    pub(super) deadline: Option<Instant>,
    pub(super) stop: Option<Stop>,
    /// `POST /blocked` этого запуска и чем зависимость уже выполнена (`None` — ещё нет).
    pub(super) blocked: Option<(Dep, Option<Met>)>,
    pub(super) kind: Kind,
}

/// Что за процесс. Хук и снятие состояния модуля не меняют: `/ready` от них не считается,
/// `/blocked` и код 69 до ожидания не доходят (`on_exit`).
pub(super) enum Kind {
    Module,
    /// `bin uninstall` или `bin backup-scope` и кто ждёт его итога.
    Hook(Verb, Vec<oneshot::Sender<Said>>),
    /// `bin release` (`Owner::release`).
    Release,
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
            () = self.err.readable() => RunEv::Stderr,
            _ = sleep_until(deadline.unwrap_or(now)), if deadline.is_some() => RunEv::Deadline,
            _ = sleep_until(kill.unwrap_or(now)), if kill.is_some() => RunEv::Kill,
        }
    }
}

pub(super) fn push_tail(tail: &mut std::collections::VecDeque<String>, line: String) {
    if tail.len() == STDERR_TAIL {
        tail.pop_front();
    }
    tail.push_back(line);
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
/// не прочитает номер, который ядро могло выдать заново. Привязанное к процессу (`Modules::until_exit`)
/// роняется после замка.
pub(super) fn reap(child: &mut Child, sh: &Mutex<Shared>) -> Option<ExitStatus> {
    let mut s = lock(sh);
    s.pid = None;
    let bound = s.bound.take();
    let status = child.try_wait().ok().flatten();
    drop(s);
    drop(bound);
    status
}

/// Причина `failed`: прежний процесс держит замок и после SIGKILL.
pub(super) fn survived(pid: i32) -> String {
    format!("прежний процесс компонента (pid {pid}) не завершился")
}
