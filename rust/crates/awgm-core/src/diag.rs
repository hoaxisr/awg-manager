//! Диагностика (system B22–B28): проверки роутера и туннелей и файл отчёта. Ничего не меняет; один сбор на ядро.
//! Итог живёт в памяти до следующего сбора или перезапуска, на флеш не пишется.

mod alias;
mod modules;
mod report;
mod router;
mod tunnel;

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::bus::Event;
use crate::http::App;
use crate::sys::clock::unix_now;
use crate::sys::sync::lock;
use crate::tunnel::record::TunnelId;
use crate::tunnel::supervisor::TunnelView;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Fail,
    Skipped,
}

/// Итог проверки: слова к `id` и `code` — у панели, `args` — значения для них.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    pub id: &'static str,
    pub state: Level,
    pub code: &'static str,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub args: Value,
}

impl Check {
    fn new(id: &'static str, state: Level, code: &'static str) -> Check {
        Check { id, state, code, args: Value::Null }
    }

    fn with(self, args: Value) -> Check {
        Check { args, ..self }
    }
}

#[derive(Debug, Clone, Serialize)]
struct About {
    id: TunnelId,
    name: String,
}

/// Проверки роутера (`tunnel: null`) или одного туннеля; `checks: null` — ещё идут.
#[derive(Debug, Clone, Serialize)]
struct Group {
    tunnel: Option<About>,
    checks: Option<Vec<Check>>,
}

/// Сведения браузера — всё, что панель добавляет к отчёту (B22).
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase", default)]
pub struct Client {
    user_agent: String,
    language: String,
    viewport: String,
    theme: String,
}

impl Client {
    const MAX: usize = 512;

    pub fn fits(&self) -> bool {
        [&self.user_agent, &self.language, &self.viewport, &self.theme].iter().all(|s| s.len() <= Self::MAX)
    }
}

#[derive(Default)]
struct Book {
    running: bool,
    started: Option<u64>,
    finished: Option<u64>,
    groups: Vec<Group>,
    report: Option<Bytes>,
}

#[derive(Clone, Default)]
pub struct Diag {
    book: Arc<Mutex<Book>>,
}

impl Diag {
    /// Тело `GET /api/diagnostics` и события `diagnostics`.
    pub fn view(&self) -> Value {
        let b = lock(&self.book);
        let state = if b.running { "running" } else if b.finished.is_some() { "done" } else { "idle" };
        json!({ "state": state, "startedAt": b.started, "finishedAt": b.finished, "groups": b.groups })
    }

    pub fn report(&self) -> Option<Bytes> {
        lock(&self.book).report.clone()
    }

    /// Начать сбор: всё или только туннель `only`; `false` — прежний ещё идёт.
    pub fn start(&self, app: App, only: Option<TunnelId>, client: Client) -> bool {
        {
            let mut b = lock(&self.book);
            if b.running {
                return false;
            }
            *b = Book { running: true, started: Some(unix_now()), ..Book::default() };
        }
        tokio::spawn(self.clone().run(app, only, client));
        true
    }

    async fn run(self, app: App, only: Option<TunnelId>, client: Client) {
        self.tell(&app);
        let views: Arc<Vec<TunnelView>> = Arc::new(app.tunnels.list().await);
        let mut groups = Vec::new();
        let mut jobs = JoinSet::new();
        if only.is_none() {
            groups.push(Group { tunnel: None, checks: None });
            let (a, v) = (app.clone(), views.clone());
            jobs.spawn(async move { (0, router::checks(&a, &v).await) });
        }
        for v in views.iter().filter(|v| only.as_ref().is_none_or(|o| *o == v.id)) {
            let (n, a, v) = (groups.len(), app.clone(), v.clone());
            groups.push(Group { tunnel: Some(About { id: v.id.clone(), name: v.tunnel.name().to_owned() }), checks: None });
            jobs.spawn(async move { (n, tunnel::checks(&a.tunnels, &v).await) });
        }
        lock(&self.book).groups = groups;
        self.tell(&app);
        while let Some(done) = jobs.join_next().await {
            // Паника в проде роняет процесс; здесь её дал бы только тест.
            let (n, checks) = done.expect("проверка упала");
            lock(&self.book).groups[n].checks = Some(checks);
            self.tell(&app);
        }
        let checks = json!(lock(&self.book).groups);
        let report = report::collect(&app, checks, client).await;
        {
            let mut b = lock(&self.book);
            (b.running, b.finished, b.report) = (false, Some(unix_now()), Some(report));
        }
        self.tell(&app);
    }

    fn tell(&self, app: &App) {
        if app.bus.viewers() {
            app.bus.publish(Event::Stream { name: "diagnostics".to_owned(), data: self.view() });
        }
    }
}
