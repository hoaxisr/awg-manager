//! Прежний процесс и замок: следы прошлого прогона и их уборка.

use super::*;

/// Почему прежнего процесса нельзя считать вышедшим. Файлы его тогда не трогаются, и второй
/// экземпляр не запускается.
#[derive(Debug)]
pub(super) enum Left {
    /// Держит замок.
    Pid(i32),
    /// Узнать не вышло: отказ системы.
    Unknown(String),
}

impl Left {
    pub(super) fn unknown(f: &Path, e: std::io::Error) -> Left {
        Left::Unknown(format!("не проверить, жив ли прежний процесс компонента: {}: {e}", f.display()))
    }

    /// Причина `failed`.
    pub(super) fn reason(&self) -> Reason {
        match self {
            Left::Pid(pid) => Reason::new(ReasonCode::PriorAlive, survived(*pid)).with_details(json!({ "pid": pid })),
            Left::Unknown(why) => Reason::new(ReasonCode::PriorUnknown, why),
        }
    }

    /// Ответ на действие.
    pub(super) fn refusal(self, state: ModuleState) -> ActionError {
        match self {
            Left::Pid(pid) => ActionError::Prior(state, survived(pid)),
            Left::Unknown(why) => ActionError::Io(why),
        }
    }
}

/// Замок никто не держит.
pub(super) fn vacant(lock_file: &Path) -> Result<(), Left> {
    match flock::holder(lock_file) {
        Ok(None) => Ok(()),
        Ok(Some(pid)) => Err(Left::Pid(pid)),
        Err(e) => Err(Left::unknown(lock_file, e)),
    }
}

/// `vacant`, и группа, оставшаяся без лидера, снята.
pub(super) fn swept(lock_file: &Path) -> Result<(), Left> {
    vacant(lock_file)?;
    orphan::sweep(lock_file).map_err(|e| Left::unknown(lock_file, e))
}

/// Причина `failed` вместо `survived`, когда того процесса не стало.
pub(super) const PRIOR_GONE: &str = "прежний процесс компонента завершился, компонент можно запустить";

/// Конец процесса, пережившего SIGKILL. Нет ожидания или оно уже сработало — не кончается.
pub(super) async fn next_gone(gone: &mut Option<oneshot::Receiver<()>>) {
    match gone {
        Some(g) if !g.is_terminated() => drop(g.await),
        _ => std::future::pending().await,
    }
}

/// Ожидание конца держателя: прежнее, пока оно идёт, — второе завело бы ещё поток и файл.
pub(super) fn waiting<'a>(gone: &'a mut Option<oneshot::Receiver<()>>, lock_file: &Path) -> std::io::Result<&'a mut oneshot::Receiver<()>> {
    if gone.as_mut().is_some_and(|g| g.try_recv() != Err(oneshot::error::TryRecvError::Empty)) {
        *gone = None;
    }
    Ok(match gone {
        Some(g) => g,
        None => gone.insert(flock::released(lock_file)?),
    })
}

pub(in crate::module) fn run_path(paths: &Paths, name: &ModuleName) -> PathBuf {
    paths.run.join(module_run_dir(name))
}

pub(super) fn lock_path(paths: &Paths, name: &ModuleName) -> PathBuf {
    paths.run.join(format!("mod-{name}.lock"))
}

/// Файлы вышедшего процесса: своего и прежнего ядра.
pub(super) fn tidy(paths: &Paths, name: &ModuleName) {
    // Упавший модуль оставил бы свой сокет; замок уже снят вместе с процессом.
    for f in [sock_path(&paths.run, name), lock_path(paths, name)] {
        if let Err(e) = std::fs::remove_file(&f)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::warn(format_args!("{}: {e}", f.display()));
        }
    }
    // Рабочий каталог — tmpfs: конфиги исполнителей (в них секреты) модуль не переживают.
    let run_dir = run_path(paths, name);
    if let Err(e) = std::fs::remove_dir_all(&run_dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn(format_args!("{}: {e}", run_dir.display()));
    }
}

/// Процесса модуля от прежнего ядра нет, и снято то, что от него осталось: группа и файлы.
pub(super) fn prior(paths: &Paths, name: &ModuleName) -> Result<(), Left> {
    swept(&lock_path(paths, name))?;
    tidy(paths, name);
    Ok(())
}

/// Остановка прежнего процесса по тем же правилам, что своего: SIGTERM, через `STOP_BOUND`
/// SIGKILL группе и процессу. `Err(Pid)` — замок держат и после этого; конца ждёт `gone`. Ждать
/// нечем — и сигнал не шлётся: срока на выход процесс не получил бы.
pub(super) async fn evict(paths: &Paths, name: &ModuleName, pid: i32, gone: &mut Option<oneshot::Receiver<()>>) -> Result<(), Left> {
    let f = lock_path(paths, name);
    // Ожидание — раньше сигнала: замок открыт, пока файл точно тот же.
    let gone = waiting(gone, &f).map_err(|e| Left::unknown(&f, e))?;
    log::warn(format_args!("модуль {name}: остановка процесса {pid}, оставшегося от прежнего ядра"));
    kill(pid, libc::SIGTERM);
    if timeout(STOP_BOUND, &mut *gone).await.is_err() {
        kill(-pid, libc::SIGKILL);
        kill(pid, libc::SIGKILL);
        let _ = timeout(STOP_BOUND, &mut *gone).await;
    }
    // Исполнители, оставшиеся в группе.
    kill(-pid, libc::SIGKILL);
    vacant(&f)?;
    tidy(paths, name);
    Ok(())
}

/// Владелец модуля повреждённого или чужого контракта. Запускать нечего, но процесс прежнего ядра он снимает — на
/// старте и на каждое занятие — по тем же правилам, что у исправного: без него тот работал бы
/// без надзора со своими правилами и портами.
pub(in crate::module) async fn broken(slot: Arc<Slot>, reg: Registry, paths: Arc<Paths>, bus: Bus, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    // Остановка ядра вызвана: сам `Shutdown` может ещё стоять в очереди.
    let closed = || reg.lock().closed;
    let mut gone = None;
    if !closed() {
        // Отказ — в причине.
        let _ = oust_broken(&slot, &paths, &bus, &mut gone).await;
    }
    loop {
        let cmd = tokio::select! {
            biased;
            cmd = rx.recv() => cmd,
            () = next_gone(&mut gone) => {
                broken_reason(&slot, &bus, prior(&paths, slot.name()).err().as_ref());
                continue;
            }
        };
        let Some(cmd) = cmd else { return };
        match cmd {
            Cmd::Start(r) | Cmd::Stop(r) | Cmd::Resettable(r) | Cmd::Reset(r) => drop(r.send(Err(ActionError::Conflict(slot.state())))),
            // Просьба, которую уже не ждут, не исполняется.
            Cmd::Claim(r) if r.is_closed() => {}
            Cmd::Claim(r) => {
                let res = if closed() {
                    Err(ActionError::Closed)
                } else {
                    oust_broken(&slot, &paths, &bus, &mut gone).await.map_err(|l| l.refusal(slot.state()))
                };
                let _ = r.send(res);
            }
            Cmd::Hook(r, verb) => {
                let why = if let Found::Foreign(f) = &slot.found { misfit_text(&f.why) } else { "файлы компонента повреждены".to_owned() };
                drop(r.send(verb.no_bin(slot.name(), &why)));
            }
            Cmd::Ready(ack) | Cmd::Blocked(_, ack) => drop(ack.send(())),
            Cmd::Shutdown => return,
            #[cfg(test)]
            Cmd::Sync(ack) => drop(ack.send(())),
            #[cfg(test)]
            Cmd::Hold(h) => drop(h.await),
        }
    }
}

impl Owner {
    /// Процесс модуля, переживший прежнее ядро (R009). Не вышел и после SIGKILL — `failed`:
    /// второго экземпляра не будет.
    /// `false` — запускать не надо: прежний процесс не вышел, ядро останавливается или за время
    /// ожидания модуль остановили (и, может быть, снова запустили).
    pub(super) async fn oust(&mut self) -> bool {
        let pid = match self.prior() {
            Err(Left::Pid(pid)) if pid > 1 => pid,
            // Номер не наш (`holder`) или процесс не проверить: скажет `spawn_proc`.
            _ => return true,
        };
        self.set(ModuleState::Starting, None);
        if let Err(l) = evict(&self.paths, &self.me.manifest.name, pid, &mut self.gone).await {
            let why = self.stay(&l);
            self.failed(why);
        }
        // Команды, пришедшие за время ожидания. Остановка ядра среди них — раньше запуска.
        let cmds: Vec<Cmd> = std::iter::from_fn(|| self.rx.try_recv().ok()).collect();
        self.closing = cmds.iter().any(|c| matches!(c, Cmd::Shutdown));
        for cmd in cmds {
            match cmd {
                // Вторая просьба остановить: обе ждали одного процесса.
                Cmd::Stop(reply) if self.state() == ModuleState::Stopped => {
                    let _ = reply.send(Ok(()));
                }
                cmd => self.on_cmd(cmd).await,
            }
        }
        self.run.is_none() && self.state() == ModuleState::Starting
    }

    /// `prior`; причина `failed` из-за прежнего процесса говорит то, что есть сейчас. Другая
    /// причина остаётся.
    pub(super) fn prior(&mut self) -> Result<(), Left> {
        let res = prior(&self.paths, self.name());
        let now = res.as_ref().map_or_else(Left::reason, |()| Reason::new(ReasonCode::PriorGone, PRIOR_GONE));
        let Some(was) = self.left.take() else { return res };
        let mut s = lock(&self.slot.sh);
        if s.reason.as_ref() == Some(&was) && was != now {
            s.reason = Some(now.clone());
            let state = s.state;
            drop(s);
            self.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: self.name().clone(), state }));
        }
        self.left = res.is_err().then_some(now);
        res
    }

    /// Прежний процесс мешает: ждать его конца; возвращает причину.
    pub(super) fn stay(&mut self, l: &Left) -> Reason {
        if let Left::Pid(_) = l {
            // Ждать нечем — причину сменит следующий запуск или занятие.
            let _ = waiting(&mut self.gone, &lock_path(&self.paths, &self.me.manifest.name));
        }
        self.left = Some(l.reason());
        l.reason()
    }

    pub(super) fn peer_state(&self, name: &str) -> Option<ModuleState> {
        self.reg.slot(name).map(|s| s.state())
    }
}
