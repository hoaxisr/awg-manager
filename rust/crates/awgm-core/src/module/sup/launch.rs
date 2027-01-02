//! Запуск модуля: каталог прогона, замок и порождение процесса.

use super::*;

impl Owner {
    /// Старт ядра и «Запустить» из `stopped`/`failed`: годность ядру, `requires`, затем запуск.
    pub(super) fn begin(&mut self) {
        let m = self.manifest();
        if self.me.bare && !m.name.is_third_party() {
            return self.set(ModuleState::Outdated, Some(reason::unfinished()));
        }
        if let Some(why) = self.me.misfit() {
            return self.set(ModuleState::Outdated, outdated_reason(&m.name, &why));
        }
        if self.reg.unrestored(&m.name) {
            return self.failed(unrestored::reason());
        }
        // В6(а): до первого потребителя.
        if m.requires.kmod {
            return self.failed(Reason::new(ReasonCode::NoKmod, NO_KMOD));
        }
        if let Some(x) = m.requires.modules.iter().find(|x| self.peer_state(x.as_str()).is_none()) {
            self.wait = Some(Wait::Missing(x.clone()));
            return self.failed(Reason::new(ReasonCode::ModuleMissing, format!("нет компонента {x}")).with_details(json!({ "module": x })));
        }
        self.requires_or_launch();
    }

    /// Все `requires.modules` в `running` — запуск, иначе `waiting` на первом из остальных.
    pub(super) fn requires_or_launch(&mut self) {
        let m = self.manifest();
        let Some(x) = m.requires.modules.iter().find(|x| self.peer_state(x.as_str()) != Some(ModuleState::Running)) else {
            return self.launch();
        };
        let dep = Dep { kind: DepKind::Module, id: x.to_string() };
        if !matches!(&self.wait, Some(Wait::Requires(d)) if *d == dep) {
            self.wait = Some(Wait::Requires(dep));
            self.set(ModuleState::Waiting, None);
        }
    }

    pub(super) fn launch(&mut self) {
        self.launch_after(None);
    }

    /// `crash` — перезапуск после падения: хвост упавшего запуска остаётся (за ним — строка-
    /// разделитель), иначе хвост начинается заново. Граница хвоста общая — `STDERR_TAIL`.
    pub(super) fn launch_after(&mut self, crash: Option<&str>) {
        self.wait = None;
        // Любой повод к запуску, опередивший в цикле владельца просьбу `claim`.
        if self.claimed() {
            return self.set(ModuleState::Stopped, None);
        }
        self.last_e = None;
        {
            let mut s = lock(&self.slot.sh);
            match crash {
                Some(how) => push_tail(&mut s.tail, format!("--- перезапуск после падения ({how}) ---")),
                None => s.tail.clear(),
            }
        }
        match self.spawn_proc(None, READY_BOUND) {
            Ok(run) => {
                // Окно «процесс запущен, pid ещё не в реестре»: на однопоточном рантайме ядра его
                // нет (между `spawn` и этой строкой нет `await`, обработчик `core.sock` не
                // вклинится); на многопоточном — микросекунды, и первый запрос модуля в них
                // получил бы 403 «запрос не от процесса модуля».
                self.track(run, Kind::Module);
                self.set(ModuleState::Starting, None);
            }
            Err(e) => self.failed(e),
        }
    }

    /// pid — в реестр: по нему `core.sock` опознаёт процесс.
    pub(super) fn track(&mut self, run: Run, kind: Kind) {
        lock(&self.slot.sh).pid = Some(run.pid);
        self.run = Some(Run { kind, ..run });
    }

    /// Каталоги (П6), окружение §0 и `PATH`, процесс в своей группе; stderr — труба. `bound` —
    /// срок до SIGTERM; `verb` — вызов с аргументом, `None` — сам модуль.
    pub(super) fn spawn_proc(&mut self, verb: Option<&Verb>, bound: Duration) -> Result<Run, Reason> {
        let refused = |e: String| Reason::new(ReasonCode::StartFailed, e);
        check_sock_len(&self.sock()).map_err(refused)?;
        crate::create_data_dir(&self.paths.data).map_err(refused)?;
        swept(&self.lock_file()).map_err(|l| self.stay(&l))?;
        // Процесса нет: каталог и файл замка после отказа никто больше не снимет.
        self.fork(verb, bound).inspect_err(|_| self.tidy()).map_err(refused)
    }

    /// Часть `spawn_proc`, оставляющая файлы.
    fn fork(&self, verb: Option<&Verb>, bound: Duration) -> Result<Run, String> {
        let (m, dir, sock, lock_file) = (&self.me.manifest, &self.me.dir, self.sock(), self.lock_file());
        let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
        let run_dir = self.run_dir();
        match std::fs::remove_dir_all(&run_dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&run_dir, e)),
            _ => {}
        }
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&run_dir).map_err(|e| io(&run_dir, e))?;
        // `mode` у `DirBuilder` режется umask.
        std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| io(&run_dir, e))?;
        // До запуска: SIGCHLD этого процесса не пройдёт мимо.
        let chld = signal(SignalKind::child()).map_err(|e| format!("SIGCHLD: {e}"))?;
        let pipe = || {
            let (r, w) = std::io::pipe()?;
            Lines::new(OwnedFd::from(r)).map(|r| (r, w))
        };
        let (err, w) = pipe().map_err(|e| format!("труба stderr: {e}"))?;
        let bin = dir.join(&m.bin);
        let mut cmd = Command::new(&bin);
        cmd.process_group(0)
            .env_clear()
            .env(env::CORE_SOCK, self.paths.run.join(CORE_SOCK_FILE))
            .env(env::MODULE_SOCK, &sock)
            .env(env::RUN_DIR, &run_dir)
            .env(env::DATA_FILE, self.data_file())
            .env(env::MODULE_DIR, dir)
            .env(env::CORE_VERSION, crate::VERSION)
            .env(env::FETCH, &self.paths.fetch)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(w);
        if let Some(p) = std::env::var_os("PATH") {
            cmd.env("PATH", p);
        }
        if let Some((arg, var)) = verb.map(Verb::call) {
            cmd.arg(arg).envs(var);
        }
        let mut out = None;
        if let Some(Verb::Scope(_)) = verb {
            let (r, w) = pipe().map_err(|e| format!("труба stdout: {e}"))?;
            cmd.stdout(w);
            out = Some(r);
        }
        let hold = flock::hold(&lock_file).map_err(|e| io(&lock_file, e))?;
        // SAFETY: замыкание пригодно между `fork` и `exec` (см. `hold`).
        unsafe { cmd.pre_exec(hold) };
        let child = cmd.spawn().map_err(|e| io(&bin, e))?;
        // Конец записи закрывается с `cmd`: дальше он только у процессов модуля.
        drop(cmd);
        let pid = child.id() as i32;
        let deadline = Some(Instant::now() + bound);
        Ok(Run { child, pid, chld, err, out, ready: false, deadline, stop: None, blocked: None, kind: Kind::Module })
    }
}
