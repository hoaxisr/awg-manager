//! Модуль `x-foo` под надзором: сокет его слушает тест, ответы и роутер — фейки.

mod check;
mod list;
mod ownership;
mod toggle;
mod traffic;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::HeaderMap;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

use super::*;
use crate::module::test_module;
use crate::tunnel::probe::FakeProbe;
use crate::testutil::{FakeNdms, Reply, TmpDir, modules_on, serve_module, warns};
use crate::tunnel::tests::kit::{iface_of, set_counters};
use crate::tunnel::world::test_world;

pub(super) const FOO: &str = "x-foo";

/// Метод с путём, заголовки, тело.
type Asked = (String, HeaderMap, String);

struct Fake {
    /// Следующий ответ.
    answer: Mutex<(u16, String)>,
    /// Закрыто — запрос принят, ответа нет.
    open: watch::Sender<bool>,
    asked: mpsc::UnboundedSender<Asked>,
}

pub(super) struct Gx {
    pub f: FakeNdms,
    pub d: TmpDir,
    pub w: World,
    pub m: Modules,
    pub g: Guests,
    pub tap: mpsc::UnboundedReceiver<Arc<Event>>,
    pub asked: mpsc::UnboundedReceiver<Asked>,
    /// Выходы роутера в интернет; у начала — один.
    pub wans: watch::Sender<Wans>,
    pub probe: Arc<FakeProbe>,
    fake: Arc<Fake>,
}

/// Один туннель списка.
pub(super) fn one(id: &str, name: &str, state: &str, interface: Value) -> Value {
    json!({"id": id, "name": name, "kind": "WDTT", "enabled": true, "state": state, "interface": interface})
}

fn is_ours(e: &Event, why: &str) -> bool {
    matches!(e, Event::Invalidated { resource: Key::Core(Resource::ModuleTunnels), reason } if reason == why)
}

/// Модуль запускается, «готов» ещё не сказал.
pub(super) async fn gx() -> Gx {
    let (f, d) = (FakeNdms::start(awgm_devkit::KN1810).await, TmpDir::new("guests"));
    let (mut w, ..) = test_world(&f, &d).await;
    let probe = Arc::new(FakeProbe::default());
    w.probe = probe.clone();
    let mut tap = w.bus.tap();
    let mut i = test_module(&d, FOO, "exec sleep 1000");
    let manifest = Arc::make_mut(&mut i.manifest);
    (manifest.contract, manifest.tunnels, manifest.resources) = (Some(awgm_proto::CONTRACT), true, ["tunnels", "card"].map(|k| format!("{FOO}.{k}")).into());
    let m = modules_on(w.bus.clone(), &d, vec![i]);
    let (tx, asked) = mpsc::unbounded_channel();
    let fake = Arc::new(Fake { answer: Mutex::new((200, json!({"tunnels": []}).to_string())), open: watch::Sender::new(true), asked: tx });
    let g = Guests::new(w.clone(), m.clone());
    starting(&mut tap).await;
    let wans = watch::Sender::new(Wans { now: Some("ISP".into()), ..Wans::default() });
    let x = Gx { f, d, w, m, g, tap, asked, wans, probe, fake };
    x.serve();
    // Своё у старта мира.
    warns();
    x
}

/// Файл сокета прошлого запуска к этому времени снят.
async fn starting(tap: &mut mpsc::UnboundedReceiver<Arc<Event>>) {
    seen(tap, |e| matches!(e, Event::Core(CoreEvent::ModuleChanged { state: ModuleState::Starting, .. }))).await;
}

async fn seen(tap: &mut mpsc::UnboundedReceiver<Arc<Event>>, want: impl Fn(&Event) -> bool) {
    timeout(Duration::from_secs(60), async { while !want(&tap.recv().await.unwrap()) {} }).await.expect("события нет");
}

impl Gx {
    pub fn start(&self) -> JoinHandle<()> {
        self.g.start(self.wans.subscribe())
    }

    fn serve(&self) {
        let fake = self.fake.clone();
        let answer = move |r: Request| async move {
            let (p, b) = r.into_parts();
            let b = axum::body::to_bytes(b, 1 << 16).await.unwrap();
            // Ответ — того времени, когда спросили.
            let (status, body) = fake.answer.lock().unwrap().clone();
            let _ = fake.asked.send((format!("{} {}", p.method, p.uri), p.headers, String::from_utf8(b.to_vec()).unwrap()));
            fake.open.subscribe().wait_for(|open| *open).await.unwrap();
            (StatusCode::from_u16(status).unwrap(), body)
        };
        serve_module(&self.m, FOO, Router::new().fallback(answer));
    }

    pub async fn ready(&self) {
        self.m.ready(&FOO.parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    }

    /// Запуск после остановки: до «готов».
    pub async fn restart(&mut self) {
        self.m.start(FOO).await.unwrap();
        starting(&mut self.tap).await;
        self.serve();
    }

    pub fn answers(&self, status: u16, body: impl ToString) {
        *self.fake.answer.lock().unwrap() = (status, body.to_string());
    }

    pub fn lists(&self, tunnels: Value) {
        self.answers(200, json!({ "tunnels": tunnels }));
    }

    pub fn gate(&self, open: bool) {
        self.fake.open.send_replace(open);
    }

    /// Интерфейс роутера с этим описанием; его устройство ядра приняло `rx` и отдало 20 байт.
    pub fn iface(&self, id: &str, description: &str, rx: u64) {
        let dev = id.to_lowercase();
        self.f.set_iface(id, iface_of(description, "running"));
        self.f.rule(&format!("\"name\":\"{id}\""), Reply::Raw(json!({"show": {"interface": {"system-name": dev}}}).to_string().leak()));
        set_counters(&self.w.sysfs, &dev, rx, 20);
    }

    /// Прочитать список мимо задачи.
    pub async fn read(&self) {
        self.g.read(FOO.parse().unwrap()).await;
    }

    pub fn publish(&self, key: &str) {
        self.w.bus.publish(Event::Invalidated { resource: Key::module(key), reason: String::new() });
    }

    /// Следующая инвалидация `module-tunnels` с этой причиной.
    pub async fn changed(&mut self, why: &str) {
        seen(&mut self.tap, |e| is_ours(e, why)).await;
    }

    /// Следующий запрос модулю.
    pub async fn request(&mut self) -> String {
        timeout(Duration::from_secs(60), self.asked.recv()).await.expect("запроса нет").unwrap().0
    }

    pub async fn views(&self) -> Value {
        serde_json::to_value(self.g.views().await).unwrap()
    }

    pub fn file(&self) -> PathBuf {
        self.d.join("core.json")
    }

    /// Ключи записей в `core.json`.
    pub fn records(&self) -> Vec<String> {
        self.w.store.get().guest_tunnels.keys().map(ToString::to_string).collect()
    }
}
