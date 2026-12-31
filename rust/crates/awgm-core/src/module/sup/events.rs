//! События прогона: готовность, строки журнала, конец процесса.

use super::*;
use crate::journal::Level;

impl Owner {
    pub(super) fn on_ready(&mut self) {
        let Some(r) = self.run.as_mut().filter(|r| r.stop.is_none() && !r.ready && matches!(r.kind, Kind::Module)) else { return };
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
                let (lines, tail) = (r.err.read(), !matches!(r.kind, Kind::Release));
                lines.into_iter().for_each(|l| self.line(l, tail));
            }
            RunEv::Deadline => {
                let s = HOOK_BOUND.as_secs();
                match &r.kind {
                    Kind::Hook(v, _) => log::warn(format_args!("модуль {name}: {} не закончил за {s} с, остановка", v.title())),
                    Kind::Release => log::warn(format_args!("модуль {name}: release не закончил за {s} с, остановка")),
                    Kind::Module => log::warn(format_args!("модуль {name}: не готов за {} с, остановка", READY_BOUND.as_secs())),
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

    /// Строка stderr: уровень по префиксу (без него — `I`), метка модуля; `tail` — в хвост для
    /// панели (строки `release` туда не идут: там причина отказа модуля).
    fn line(&mut self, text: String, tail: bool) {
        let (level, t) = match text.split_at_checked(2) {
            Some(("E ", t)) => (Level::Error, t),
            Some(("W ", t)) => (Level::Warn, t),
            Some(("I ", t)) => (Level::Info, t),
            _ => (Level::Info, text.as_str()),
        };
        log::module(self.name().as_str(), level, t);
        if level == Level::Error {
            self.last_e = Some(t.to_owned());
        }
        if tail {
            push_tail(&mut lock(&self.slot.sh).tail, text);
        }
    }

    fn on_exit(&mut self) {
        let Some(mut r) = self.run.take() else { return };
        // П5: исполнитель не переживает модуль — после любого конца, не только по границе.
        kill(-r.pid, libc::SIGKILL);
        let tail = !matches!(r.kind, Kind::Release);
        r.err.drain().into_iter().for_each(|l| self.line(l, tail));
        let status = reap(&mut r.child, &self.slot.sh);
        self.tidy();
        let why = r.stop.as_ref().map(|s| s.why);
        // Чем кончился хук или `release`, если не успехом.
        let how = |last_e: Option<String>| {
            last_e.unwrap_or_else(|| match why {
                Some(Why::Deadline) => format!("не закончил за {} с", HOOK_BOUND.as_secs()),
                _ => ended(status),
            })
        };
        let clean = status.is_some_and(|s| s.success());
        match r.kind {
            Kind::Module => {}
            Kind::Release => {
                if why.is_some() || !clean {
                    let how = how(self.last_e.take());
                    log::error(format_args!("модуль {}: release: {how}", self.name()));
                }
                // Пока шёл `release`, `startable` был `false` из-за pid в реестре.
                if !self.claimed() {
                    self.bus.publish(released());
                }
                return;
            }
            Kind::Hook(verb, acks) => {
                let res = match why {
                    // Прерван остановкой ядра, чем бы ни кончился.
                    _ if self.closing => Err(HookError::Closed),
                    None if clean => Ok(r.out.take().and_then(|mut o| version(self.name(), &o.drain()))),
                    _ => {
                        let how = how(self.last_e.take());
                        Err(verb.refused(self.name(), how))
                    }
                };
                for a in acks {
                    let _ = a.send(res.clone());
                }
                answer(r.stop.map_or(Vec::new(), |s| s.acks));
                // Хук пережил `Claim`: «Запустить» применимо только теперь.
                if !self.claimed() {
                    self.bus.publish(released());
                }
                return;
            }
        }
        // Код 69 с `/blocked`: модуль сам сказал, чего ждёт, и своё снял, даже если ждать уже
        // некому (занят).
        let waits = r.blocked.is_some() && status.and_then(|s| s.code()) == Some(i32::from(exit::BLOCKED));
        let mut waiters = Vec::new();
        if let Some(s) = r.stop {
            match s.why {
                Why::Deadline => {
                    let s = READY_BOUND.as_secs();
                    self.failed(Reason::new(ReasonCode::NotReady, format!("не готов за {s} с")).with_details(json!({ "seconds": s })));
                }
                Why::User | Why::Shutdown => self.set(ModuleState::Stopped, None),
            }
            waiters = s.acks;
        } else {
            self.on_own_exit(status, r.ready, r.blocked);
        }
        // Конец без перезапуска: упавший, убитый или не поднявшийся сам за собой не снял (B96
        // модуля shoes). Вышедший с 0 и ждущий зависимости (69) — сняли сами.
        if self.run.is_none() && (self.state() == ModuleState::Failed || !clean && !waits) {
            self.owed = Some(waiters);
        } else {
            answer(waiters);
        }
    }

    /// Конец, о котором не просили.
    fn on_own_exit(&mut self, status: Option<ExitStatus>, ready: bool, blocked: Option<(Dep, Option<Met>)>) {
        let code = status.and_then(|s| s.code());
        let is = |c: u8| code == Some(i32::from(c));
        if is(exit::OK) {
            self.set(ModuleState::Stopped, None);
        } else if is(exit::CONFIG) {
            let why = self.last_e.take().unwrap_or_else(|| format!("код {}", exit::CONFIG));
            self.failed(Reason::new(ReasonCode::Refused, why));
        } else if is(exit::BLOCKED) {
            // В10: без `/blocked` ждать нечего.
            match blocked {
                None => self.failed(Reason::new(ReasonCode::BlockedUnnamed, format!("код {} без /blocked", exit::BLOCKED))),
                Some((dep, Some(by))) => self.launch_met(dep, by),
                Some((dep, None)) => {
                    self.wait = Some(Wait::Blocked(dep));
                    self.set(ModuleState::Waiting, None);
                }
            }
        } else if is(exit::CORE_GONE) {
            // В10: при живом ядре — сбой модуля, перезапуск его не лечит.
            self.failed(Reason::new(ReasonCode::EventsLost, "компонент потерял поток событий"));
        } else {
            let how = ended_reason(status);
            if ready {
                // Один немедленный перезапуск; новый запуск — без `ready`.
                log::warn(format_args!("модуль {}: упал после готовности ({}), перезапуск", self.name(), how.message));
                self.launch_after(Some(&how.message));
            } else {
                self.failed(how);
            }
        }
    }
}
