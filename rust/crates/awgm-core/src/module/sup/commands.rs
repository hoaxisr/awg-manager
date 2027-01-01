//! Команды владельцу модуля: захват, старт, сброс, остановка.

use super::*;
use crate::coresock::guest_error;

impl Owner {
    pub(super) async fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Ready(ack) => {
                self.on_ready();
                let _ = ack.send(());
            }
            Cmd::Blocked(dep, ack) => {
                self.on_blocked(dep);
                let _ = ack.send(());
            }
            Cmd::Start(reply) => {
                let r = self.start();
                let _ = reply.send(r);
            }
            Cmd::Resettable(reply) => {
                let _ = reply.send(self.resettable());
            }
            Cmd::Reset(reply) => {
                let r = self.reset().await;
                let _ = reply.send(r);
            }
            Cmd::Stop(reply) => self.halt(reply),
            Cmd::Claim(reply) => self.vacate(reply),
            Cmd::Hook(reply, verb) => self.hook(reply, verb),
            Cmd::Shutdown => {
                self.closing = true;
                self.stop(Why::Shutdown);
            }
            #[cfg(test)]
            Cmd::Hold(h) => self.hold = Some(h),
            #[cfg(test)]
            Cmd::Sync(ack) => {
                while let Ok(e) = self.tap.try_recv() {
                    self.on_event(&e);
                }
                if self.checks.is_empty() {
                    let _ = ack.send(());
                } else {
                    self.syncs.push(ack);
                }
            }
        }
    }

    pub(super) fn start(&mut self) -> Result<(), ActionError> {
        if self.closed() {
            return Err(ActionError::Closed);
        }
        // `run` без занятости — хук, брошенный вызвавшим: идёт до своего конца.
        if self.claimed() || self.hooking() {
            return Err(ActionError::Conflict(self.state()));
        }
        let blocked = match (self.state(), &self.wait) {
            (ModuleState::Stopped | ModuleState::Failed, _) => false,
            (ModuleState::Waiting, Some(Wait::Blocked(_))) => true,
            (s, _) => return Err(ActionError::Conflict(s)),
        };
        self.spent.clear();
        if blocked { self.launch() } else { self.begin() }
        if self.reg.unrestored(self.name()) { Err(ActionError::Conflict(self.state())) } else { Ok(()) }
    }

    /// Только без процесса.
    fn resettable(&self) -> Result<(), ActionError> {
        if self.closing {
            return Err(ActionError::Closed);
        }
        if self.claimed() || self.run.is_some() {
            return Err(ActionError::Conflict(self.state()));
        }
        vacant(&self.lock_file()).map_err(|l| l.refusal(self.state()))
    }

    /// Файла нет — успех. Чужие файлы каталога (`amneziawg.ko`, В11) не трогаются. Принятое — снова пользователя:
    /// о нём помнил удалённый файл. Не записано — отказ, повтор доделает. Ждёт сам владелец: раньше ответа модуль не
    /// запустится.
    async fn reset(&mut self) -> Result<(), ActionError> {
        self.resettable()?;
        let f = self.data_file();
        match std::fs::remove_file(&f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(ActionError::Io(format!("{}: {e}", f.display()))),
            _ => {}
        }
        let Some(t) = &self.tunnels else { return Ok(()) };
        t.ndms().forget_all_adopted(self.name()).await.map_err(|e| ActionError::Io(guest_error(e).message().to_owned()))
    }

    /// SIGTERM процессу, через `STOP_BOUND` — SIGKILL группе и процессу. Идущая остановка не меняется.
    pub(super) fn stop(&mut self, why: Why) {
        let Some(r) = self.run.as_mut().filter(|r| r.stop.is_none()) else { return };
        kill(r.pid, libc::SIGTERM);
        r.deadline = None;
        r.stop = Some(Stop { kill_at: Some(Instant::now() + STOP_BOUND), why, acks: Vec::new() });
    }

    /// Остановить по просьбе. Идущая остановка берёт `reply` себе; `Some` — процесса нет, ответ за вызывающим.
    pub(super) fn stop_for_user(&mut self, reply: oneshot::Sender<Result<(), ActionError>>) -> Option<oneshot::Sender<Result<(), ActionError>>> {
        self.stop(Why::User);
        let Some(s) = self.run.as_mut().and_then(|r| r.stop.as_mut()) else { return Some(reply) };
        s.why = Why::User;
        s.acks.push(reply);
        None
    }

    /// «Остановить»: ответ — когда процесса уже нет. Остановка по сроку готовности, если уже
    /// идёт, становится остановкой по просьбе. Без процесса — снять ожидание (или запуск,
    /// отложенный до конца прежнего процесса).
    pub(super) fn halt(&mut self, reply: oneshot::Sender<Result<(), ActionError>>) {
        if self.closing {
            let _ = reply.send(Err(ActionError::Closed));
            return;
        }
        if self.hooking() {
            let _ = reply.send(Err(ActionError::Conflict(self.state())));
            return;
        }
        let Some(reply) = self.stop_for_user(reply) else { return };
        let r = match self.state() {
            ModuleState::Waiting | ModuleState::Starting => {
                self.wait = None;
                self.set(ModuleState::Stopped, None);
                Ok(())
            }
            s => Err(ActionError::Conflict(s)),
        };
        let _ = reply.send(r);
    }
}
