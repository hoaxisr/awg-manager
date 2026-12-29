//! Имя самой панели (Q1).

use super::*;

const PANEL: &str = "awgm.h.keenetic.pro";

/// Запись имени панели, ведущая на `to`.
fn led(to: &str) -> Value {
    let mut v = record("awgm");
    let (ip, port) = to.split_once(':').unwrap();
    v["upstream"] = json!({"proto": "http", "upstream": ip, "port": port});
    v
}

impl P {
    async fn open(&self, name: &str) -> Result<(), Refusal> {
        self.p.open_panel(l(name)).await
    }

    async fn panel(&self) -> Option<(Option<String>, Option<ErrorBody>)> {
        let i = self.p.overview().await.panel?;
        assert_eq!((i.name, i.state == PublicationState::Applied), (l("awgm"), i.reason.is_none()));
        Some((i.fqdn, i.reason))
    }

    async fn moved_to(&self, port: u16) {
        self.w.store.update(move |c| { c.listen.port = NonZeroU16::new(port).unwrap(); Ok::<(), ()>(()) }).await.unwrap();
        self.p.panel_moved().await.unwrap();
    }
}

fn works() -> Option<(Option<String>, Option<ErrorBody>)> {
    Some((Some(PANEL.to_owned()), None))
}

fn broken(why: Why) -> Option<(Option<String>, Option<ErrorBody>)> {
    Some((Some(PANEL.to_owned()), Some(why.into())))
}

// Мутации: запись на порт входа; имя панели среди имён модулей; занять вход; писать файл на повторе → красный.
#[tokio::test]
async fn publications_panel_leads_to_panel() {
    let mut x = px().await;
    assert_eq!(x.panel().await, None);
    x.open("awgm").await.unwrap();
    assert_eq!((x.records(), x.panel().await), (json!({"awgm": led("127.0.0.1:2222")}), works()));
    assert_eq!(x.saved(), json!({"owned": ["awgm"], "panel": "awgm"}));
    let o = x.p.overview().await;
    assert_eq!((o.items, o.foreign), (vec![], vec![]));
    assert_eq!(x.p.0.ingress.local_addr(), None);
    assert!(x.events().1 > 0);
    let (was, posts) = (x.inode(), x.posts().len());
    x.open("awgm").await.unwrap();
    assert_eq!((x.inode(), x.posts().len()), (was, posts));
}

// Мутация: порт из настроек при адресе из флага → красный.
#[tokio::test]
async fn publications_panel_fixed_address() {
    let mut x = px().await;
    Arc::get_mut(&mut x.p.0).unwrap().fixed = Some("127.0.0.7:8090".parse().unwrap());
    x.open("awgm").await.unwrap();
    assert_eq!((x.records()["awgm"].clone(), x.panel().await), (led("127.0.0.7:8090"), works()));
}

// Мутации: убрать любую из четырёх проверок → красный.
#[tokio::test]
async fn publications_panel_name_is_exclusive() {
    let x = px().await;
    x.cloud(&["/a"]).await;
    x.f.proxies(|p| drop(p.insert("home".into(), json!({"upstream": {"proto": "http", "upstream": "192.168.1.20", "port": "5000"}}))));
    assert_eq!(x.open("cloud").await, Err(Refusal::Held(m("hello"))));
    assert_eq!(x.open("home").await, Err(Refusal::Foreign));
    assert_eq!(x.panel().await, None);
    x.open("awgm").await.unwrap();
    let was = (x.saved(), x.records());
    assert_eq!(x.open("other").await, Err(Refusal::Panel(l("awgm"))));
    assert_eq!(x.put("hello", "awgm", paths(&["/x"])).await, Err(Refusal::Panel(l("awgm"))));
    assert_eq!((x.saved(), x.records()), was);
}

// Мутации: сведение снимает имя без заявок модулей; состояние имени забывается; удаление модуля снимает имя
// панели → красный.
#[tokio::test]
async fn publications_panel_survives_converge() {
    let mut x = px().await;
    x.open("awgm").await.unwrap();
    x.cloud(&["/"]).await;
    let was = x.saved();
    x.p.apply().await;
    x.p.purge(Some(&m("other"))).await.unwrap();
    x.delete("third", "awgm").await.unwrap();
    assert_eq!((x.saved(), x.panel().await), (was.clone(), works()));
    // Запись удалили на роутере: новое ядро её вернёт.
    x.f.proxies(|p| drop(p.remove("awgm")));
    assert_eq!(x.panel().await, broken(DRIFTED));
    x.restart();
    x.p.start(true).await.unwrap();
    assert_eq!((x.records()["awgm"].clone(), x.saved(), x.panel().await), (led("127.0.0.1:2222"), was, works()));
}

// Мутации: имя остаётся в файле; снять при отказе роутера; `purge` без имени его не видит → красный.
#[tokio::test]
async fn publications_panel_closed() {
    let x = px().await;
    x.open("awgm").await.unwrap();
    x.f.rule("proxy", Reply::Status("boom"));
    assert_eq!(x.p.unpublish(&l("awgm")).await, Err(Refusal::Ndms(boom())));
    assert_eq!(x.panel().await, works());
    x.f.clear_rules();
    assert_eq!(x.p.unpublish(&l("awgm")).await, Ok(true));
    assert_eq!((x.records(), x.saved(), x.panel().await), (json!({}), Value::Null, None));
    assert_eq!(x.p.unpublish(&l("awgm")).await, Ok(false));
    // Не применённое имя тоже снимается.
    x.f.ndns(None);
    x.open("awgm").await.unwrap();
    assert_eq!(x.panel().await, Some((None, Some(NO_KEENDNS.into()))));
    assert_eq!(x.p.unpublish(&l("awgm")).await, Ok(true));
    assert_eq!(x.panel().await, None);
    // `cleanup`.
    x.f.ndns(Some(("h", "keenetic.pro")));
    x.open("awgm").await.unwrap();
    x.p.purge(None).await.unwrap();
    assert_eq!((x.records(), x.saved()), (json!({}), Value::Null));
}

// Мутации: запись остаётся на прежнем порту; о молчании роутера сказано дважды; молчание роутера — «работает»; панели не сказано → красный.
#[tokio::test]
async fn publications_panel_follows_port() {
    let mut x = px().await;
    x.moved_to(3000).await;
    assert_eq!((x.posts(), x.panel().await), (vec![], None));
    x.open("awgm").await.unwrap();
    x.events();
    x.moved_to(3001).await;
    assert_eq!((x.records()["awgm"].clone(), x.panel().await), (led("127.0.0.1:3001"), works()));
    assert_eq!(x.events().1, 1);
    x.f.get_rule(HTTP, FAIL);
    log::take_lines();
    // Во второй раз имя уже не работает: сказать нечего.
    for port in [3003, 3002] {
        x.moved_to(port).await;
    }
    assert_eq!(warns().len(), 1);
    x.f.clear_rules();
    let why = x.panel().await.unwrap().1.unwrap();
    assert!(why.code == "router" && why.message.contains("HTTP 500"), "{why:?}");
    x.p.apply().await;
    assert_eq!((x.records()["awgm"].clone(), x.panel().await), (led("127.0.0.1:3002"), works()));
}

// Панель открывается мимо входа. Мутации: отказ входа помечает и её; снимает с неё команду → красный.
#[tokio::test]
async fn publications_panel_without_ingress() {
    let x = px().await;
    x.cloud(&["/"]).await;
    let addr = x.p.0.ingress.local_addr().unwrap();
    x.p.purge(None).await.unwrap();
    let _busy = TcpListener::bind(addr).unwrap();
    x.f.ndns(None);
    x.open("awgm").await.unwrap();
    x.put("hello", "cloud", paths(&["/"])).await.unwrap();
    x.f.ndns(Some(("h", "keenetic.pro")));
    // Второй раз запись уже на месте.
    for _ in 0..2 {
        x.p.apply().await;
        assert_eq!((x.records(), x.panel().await), (json!({"awgm": led("127.0.0.1:2222")}), works()));
    }
    let why = x.state("cloud").await.1.unwrap();
    assert!(why.code == "ingress_busy" && why.message.contains("порт входа занят"), "{why:?}");
}

// Роутер молчит с самого начала: причина — одной строкой. Мутация: `panel_moved` пишет и после `settle` → красный.
#[tokio::test]
async fn publications_panel_moved_with_broken_name_says_once() {
    let mut x = px().await;
    x.open("awgm").await.unwrap();
    x.restart();
    x.f.get_rule(HTTP, FAIL);
    log::take_lines();
    x.moved_to(3000).await;
    assert_eq!(warns().len(), 1);
}

// Старт ядра с адресом из флага. Мутация: `main` не передал его публикациям → порт из настроек, красный.
#[tokio::test]
async fn publications_panel_at_core_start() {
    use crate::ndms::hooks::SpoolLock;
    let f = FakeNdms::start(KN1810).await;
    f.ndns(Some(("h", "keenetic.pro")));
    let d = TmpDir::new("panel-serve");
    let root = d.join("root");
    std::fs::create_dir_all(root.join("sys/class/net")).unwrap();
    std::fs::write(d.join("core.json"), json!({"schema": 1, "publications": {"owned": ["awgm"], "panel": "awgm"}}).to_string()).unwrap();
    let cfg = crate::ndms_config(&root, Some(f.addr()), None, Arc::new(SpoolLock::take(d.join("spool")).unwrap()));
    // `any` — как флаг `--listen`.
    let first = crate::listen::First::any();
    let at = first.addr();
    let core = tokio::spawn(crate::serve_with(first, cfg, crate::test_env(&d), std::future::pending()));
    awgm_devkit::within("записи нет", f.wait_post(&httpproxy::publish(&l("awgm"), at))).await;
    // Обычная остановка ждала бы 10 с конца сохранения: шины ndm у фейка нет.
    core.abort();
}
