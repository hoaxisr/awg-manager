//! События прогона: готовность, строки журнала, конец процесса.

use super::*;

impl Owner {
    pub(super) fn on_ready(&mut self) {
        let Some(r) = self.run.as_mut().filter(|r| r.stop.is_none() && !r.ready && r.hook.is_none()) else { return };
        r.ready = true;
        r.deadline = None;
        self.spent.clear();
        self.set(ModuleState::Running, None);
    }

    /// События шины — без ожиданий: `tap` без границы.
    pub(super) fn on_event(&mut self, e: &Event) {
        let Event::Core(c) = e else { return };
        match c {
            CoreEvent::IfaceChanged { id, .. } => self.met(&Dep { kind: DepKind::Iface, id: id.clone() }, Met::Event),
            // Неизвестный или уже удалённый id — `is_up` даст «нет».
            CoreEvent::TunnelChanged { id } => {
                let dep = Dep { kind: DepKind::Tunnel, id: id.to_string() };
                self.renew(&dep);
                if self.awaited() == Some(&dep) {
                    self.check(dep, Met::Event);
                }
            }
            // Недостающий появился: первое его событие после `adopt`. Занятый не трогается — его
            // удаляют или заменяют.
            CoreEvent::ModuleChanged { name, .. } if matches!(&self.wait, Some(Wait::Missing(x)) if x == name) => {
                if !self.claimed() && self.run.is_none() {
                    self.begin();
                }
            }
            CoreEvent::ModuleChanged { name, state: ModuleState::Running } => {
                let dep = Dep { kind: DepKind::Module, id: name.to_string() };
                self.renew(&dep);
                self.met(&dep, Met::Event);
                if matches!(self.wait, Some(Wait::Requires(_))) && self.manifest().requires.modules.contains(name) {
                    self.requires_or_launch();
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_run(&mut self, ev: RunEv) {
        let name = self.name().clone();
        let Some(r) = self.run.as_mut() else { return };
        match ev {
            RunEv::Stderr => {
                let mut buf = [0u8; STDERR_LINE_MAX];
                let lines = match r.err.try_read(&mut buf) {
                    Ok(0) => {
                        r.err_open = false;
                        Vec::new()
                    }
                    Ok(n) => r.feed(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Vec::new(),
                    Err(_) => {
                        r.err_open = false;
                        Vec::new()
                    }
                };
                lines.into_iter().for_each(|l| self.line(l));
            }
            RunEv::Deadline => {
                if r.hook.is_some() {
                    log::warn(format_args!("модуль {name}: хук удаления не закончил за {} с, остановка", HOOK_BOUND.as_secs()));
                } else {
                    log::warn(format_args!("модуль {name}: не готов за {} с, остановка", READY_BOUND.as_secs()));
                }
                self.stop(Why::Deadline);
            }
            RunEv::Kill => {
                if let Some(s) = r.stop.as_mut() {
                    s.kill_at = None;
                }
                kill(-r.pid, libc::SIGKILL);
                // Лидер мог сменить группу. Процесс ещё не подобран — номер его.
                kill(r.pid, libc::SIGKILL);
            }
            // SIGCHLD общий для всех детей ядра: решает `exited`.
            RunEv::Chld if exited(r.pid) => self.on_exit(),
            RunEv::Chld => {}
        }
    }

    /// Строка stderr: уровень по префиксу (без него — `I`), метка модуля, хвост в памяти.
    fn line(&mut self, text: String) {
        let name = self.name();
        if let Some(t) = text.strip_prefix("E ") {
            log::error(format_args!("[{name}] {t}"));
            self.last_e = Some(t.to_owned());
        } else if let Some(t) = text.strip_prefix("W ") {
            log::warn(format_args!("[{name}] {t}"));
        } else {
            log::info(format_args!("[{name}] {}", text.strip_prefix("I ").unwrap_or(&text)));
        }
        push_tail(&mut lock(&self.slot.sh).tail, text);
    }

    fn on_exit(&mut self) {
        let Some(mut r) = self.run.take() else { return };
        // П5: исполнитель не переживает модуль — после любого конца, не только по границе.
        kill(-r.pid, libc::SIGKILL);
        r.drain().into_iter().for_each(|l| self.line(l));
        let status = reap(&mut r.child, &self.slot.sh);
        self.tidy();
        if let Some(acks) = r.hook {
            let why = r.stop.as_ref().map(|s| s.why);
            let res = match why {
                // Прерван остановкой ядра, чем бы ни кончился.
                _ if self.closing => Err(HookError::Closed),
                None if status.is_some_and(|s| s.success()) => Ok(()),
                _ => {
                    let how = match why {
                        Some(Why::Deadline) => format!("не закончил за {} с", HOOK_BOUND.as_secs()),
                        _ => ended(status),
                    };
                    let how = self.last_e.take().unwrap_or(how);
                    Err(hook_failed(self.name(), how))
                }
            };
            for a in acks {
                let _ = a.send(res.clone());
            }
            for a in r.stop.map_or(Vec::new(), |s| s.acks) {
                let _ = a.send(Ok(()));
            }
            // Хук пережил `Claim`: «Запустить» применимо только теперь.
            if !self.claimed() {
                self.bus.publish(released());
            }
            return;
        }
        if let Some(s) = r.stop {
            match s.why {
                Why::Deadline => self.failed(format!("не готов за {} с", READY_BOUND.as_secs())),
                Why::User | Why::Shutdown => self.set(ModuleState::Stopped, None),
            }
            for a in s.acks {
                let _ = a.send(Ok(()));
            }
            return;
        }
        let code = status.and_then(|s| s.code());
        let is = |c: u8| code == Some(i32::from(c));
        if is(exit::OK) {
            self.set(ModuleState::Stopped, None);
        } else if is(exit::CONFIG) {
            let why = self.last_e.take().unwrap_or_else(|| format!("код {}", exit::CONFIG));
            self.failed(why);
        } else if is(exit::BLOCKED) {
            // В10: без `/blocked` ждать нечего.
            match r.blocked {
                None => self.failed(format!("код {} без /blocked", exit::BLOCKED)),
                Some((dep, Some(by))) => self.launch_met(dep, by),
                Some((dep, None)) => {
                    self.wait = Some(Wait::Blocked(dep));
                    self.set(ModuleState::Waiting, None);
                }
            }
        } else if is(exit::CORE_GONE) {
            // В10: при живом ядре — сбой модуля, перезапуск его не лечит.
            self.failed("компонент потерял поток событий");
        } else {
            let how = ended(status);
            if r.ready {
                // Один немедленный перезапуск; новый запуск — без `ready`.
                log::warn(format_args!("модуль {}: упал после готовности ({how}), перезапуск", self.name()));
                self.launch_after(Some(&how));
            } else {
                self.failed(how);
            }
        }
    }
}
