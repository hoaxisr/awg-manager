//! Проверка связи туннелей модулей (pingcheck): тот же счёт и те же пробы, что у туннелей ядра, но через интерфейс
//! модуля, а итог — только владельцу. Лечения, удержания в политиках и родителей здесь нет: сервер меняет сам модуль.
//! Ведёт её один цикл: новые пробы он заводит по сроку, цели сверяет по каждой перемене.

use awgm_proto::check::{CheckEdit, CheckSettings, TunnelCheck};
use awgm_proto::guest_tunnel::{GuestState, GuestTunnelId};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::{Guest, Guests, Row, record};
use crate::bus::Event;
use crate::http::ApiError;
use crate::ndms::ifaces::Map;
use crate::sys::sync::lock;
use crate::tunnel::check::{Checker, idle};
use crate::tunnel::check_words::tell;
use crate::tunnel::checks::LogEntry;
use crate::tunnel::probe::ProbeSpec;
use crate::tunnel::prober::{self, Probed, Prober};
use crate::tunnel::supervisor::TunnelError;
use crate::tunnel::wan::Wans;
use crate::unix_now;

/// Что проверяется: устройство ядра и настройки. Сменилось — счёт заново.
#[derive(PartialEq)]
struct Target {
    dev: String,
    settings: CheckSettings,
}

pub(super) struct Run {
    checker: Checker,
    /// `None` — проверка не идёт.
    on: Option<(Target, Prober)>,
}

impl Run {
    fn new(id: &GuestTunnelId) -> Run {
        Run { checker: Checker::new(id.clone()), on: None }
    }

    /// `None` — всё по-прежнему; иначе запись о паузе, если она началась.
    fn aim(&mut self, want: Option<Target>) -> Option<Option<LogEntry>> {
        if self.on.as_ref().map(|(t, _)| t) == want.as_ref() {
            return None;
        }
        // Прежняя проба брошена.
        self.on = None;
        let Some(t) = want else { return Some(self.checker.pause(unix_now())) };
        self.on = Some((t, Prober::new(self.checker.reset(false))));
        Some(None)
    }

    /// Счёт — о проверяемом сейчас; правка настроек, до которой цикл не дошёл, — ещё «не идёт».
    fn view(&self, s: &CheckSettings, common: &str) -> TunnelCheck {
        match &self.on {
            Some((t, _)) if t.settings == *s => self.checker.view(s, common, unix_now()),
            _ => idle(s, common),
        }
    }
}

type Landed = (GuestTunnelId, Probed);

impl Guests {
    pub(super) async fn check_loop(self, wans: watch::Receiver<Wans>) {
        // Один итог за раз: остальные ждут в своих пробах.
        let (tx, mut rx) = mpsc::channel(1);
        let mut saved = self.0.w.store.subscribe();
        let mut landed = None;
        loop {
            // Итог судят по нынешним целям: туннель мог остановиться, пока проба шла.
            self.aim().await;
            if let Some(l) = landed.take() {
                self.count(l, wans.borrow().now.is_some());
            }
            let due = self.launch(&tx);
            tokio::select! {
                l = rx.recv() => landed = l,
                () = self.0.wake.notified() => {}
                r = saved.changed() => if r.is_err() { return },
                () = prober::at(due) => {}
            }
        }
    }

    pub(super) fn common(&self) -> String {
        self.0.w.store.get().settings.checks.url.clone()
    }

    /// Проверяется работающий туннель работающего модуля, чей интерфейс есть на роутере.
    fn target(&self, map: &Map, (_, r, known): &Row) -> Option<Target> {
        let running = |g: &Guest| r.check.enabled && g.t.state == GuestState::Running;
        let known = known.as_ref().filter(|(g, _)| running(g));
        Some(Target { dev: self.dev(map, known)?, settings: r.check.clone() })
    }

    /// Сверить цели с записями, списками и картой интерфейсов.
    async fn aim(&self) {
        let map = self.map().await;
        let (rows, common) = (self.rows(), self.common());
        let checks = &self.0.w.checks;
        let mut runs = lock(&self.0.runs);
        runs.retain(|id, _| {
            let stays = rows.iter().any(|(i, ..)| i == id);
            if !stays {
                checks.clear(Some(&id.clone().into()));
            }
            stays
        });
        let mut new = false;
        for row in &rows {
            let (id, r, _) = row;
            let run = runs.entry(id.clone()).or_insert_with(|| Run::new(id));
            let Some(paused) = run.aim(self.target(&map, row)) else { continue };
            new = true;
            if let Some(e) = paused {
                checks.publish(&self.0.w.bus, e, &run.view(&r.check, &common));
            }
        }
        drop(runs);
        if new {
            self.changed("check");
        }
    }

    /// Начать пробы, чей срок настал. Ответ — ближайший из следующих.
    fn launch(&self, tx: &mpsc::Sender<Landed>) -> Option<Instant> {
        let common = self.common();
        let mut runs = lock(&self.0.runs);
        let on = runs.iter_mut().filter_map(|(id, run)| Some((id, run.on.as_mut()?)));
        on.filter_map(|(id, (t, p))| {
            if p.due()? <= Instant::now() {
                let id = id.clone();
                p.launch(&self.0.w.probe, ProbeSpec::direct(t.dev.clone(), &t.settings, &common), t.settings.interval_sec, tx, |p| (id, p));
            }
            p.due()
        })
        .min()
    }

    /// Итог пробы; `path_ok` — у роутера есть интернет (pingcheck П4).
    fn count(&self, (id, (generation, o)): Landed, path_ok: bool) {
        let common = self.common();
        let mut runs = lock(&self.0.runs);
        let Some(Run { checker, on: Some((t, p)) }) = runs.get_mut(&id) else { return };
        if p.generation != generation {
            return;
        }
        p.landed();
        let was = checker.state();
        let Some(step) = checker.result(generation, o, path_ok, unix_now(), t.settings.fail_threshold) else { return };
        tell(&step.entry, was, checker.state());
        let (event, check) = (step.event(), checker.view(&t.settings, &common, unix_now()));
        drop(runs);
        self.0.w.checks.publish(&self.0.w.bus, step.entry, &check);
        if step.state_changed || step.turned || event.is_some() {
            self.changed("check");
        }
        if let Some(event) = event {
            self.0.w.bus.publish(Event::Module { to: id.module, event });
        }
    }

    pub(super) fn check_of(&self, id: &GuestTunnelId, s: &CheckSettings, common: &str) -> TunnelCheck {
        lock(&self.0.runs).get(id).map_or_else(|| idle(s, common), |run| run.view(s, common))
    }

    /// Проверки всех туннелей (pingcheck B19).
    pub fn checks(&self) -> Vec<(GuestTunnelId, TunnelCheck)> {
        let common = self.common();
        let of = |(id, r, _): Row| {
            let c = self.check_of(&id, &r.check, &common);
            (id, c)
        };
        self.rows().into_iter().map(of).collect()
    }

    /// `None` — такого туннеля нет.
    pub fn check(&self, id: &GuestTunnelId) -> Option<TunnelCheck> {
        self.checks().into_iter().find(|(i, _)| i == id).map(|(_, c)| c)
    }

    /// Внеочередная проба туннеля, `None` — всех (pingcheck B20); итога не ждёт.
    pub fn check_now(&self, id: Option<&GuestTunnelId>) -> Result<(), ApiError> {
        id.map_or(Ok(()), |id| self.known(id))?;
        let common = self.common();
        for (i, r, _) in self.rows().into_iter().filter(|(i, ..)| id.is_none_or(|id| id == i)) {
            let mut runs = lock(&self.0.runs);
            let run = runs.entry(i.clone()).or_insert_with(|| Run::new(&i));
            if let Some((_, p)) = &mut run.on {
                p.hasten();
            } else if r.check.enabled {
                self.0.w.checks.publish(&self.0.w.bus, run.checker.skipped(unix_now()), &run.view(&r.check, &common));
            }
        }
        self.0.wake.notify_one();
        Ok(())
    }

    /// Правка настроек: счёт начнётся заново.
    pub async fn edit_check(&self, id: &GuestTunnelId, e: CheckEdit) -> Result<(), ApiError> {
        self.known(id)?;
        let of = id.clone();
        self.0.w.store.update(move |d| record::edit_check(d, &of, &e)).await.map_err(TunnelError::from)?;
        self.changed("check");
        Ok(())
    }
}
