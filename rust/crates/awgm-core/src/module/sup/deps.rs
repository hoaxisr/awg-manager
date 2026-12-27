//! Ожидание зависимостей: проверки состояний и повторный запуск по событиям.

use super::*;

impl Owner {
    /// П7: ожидание — с этого момента; `module` читается сразу, `tunnel` — проверкой в полёте,
    /// `iface` — только хук после регистрации.
    pub(super) fn on_blocked(&mut self, dep: Dep) {
        let running = dep.kind == DepKind::Module && self.peer_state(&dep.id) == Some(ModuleState::Running);
        let Some(r) = self.run.as_mut().filter(|r| r.stop.is_none()) else { return };
        r.blocked = Some((dep.clone(), None));
        if running {
            self.met(&dep, Met::State);
        }
        if dep.kind == DepKind::Tunnel {
            self.check(dep, Met::State);
        }
    }

    /// Зависимость `tunnel` (C1): включён и интерфейс поднят (`is_up`); ответ — в цикл.
    pub(super) fn check(&mut self, dep: Dep, by: Met) {
        let Some(t) = self.tunnels.clone() else { return };
        if let Some(c) = self.flying.iter_mut().find(|c| c.dep == dep) {
            if c.again != Some(Met::Event) {
                c.again = Some(by);
            }
            return;
        }
        self.flying.push(Check { dep: dep.clone(), by, again: None });
        self.checks.spawn(async move {
            // Негодный id — такого туннеля нет и не будет.
            let up = match dep.id.parse::<TunnelId>() {
                Ok(id) => t.is_up(&id).await,
                Err(_) => false,
            };
            (dep, up)
        });
    }

    /// Ответ проверки: поднят — зависимость выполнена; ещё ждём, а повод за время полёта был —
    /// новая проверка.
    pub(super) fn checked(&mut self, dep: &Dep, up: bool) {
        let Some(i) = self.flying.iter().position(|c| c.dep == *dep) else { return };
        let c = self.flying.swap_remove(i);
        if up {
            self.met(dep, c.by);
        }
        if let Some(by) = c.again
            && self.awaited() == Some(dep)
        {
            self.check(c.dep, by);
        }
    }

    /// Ждём эту зависимость: `/blocked` живого запуска (ещё не выполнена) или `waiting`.
    pub(super) fn awaited(&self) -> Option<&Dep> {
        match (&self.run, &self.wait) {
            (Some(r), _) => r.blocked.as_ref().filter(|(_, met)| met.is_none()).map(|(d, _)| d),
            (None, Some(Wait::Blocked(d))) => Some(d),
            _ => None,
        }
    }

    /// Зависимость выполнена: у живого — пометка, в `waiting` — запуск. По состоянию —
    /// только если такого запуска ещё не было (`spent`).
    pub(super) fn met(&mut self, dep: &Dep, by: Met) {
        if self.awaited() != Some(dep) || (by == Met::State && self.spent.contains(dep)) {
            return;
        }
        match self.run.as_mut().and_then(|r| r.blocked.as_mut()) {
            Some(b) => b.1 = Some(by),
            None => self.launch_met(dep.clone(), by),
        }
    }

    pub(super) fn launch_met(&mut self, dep: Dep, by: Met) {
        if by == Met::State {
            self.spent.push(dep);
        }
        self.launch();
    }

    /// Событие о зависимости пришло, пока модуль работает и `/blocked` ещё не прислал: он мог
    /// решить раньше него — запуск по состоянию снова возможен.
    pub(super) fn renew(&mut self, dep: &Dep) {
        if self.run.as_ref().is_some_and(|r| r.blocked.is_none()) {
            self.spent.retain(|d| d != dep);
        }
    }
}
