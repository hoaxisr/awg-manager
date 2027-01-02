//! Общие заготовки тестов туннелей: значения, фильтры, фейковый мир и запись в `core.json`.

use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use serde_json::{Value, json};

use crate::data::CoreData;
use crate::ndms::firmware::Release;
use crate::ndms::save::SAVE_AFTER_REMOVAL;
use crate::sys::exec::{Recorder, Reply as Run};
use awgm_net::wgnl::FakeWg;
use crate::testutil::{FakeNdms, Reply, TmpDir};
use crate::tunnel::link::Link;
use crate::tunnel::reason::Reason;
use crate::tunnel::record::{self, Backend, InterfaceEdit, RecordError, Tunnel, TunnelCreate, TunnelEdit, TunnelId};
use crate::tunnel::route::FakeResolve;
use crate::tunnel::world::{Report, Sent, World, test_world};

pub(in crate::tunnel) const KN1810: &str = include_str!("../../ndms/testdata/show_interface_kn1810.json");
pub(in crate::tunnel) const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
pub(in crate::tunnel) const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
pub(in crate::tunnel) const LABEL: &str = "tun [awgm:t-aaaaaa]";
pub(in crate::tunnel) const HOST: &str = "vpn.example";

/// POST записи — без сохранения и резолвера имён.
pub(in crate::tunnel) fn keep(v: &Value) -> bool {
    *v != json!({"system":{"configuration":{"save":{}}}}) && !v.to_string().contains("system-name")
}

pub(in crate::tunnel) fn has(lines: &[String], s: &str) -> bool {
    lines.iter().any(|l| l.contains(s))
}

/// Строки журнала уровня `level` с подстрокой.
pub(in crate::tunnel) fn logged(level: &str, pat: &str) -> Vec<String> {
    crate::log::take_lines().into_iter().filter(|l| l.starts_with(level) && l.contains(pat)).collect()
}

pub(in crate::tunnel) async fn until(mut cond: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(60), async {
        while !cond() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("условие не наступило");
}

/// `up` всех POST по порядку (батч — по элементам).
pub(in crate::tunnel) fn ups_of(posts: &[Value]) -> Vec<bool> {
    posts
        .iter()
        .flat_map(|p| match p {
            Value::Array(a) => a.clone(),
            v => vec![v.clone()],
        })
        .filter_map(|c| c["interface"].as_object()?.values().next()?["up"].as_bool())
        .collect()
}

/// Устройство ядра в фейковом sysfs.
pub(in crate::tunnel) fn set_dev(sysfs: &Path, name: &str, kind: &str) {
    let d = sysfs.join(name);
    std::fs::create_dir_all(&d).unwrap();
    match kind {
        "amneziawg" => std::fs::write(d.join("uevent"), "DEVTYPE=amneziawg\n").unwrap(),
        "tun" => std::fs::write(d.join("tun_flags"), "0x1001\n").unwrap(),
        _ => panic!("{kind}"),
    }
}

/// Счётчики устройства ядра.
pub(in crate::tunnel) fn set_counters(sysfs: &Path, dev: &str, rx: u64, tx: u64) {
    let d = sysfs.join(dev).join("statistics");
    std::fs::create_dir_all(&d).unwrap();
    for (f, v) in [("rx_bytes", rx), ("tx_bytes", tx)] {
        std::fs::write(d.join(f), format!("{v}\n")).unwrap();
    }
}

/// Запись интерфейса в списке фейка: описание и слой `conf`.
pub(in crate::tunnel) fn iface_of(desc: &str, conf: &str) -> Value {
    let state = if conf == "running" { "up" } else { "down" };
    json!({"description": desc, "state": state, "summary": {"layer": {"conf": conf}}})
}

/// [`iface_of`] с `conf-layer`: фейк ставит его на `up`, и разбор списка берёт его первым.
pub(in crate::tunnel) fn set_iface(f: &FakeNdms, id: &str, desc: &str, conf: &str) {
    let mut v = iface_of(desc, conf);
    v["conf-layer"] = json!(conf);
    f.set_iface(id, v);
}

pub(in crate::tunnel) fn release() -> Release {
    Release::kn1810()
}

/// Мир прошивки 5.2 с WAN `PPPoE0` (устройство `ppp0`) и маршрутом через него.
pub(in crate::tunnel) async fn ppp0_world(f: &FakeNdms, d: &TmpDir) -> (World, Arc<Recorder>, Arc<FakeWg>) {
    f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
    let (mut w, rec, _dns, wg) = test_world(f, d).await;
    w.release = Some(release());
    std::fs::create_dir_all(w.sysfs.join("ppp0")).unwrap();
    rec.rule("route get", Run::Ok("192.0.2.1 via 10.1.1.1 dev ppp0 src 10.1.1.2"));
    (w, rec, wg)
}

/// Резолвер мира с заданными ответами.
pub(in crate::tunnel) fn fake_dns(w: &mut World, answers: &[(&str, Result<Vec<IpAddr>, String>)]) -> Arc<FakeResolve> {
    let answers = answers.iter().map(|(h, r)| ((*h).to_owned(), r.clone())).collect();
    let r = Arc::new(FakeResolve { answers, calls: AtomicUsize::new(0) });
    w.dns = r.clone();
    r
}

/// Имена записи NDMS номер `n` и её устройства.
pub(in crate::tunnel) fn names(be: Backend, n: u8) -> (String, String) {
    match be {
        Backend::Kernel => (format!("OpkgTun{n}"), format!("opkgtun{n}")),
        Backend::NativeWg => (format!("Wireguard{n}"), format!("nwg{n}")),
    }
}

/// Новая включённая запись с `link`.
pub(in crate::tunnel) fn enrol(d: &mut CoreData, id: &TunnelId, c: TunnelCreate, l: Option<Link>) -> Result<(), RecordError> {
    record::create(d, id.clone(), c, None, 1)?;
    record::set_enabled(d, id, true)?;
    record::set_link(d, id, l)
}

/// Правка блока `interface`; ключ прежний.
pub(in crate::tunnel) fn edit_iface(t: &Tunnel, f: impl FnOnce(&mut InterfaceEdit)) -> TunnelEdit {
    let i = t.interface().clone();
    let mut e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu: i.mtu, dns: i.dns, awg: i.awg };
    f(&mut e);
    TunnelEdit { interface: Some(e), ..TunnelEdit::default() }
}

/// Правка одного MTU — на 1380.
pub(in crate::tunnel) fn mtu_edit(t: &Tunnel) -> TunnelEdit {
    edit_iface(t, |e| e.mtu = 1380)
}

/// Отчёт удаления, оборванного после `down`.
pub(in crate::tunnel) fn cut_removal(r: &Report<()>) {
    assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
    assert_eq!(r.sent, Sent { any: true, updown: Some(false), lost: false, mtu: false });
}

/// Фикстура с одним туннелем: его запись.
pub(in crate::tunnel) trait Stored {
    fn world(&self) -> &World;
    fn tid(&self) -> &TunnelId;

    async fn owned(&self, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
        let id = self.tid().clone();
        self.world().store.update(move |d| f(d, &id)).await.unwrap();
    }

    fn t(&self) -> Tunnel {
        self.world().store.get().tunnels.get(self.tid()).unwrap().clone()
    }
}

pub(in crate::tunnel) fn up_b(n: &str, on: bool) -> Value {
    json!({"interface": {n: {"up": on}}})
}

pub(in crate::tunnel) fn ns_b(n: &str, a: &str, no: bool) -> Value {
    let mut v = json!({"address": a, "interface": n});
    if no {
        v["no"] = json!(true);
    }
    json!({"ip": {"name-server": v}})
}

pub(in crate::tunnel) fn remove_b(n: &str) -> Value {
    json!({"interface": {n: {"no": true}}})
}

// Методы фикстур с одинаковыми полями — макросами: типы фикстур разные, общих трейтов им не нужно.

/// [`Stored`] для фикстуры с полями `w` и `id`.
macro_rules! stored {
    ($t:ty) => {
        impl Stored for $t {
            fn world(&self) -> &World {
                &self.w
            }
            fn tid(&self) -> &TunnelId {
                &self.id
            }
        }
    };
}

/// `posts` — по фейку `f`.
macro_rules! posts_method {
    ($t:ty) => {
        impl $t {
            /// POST записи — без сохранения и резолвера имён.
            pub(super) fn posts(&self) -> Vec<Value> {
                self.f.posts().into_iter().filter(keep).collect()
            }
        }
    };
}

/// `dev` — устройство в sysfs мира `w`.
macro_rules! dev_method {
    ($t:ty) => {
        impl $t {
            pub(super) fn dev(&self, name: &str, kind: &str) {
                set_dev(&self.w.sysfs, name, kind);
            }
        }
    };
}

/// Фикстура с полями `rec`, `lines_from`, `resolver` и `w`, с `posts` от [`posts_method`].
macro_rules! recorded_methods {
    ($t:ty) => {
        impl $t {
            /// Резолвер с ответами — до `go`: задача берёт копию мира.
            pub(super) fn dns(&mut self, answers: &[(&str, Result<Vec<IpAddr>, String>)]) {
                self.resolver = Some(fake_dns(&mut self.w, answers));
            }

            pub(super) fn dns_calls(&self) -> usize {
                self.resolver.as_ref().unwrap().calls()
            }

            /// Команды с номера `lines_from`.
            pub(super) fn lines(&self) -> Vec<String> {
                self.rec.lines().split_off(self.lines_from)
            }

            /// `up` всех POST по порядку (батч — по элементам).
            pub(super) fn ups(&self) -> Vec<bool> {
                ups_of(&self.posts())
            }

            /// Сколько ушло к этому моменту: POST и команд.
            pub(super) fn sent(&self) -> (usize, usize) {
                (self.posts().len(), self.lines().len())
            }
        }
    };
}

pub(in crate::tunnel) use {dev_method, posts_method, recorded_methods, stored};

/// Когда ушли сохранения конфигурации.
pub(in crate::tunnel) fn saves(f: &FakeNdms) -> Vec<tokio::time::Instant> {
    let save = json!({"system":{"configuration":{"save":{}}}});
    f.requests().into_iter().filter(|r| r.body == save).map(|r| r.at).collect()
}

/// Снос под удержанием (B9): сохранения есть, и все — не раньше ответа на `removal` и паузы сноса.
pub(in crate::tunnel) async fn assert_saved_after_removal(f: &FakeNdms, removal: &Value, delay: Duration) {
    let sent = f.requests().into_iter().find(|r| r.body == *removal).unwrap().at;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let s = saves(f);
    assert!(!s.is_empty());
    assert!(s.iter().all(|at| *at >= sent + delay + SAVE_AFTER_REMOVAL), "{s:?} {sent:?}");
}
