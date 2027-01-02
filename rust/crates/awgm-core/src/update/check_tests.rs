//! Поводы проверки и её итог. Настоящий `awgm-fetch` заменяет `FetchServer`.

use std::time::Duration;

use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_devkit::soon;
use serde_json::{Value, json};

use super::*;
use crate::bus::SubKind;
use crate::testutil::{FakeNdms, TmpDir, tunnels_on};
use crate::tunnel::world::World;
use crate::update::components::tests::listed;

pub(crate) const NOW: u64 = 1_798_723_456;

pub(crate) struct Rig {
    /// Раньше каталога: поток ответов кончается, пока тот на месте.
    pub server: FetchServer,
    pub d: TmpDir,
    pub bus: Bus,
    pub tap: mpsc::UnboundedReceiver<Arc<Event>>,
    pub updates: Updates,
    pub wan: watch::Sender<u64>,
    /// Роутер и туннели: сначала их нет.
    pub f: FakeNdms,
    pub w: World,
}

/// Индекс с одной записью `awgm` версии `v`.
pub(crate) fn index_of(v: &str) -> FakeReply {
    let sum = "0".repeat(64);
    FakeReply::ok(200, format!("Package: awgm\nVersion: {v}\nInstalled-Size: 9\nFilename: awgm_1.ipk\nSize: 7\nSHA256sum: {sum}\n"))
}

/// `rig_with`, у которого список компонентов есть всегда.
pub(crate) async fn rig(conf: Option<&str>, reply: impl Fn(&Value) -> FakeReply + Send + 'static) -> Rig {
    rig_with(conf, || FakeReply::ok(200, listed("1.5", "https://h/a").to_string()), reply).await
}

/// Первая проверка уже заказана, но до первого ожидания теста не начинается. `list` — ответ на запрос списка
/// компонентов, `reply` — на остальные.
pub(crate) async fn rig_with(conf: Option<&str>, list: impl Fn() -> FakeReply + Send + 'static, reply: impl Fn(&Value) -> FakeReply + Send + 'static) -> Rig {
    let d = TmpDir::new("update");
    if let Some(url) = conf {
        d.file("root/opt/etc/opkg/awgm.conf", format!("src/gz awgm {url}\n"));
    }
    let server = FetchServer::start(&d, move |req| if of_list(req) { list() } else { reply(req) });
    let f = FakeNdms::start(include_str!("../ndms/testdata/show_interface_kn1810.json")).await;
    let (w, _hooks, tunnels) = tunnels_on(&f, &d, None).await;
    let (bus, wan) = (w.bus.clone(), watch::channel(0).0);
    let tap = bus.tap();
    let updates = spawn(d.join("root"), server.script.clone(), Via(tunnels), bus.clone(), wan.subscribe(), || NOW).await;
    Rig { server, d, bus, tap, updates, wan, f, w }
}

fn of_list(req: &Value) -> bool {
    req["url"].as_str().is_some_and(|u| u.ends_with("/components-1.json"))
}

impl Rig {
    /// Запросы, кроме списка компонентов.
    pub(crate) fn asked(&self) -> Vec<Value> {
        self.server.calls().into_iter().filter(|c| !of_list(c)).collect()
    }

    /// Подсказки до `reason` ключа `update` включительно; о списке компонентов — не в счёт.
    pub(crate) async fn told(&mut self, reason: &str) -> Vec<String> {
        let mut told = Vec::new();
        while told.last().is_none_or(|t| *t != format!("update {reason}")) {
            let e = soon(self.tap.recv()).await.unwrap();
            if let Event::Invalidated { resource, reason } = &*e
                && reason != "catalog"
            {
                told.push(format!("{} {reason}", resource.as_str()));
            }
        }
        told
    }

    /// Проверок `n`, в каждой — и список компонентов, и час без повода новой не начал: часы идут сами, когда рантайму нечего делать. Начало видно по
    /// подсказке: запроса, который пишет процесс, прыжок часов не ждёт.
    pub(crate) async fn quiet(&mut self, n: usize) {
        // Список интерфейсов, если он устарел, — до прыжка часов: иначе запрос оборвёт его срок.
        self.json().await;
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(3600)).await;
        tokio::time::resume();
        let told: Vec<_> = std::iter::from_fn(|| self.tap.try_recv().ok()).filter(|e| matches!(**e, Event::Invalidated { .. })).collect();
        assert!(told.is_empty(), "{told:?}");
        assert_eq!((self.asked().len(), self.server.calls().len()), (n, 2 * n));
    }

    pub(crate) async fn json(&self) -> Value {
        serde_json::to_value(self.updates.view().await).unwrap()
    }

    /// Дать проверке ответ и дождаться её конца.
    async fn latest_after(&mut self, go: &std::sync::mpsc::Sender<()>) -> Value {
        go.send(()).unwrap();
        self.told("checked").await;
        self.json().await["latest"]["version"].take()
    }
}

// B28: по одной проверке на старт, подъём WAN и просьбу; без повода — ни одной. Мутации: `interval`; повод ни к
// чему не ведёт; список спрошен только на старте → красный.
#[tokio::test]
async fn b28_one_check_per_reason() {
    let mut r = rig(None, |_| FakeReply::refused(10, "h: таймаут")).await;
    // До начала первой проверки: она и на эту просьбу.
    r.updates.check();
    for n in 1..=3 {
        match n {
            1 => {}
            2 => r.wan.send_modify(|n| *n += 1),
            _ => r.updates.check(),
        }
        assert_eq!(r.told("checked").await, ["update checking", "update checked"]);
        r.quiet(n).await;
    }
    r.updates.shutdown().await;
}

// B28: сколько бы поводов ни пришло во время проверки, следом одна. Мутации: любой из трёх отметок прочитанного
// нет → третья проверка, красный.
#[tokio::test]
async fn b28_reasons_during_a_check_make_one_more() {
    let (at, mut started) = mpsc::unbounded_channel();
    let (go, gate) = std::sync::mpsc::channel::<()>();
    let mut r = rig(None, move |_| {
        at.send(()).unwrap();
        gate.recv().unwrap();
        index_of("999.0.0")
    }).await;
    soon(started.recv()).await.unwrap();
    assert_eq!(r.json().await["checking"], true);
    for _ in 0..3 {
        r.updates.check();
        r.wan.send_modify(|n| *n += 1);
        drop(r.bus.subscribe(SubKind::Panel).unwrap());
    }
    for _ in 0..2 {
        go.send(()).unwrap();
        r.told("checked").await;
    }
    drop(go);
    r.quiet(2).await;
    assert_eq!(r.json().await["checking"], false);
    r.updates.shutdown().await;
}

// B28: повод — первый зритель, а не каждый и не уход последнего. Мутация: `Viewers` без `present` → красный.
#[tokio::test]
async fn b28_first_viewer_is_a_reason() {
    let mut r = rig(None, |_| index_of("1.0")).await;
    r.told("checked").await;
    let a = r.bus.subscribe(SubKind::Panel).unwrap();
    r.told("checked").await;
    let b = r.bus.subscribe(SubKind::Panel).unwrap();
    r.quiet(2).await;
    drop((a, b));
    r.quiet(2).await;
    let _c = r.bus.subscribe(SubKind::Panel).unwrap();
    r.told("checked").await;
    r.quiet(3).await;
    r.updates.shutdown().await;
}

// Мутации: `Newer` при равной версии; старшинство строк; 404 — «пакета нет»; отказ без времени → красный.
#[tokio::test]
async fn b26_outcomes() {
    let url = "http://192.168.1.10/awgm/";
    let base = json!({"current": crate::VERSION, "channel": null, "via": null, "checking": false, "checkedAt": NOW});
    let bad = |message: &str| json!({"checkError": {"code": "bad_index", "message": message}});
    for (reply, more) in [
        (index_of("999.0.0~beta1"), json!({"latest": {"version": "999.0.0~beta1", "size": 7}})),
        (index_of(crate::VERSION), json!({})),
        (index_of("2.99.0"), json!({})),
        (FakeReply::ok(200, "Package: firc\nVersion: 1\n"), json!({"absent": true})),
        (FakeReply::ok(200, "Package: awgm\nVersion: 999.0.0\n"), bad("в записи awgm нет годного поля Filename")),
        (FakeReply::ok(404, ""), bad("вместо списка пакетов сервер ответил кодом 404")),
        (FakeReply::refused(10, "h: таймаут"), json!({"checkError": {"code": "download_failed", "message": "h: таймаут"}})),
    ] {
        let mut r = rig(Some(url), move |_| reply.clone()).await;
        r.told("checked").await;
        let mut want = base.clone();
        want.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        assert_eq!(r.json().await, want);
        let calls = r.asked();
        assert_eq!((&calls[0]["method"], &calls[0]["url"]), (&json!("GET"), &json!("https://192.168.1.10/awgm/Packages")));
        r.updates.shutdown().await;
    }
}

// Негодный `awgm.conf`: без загрузки, с причиной. Мутация: проверить канал по сборке → красный.
#[tokio::test]
async fn b27_unusable_conf_is_reported() {
    let mut r = rig(Some("ftp://h/x"), |_| index_of("999.0.0")).await;
    r.told("checked").await;
    let v = r.json().await;
    assert_eq!((&v["channel"], &v["checkError"]["code"], &v["latest"]), (&Value::Null, &json!("bad_index"), &Value::Null));
    assert!(v["checkError"]["message"].as_str().unwrap().contains("awgm.conf"), "{v}");
    assert!(r.server.calls().is_empty());
    r.updates.shutdown().await;
}

// B27: смена канала — итог прежнего адреса не показан, проверка идёт по новому. Мутации: файл не переписан; итог не
// сверен с адресом; без заявки; тот же канал — снова проверка → красный.
#[tokio::test]
async fn b27_channel_change_drops_the_result() {
    let (go, gate) = std::sync::mpsc::channel::<()>();
    let mut r = rig(Some("http://h/x"), move |_| {
        gate.recv().unwrap();
        index_of("999.0.0")
    }).await;
    assert_eq!(r.latest_after(&go).await, "999.0.0");
    r.updates.edit(Some(Channel::Stable), None).await.unwrap();
    assert_eq!(r.told("checking").await, ["settings changed", "update settings", "update checking"]);
    assert_eq!(r.json().await, json!({"current": crate::VERSION, "channel": "stable", "via": null, "checking": true}));
    assert_eq!(r.latest_after(&go).await, "999.0.0");
    r.updates.edit(Some(Channel::Stable), None).await.unwrap();
    r.quiet(2).await;
    assert_eq!(r.asked()[1]["url"], Feed::Ours(Channel::Stable).index_url());
    r.updates.shutdown().await;
}

// Отказ записи — ошибка ручки, канал прежний. Мутация: отказ проглочен → красный.
#[tokio::test]
async fn b27_channel_write_failure() {
    let mut r = rig(Some("http://h/x"), |_| index_of("1.0")).await;
    r.told("checked").await;
    r.d.file("root/opt/var/opkg-lists/awgm/x", "");
    let e = r.updates.edit(Some(Channel::Beta), None).await.unwrap_err();
    assert!(e.message().contains("канал обновлений не записан"), "{}", e.message());
    assert_eq!(r.updates.channel().await, None);
    r.quiet(1).await;
    r.updates.shutdown().await;
}

// Остановка ядра снимает висящую загрузку, итога у неё нет. Мутация: `shutdown` ждёт ответа → висит, красный.
#[tokio::test]
async fn shutdown_cuts_a_check() {
    let (at, mut started) = mpsc::unbounded_channel();
    let (go, gate) = std::sync::mpsc::channel::<()>();
    let r = rig(None, move |_| {
        at.send(()).unwrap();
        let _ = gate.recv();
        index_of("999.0.0")
    }).await;
    soon(started.recv()).await.unwrap();
    soon(r.updates.shutdown()).await;
    assert_eq!(r.json().await.get("checkedAt"), None);
    drop(go);
}
