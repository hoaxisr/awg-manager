//! Туннели, модуль ядра Linux и остатки пакета в `awgm-core cleanup` (package.md B21, B22, Q3).

use super::*;
use crate::sys::exec::Reply as Run;
use serde_json::Value;
use std::os::unix::fs::MetadataExt;

const A: &str = "t-aaaaaa";
const B: &str = "t-bbbbbb";

struct Env {
    t: TmpDir,
    f: Arc<FakeNdms>,
    tokens: Arc<Tokens>,
    rec: Arc<Recorder>,
    cfg: Option<NdmsConfig>,
}

fn link(backend: &str, ndms: &str, kernel: &str) -> Value {
    json!({"link": {"backend": backend, "ndms": ndms, "kernel": kernel}})
}

fn route(mut owned: Value) -> Value {
    owned["endpointRoute"] = json!({"ip": "192.0.2.1", "dev": "ppp0", "wan": "PPPoE0", "guard": false});
    owned
}

fn no(iface: &str) -> Value {
    json!({"interface": {iface: {"no": true}}})
}

impl Env {
    async fn new() -> Env {
        let (t, f, tokens, cfg) = cleanup_env().await;
        let sysfs = t.join("root/sys/class/net");
        std::fs::create_dir_all(&sysfs).unwrap();
        Env { t, f, tokens, rec: Arc::new(Recorder::default().with_sysfs(&sysfs)), cfg: Some(cfg) }
    }

    /// Поднятые туннели «первый» (kernel, с маршрутом до endpoint) и «второй» (nativewg).
    async fn two() -> Env {
        let x = Env::new().await;
        x.records(json!({A: tunnel_record("первый", "kernel", route(link("kernel", "OpkgTun3", "opkgtun3"))),
            B: tunnel_record("второй", "nativewg", link("nativewg", "Wireguard2", "nwg2"))}));
        x.iface("OpkgTun3", "первый [awgm:t-aaaaaa]");
        x.iface("Wireguard2", "второй [awgm:t-bbbbbb]");
        x.awg_dev("opkgtun3");
        x
    }

    fn records(&self, tunnels: Value) {
        put(self.t.join("data/core.json"), &json!({"schema": 1, "tunnels": tunnels}).to_string());
    }

    /// Поднятый интерфейс NDMS.
    fn iface(&self, id: &str, desc: &str) {
        self.f.set_iface(id, json!({"description": desc, "state": "up", "conf-layer": "running", "summary": {"layer": {"conf": "running"}}}));
    }

    fn awg_dev(&self, dev: &str) {
        put(self.t.join("root/sys/class/net").join(dev).join("uevent"), "DEVTYPE=amneziawg\n");
    }

    fn kmod(&self, refcnt: &str) {
        put(self.t.join("root/sys/module/amneziawg/refcnt"), refcnt);
    }

    async fn run(&mut self) -> Result<(), String> {
        let cfg = self.cfg.take().unwrap_or_else(|| config(&self.t, &self.tokens));
        cleanup_with(&self.t.join("data"), &self.t.join("root"), cfg, self.rec.clone()).await
    }

    fn core(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.t.join("data/core.json")).unwrap()).unwrap()
    }

    /// Снятые интерфейсы по порядку.
    fn removed(&self) -> Vec<String> {
        let id = |p: Value| p["interface"].as_object()?.iter().find(|(_, v)| v["no"] == true).map(|(k, _)| k.clone());
        self.f.posts().into_iter().filter_map(id).collect()
    }

    fn count(&self, line: &str) -> usize {
        self.rec.lines().iter().filter(|l| l.ends_with(line)).count()
    }

    fn has(&self, p: &str) -> bool {
        self.t.join(p).symlink_metadata().is_ok()
    }
}

// Мутации: `record::remove` вместо `release` → записей нет; сохранение раньше туннелей → за ним есть
// снятие; без `hold_for_edit` → сохранений больше одного; `unload_idle` раньше `uninstall::all` → `rmmod`
// не вызван; без последней строки → красный.
#[tokio::test(start_paused = true)]
async fn cleanup_q3_removes_tunnels_keeps_records() {
    let mut x = Env::two().await;
    x.kmod("0\n");
    // Медленный роутер: без удержания срок сохранения истекает между туннелями.
    x.f.list_delay(Duration::from_secs(10));
    log::take_lines();
    let mut want = x.core();
    x.run().await.unwrap();
    assert_eq!(x.removed(), ["OpkgTun3", "Wireguard2"]);
    let lines = x.rec.lines();
    let at = |l: &str| lines.iter().position(|x| x.ends_with(l)).unwrap_or_else(|| panic!("{l}: {lines:?}"));
    assert!(at("link del dev opkgtun3") < at("route del 192.0.2.1/32 dev ppp0 proto boot"), "{lines:?}");
    assert!(at("route del 192.0.2.1/32 dev ppp0 proto boot") < at("rmmod amneziawg"), "{lines:?}");
    assert!(!x.has("root/sys/class/net/opkgtun3"));
    for id in [A, B] {
        want["tunnels"][id].as_object_mut().unwrap().remove("owned");
    }
    assert_eq!(x.core(), want);
    let posts = x.f.posts();
    assert_eq!((saves(&x.f).len(), posts.last().is_some_and(awgm_devkit::is_save)), (1, true), "{posts:?}");
    let said = log::take_lines();
    let data = x.t.join("data");
    assert_eq!(said.last(), Some(&format!("I остались настройки: {}, записей туннелей: 2", data.display())));
}

// Прерванное доделывает следующий запуск: `owned` отказавшего цел. Мутации: выход на первом отказе →
// Wireguard2 остался; отказ не в итоге → `Ok`; `release` и отказавшему → OpkgTun3 забыт — красный.
// Метки у него нет: по ней интерфейс нашёлся бы и без `owned`.
#[tokio::test(start_paused = true)]
async fn cleanup_tunnel_refusal_does_not_stop_rest() {
    let mut x = Env::two().await;
    x.f.set_iface("OpkgTun3", json!({"description": ""}));
    x.f.set_iface("Wireguard8", json!({"description": "[awgm:gone/s1]"}));
    x.f.rule(r#""OpkgTun3":{"no":true}"#, Reply::Status("занят"));
    // Подмена на tun сняла бы доказательство «живое amneziawg без метки».
    x.rec.rule("link del dev opkgtun3", Run::Fail);
    let e = x.run().await.unwrap_err();
    assert!(e.contains("туннель первый (t-aaaaaa): ") && !e.contains("второй"), "{e}");
    assert_eq!(x.removed(), ["Wireguard8", "Wireguard2"]);
    assert_eq!(*x.tokens.list.lock().unwrap(), [(2, "xkeen"), (4, "awg-manager")]);
    let core = x.core();
    assert_eq!((core["tunnels"][A]["owned"]["link"]["ndms"].as_str(), core["tunnels"][B].get("owned")), (Some("OpkgTun3"), None), "{core}");

    x.rec.unrule("link del dev opkgtun3");
    let e = x.run().await.unwrap_err();
    assert!(e.contains("туннель первый (t-aaaaaa): ") && e.contains("занят"), "{e}");
    assert_eq!(x.count("route del 192.0.2.1/32 dev ppp0 proto boot"), 1);
}

// `refcnt` устройств не видит. Мутации: выгружать всегда → `rmmod` при 1 и при живом устройстве; не
// смотреть sysfs → при живом устройстве; не выгружать → ни разу; занятый — отказ → `Err` — красный.
#[tokio::test(start_paused = true)]
async fn cleanup_unloads_kmod_only_when_idle() {
    for (refcnt, dev, want) in [("0\n", None, 1), ("1\n", None, 0), ("0\n", Some("awg0"), 0)] {
        let mut x = Env::new().await;
        x.kmod(refcnt);
        dev.inspect(|d| x.awg_dev(d));
        log::take_lines();
        x.run().await.unwrap();
        assert_eq!(x.count("rmmod amneziawg"), want, "{refcnt:?} {dev:?}");
        let told = log::take_lines().iter().any(|l| l.contains("amneziawg занят"));
        assert_eq!(told, want == 0, "{refcnt:?} {dev:?}");
    }
}

// Мутации: удалять всегда → файлы при полном списке; никогда → остались при сломанном; смотреть только
// `awgm-core` → остались без init-скрипта; IPK по одному `.ipk` → снесён чужой; недокачанное
// не узнано; IPK удалять всегда → нет устанавливаемого; `/var/run/awgm-core` не снимать — красный.
#[tokio::test(start_paused = true)]
async fn cleanup_removes_package_files_only_on_broken_list() {
    let (core, init) = ("/opt/bin/awgm-core\t0100755\n", "/opt/etc/init.d/S99awgm\n");
    let full = format!("{core}{init}");
    let cases = [(Some(full.as_str()), true), (None, true), (Some(""), false), (Some(core), false), (Some(init), false)];
    for (list, kept) in cases {
        let mut x = Env::two().await;
        let root = x.t.join("root");
        let in_dirs = leftovers::PACKAGE_DIRS.iter().map(|d| format!("{d}/x"));
        let files: Vec<PathBuf> = leftovers::PACKAGE_FILES.iter().map(|f| f.to_string()).chain(in_dirs).map(|f| put(under(&root, f), "x")).collect();
        list.map(|l| put(under(&root, "/opt/lib/opkg/info/awgm.list"), l));
        let ipk = ["awgm_3.0.0_mipsel-3.4-kn.ipk", "awgm_3.0.1.ipk", "nano_1.ipk", "awgm_3.0.2.ipk.0123456789abcdef.part", "awgm_x.part"].map(|n| put(under(&root, "/opt/tmp").join(n), "x"));
        // Путь у процесса относительный.
        put(under(&root, "/proc/77/cmdline"), "opkg\0install\0./awgm_3.0.1.ipk\0");
        put(under(&root, RUN_DIR).join("crash.json"), "{}");
        x.run().await.unwrap();
        assert!(files.iter().all(|p| p.exists() == kept), "{list:?}");
        assert_eq!(ipk.map(|p| p.exists()), [false, true, true, false, true]);
        assert!(!x.has("root/var/run/awgm-core"));
        assert_eq!(x.core()["tunnels"].as_object().unwrap().len(), 2);
    }
}

// Мутация: снимать записанный за туннелем интерфейс, не спрашивая NDMS → `no interface` на отсутствующий,
// красный.
#[tokio::test(start_paused = true)]
async fn cleanup_twice_is_ok() {
    let mut x = Env::two().await;
    x.kmod("0\n");
    let module = x.t.join("root/sys/module/amneziawg");
    x.rec.rule("amneziawg", Run::Call(Box::new(move || std::fs::remove_dir_all(&module).unwrap())));
    x.run().await.unwrap();
    // Запись цела, а запуск мог оборваться раньше, чем за ней забыто снятое.
    let mut core = x.core();
    core["tunnels"][B]["owned"] = link("nativewg", "Wireguard2", "nwg2");
    put(x.t.join("data/core.json"), &core.to_string());
    x.f.clear();
    let ran = x.rec.lines().len();
    x.run().await.unwrap();
    assert_eq!((x.removed(), x.rec.lines().len()), (vec![], ran));
    assert_eq!(x.core()["tunnels"][B].get("owned"), None);
}

// Переименованный пользователем интерфейс остаётся, свой маршрут мимо него — нет, и общий адрес второго
// туннеля его не держит. Мутации: `Foreign` — отказ → `Err`; без `leave` → маршрут остался; `leave` маршрут
// не забывает → `route del` не вызван ни разу; без `release` → чужой интерфейс числится за туннелем —
// красный.
#[tokio::test(start_paused = true)]
async fn cleanup_leaves_foreign_interface() {
    let mut x = Env::new().await;
    x.records(json!({A: tunnel_record("первый", "kernel", route(link("kernel", "OpkgTun3", "opkgtun3"))),
        B: tunnel_record("второй", "kernel", route(json!({})))}));
    x.iface("OpkgTun3", "Home VPN");
    x.iface("Wireguard7", "дом [awgm:awg0]");
    log::take_lines();
    x.run().await.unwrap();
    assert_eq!((x.removed(), x.count("route del 192.0.2.1/32 dev ppp0 proto boot")), (vec![], 1));
    assert!(log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("OpkgTun3 оставлена пользователю")));
    assert_eq!(x.core()["tunnels"][A].get("owned"), None);
}

// B25. id родителя меньше: порядок записей — обратный нужному. Мутация: по порядку записей → красный.
#[tokio::test(start_paused = true)]
async fn cleanup_removes_children_before_parents() {
    let mut x = Env::two().await;
    let mut core = x.core();
    core["tunnels"][B]["wan"] = json!({"tunnel": A});
    put(x.t.join("data/core.json"), &core.to_string());
    x.run().await.unwrap();
    assert_eq!(x.removed(), ["Wireguard2", "OpkgTun3"]);
}

// Интерфейсы с меткой туннеля: записи нет вовсе, запись держит другой или никакого. Прокси с такой меткой ядро не
// создаёт. Мутации: сирот не искать → остались; без `down` → его нет; не смотреть на вид → снесён прокси;
// не удалять остаток устройства → `opkgtun5` цел; искать и у записи без `link` → Wireguard9 снят дважды —
// красный.
#[tokio::test(start_paused = true)]
async fn cleanup_removes_labelled_strays() {
    let mut x = Env::two().await;
    let mut core = x.core();
    core["tunnels"]["t-dddddd"] = tunnel_record("третий", "nativewg", json!({}));
    x.records(core["tunnels"].take());
    x.iface("Wireguard9", "третий [awgm:t-dddddd]");
    x.iface("OpkgTun5", "старый [awgm:t-cccccc]");
    x.iface("Wireguard6", "второй [awgm:t-bbbbbb]");
    x.iface("Proxy7", "x [awgm:t-cccccc]");
    x.f.rule(r#""name":"OpkgTun5""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"opkgtun5"}}}"#));
    x.awg_dev("opkgtun5");
    x.run().await.unwrap();
    assert_eq!(x.removed(), ["OpkgTun3", "Wireguard2", "Wireguard9", "OpkgTun5", "Wireguard6"]);
    let posts = x.f.posts();
    let at = |v: Value| posts.iter().position(|p| *p == v).unwrap_or_else(|| panic!("{v}: {posts:?}"));
    assert!(at(json!({"interface": {"OpkgTun5": {"up": false}}})) < at(no("OpkgTun5")));
    assert!(!x.has("root/sys/class/net/opkgtun5"));
}

// Молчащий NDMS спрашивают о туннелях один раз. Мутация: `confirm_all` без выхода → отказ на каждый
// туннель, красный.
#[tokio::test(start_paused = true)]
async fn cleanup_unread_list_is_one_failure() {
    let mut x = Env::two().await;
    x.f.rule("", Reply::FailList);
    let e = x.run().await.unwrap_err();
    assert_eq!((e.matches("t-aaaaaa").count(), e.matches("t-bbbbbb").count()), (1, 1), "{e}");
    assert_eq!((x.removed(), x.core()["tunnels"][A]["owned"]["link"]["ndms"].as_str()), (vec![], Some("OpkgTun3")));
}

// Записей нет или они неизвестны: сказано, что не проверено, а не «туннели не сняты ()». Мутация: одна строка на
// оба случая → красный.
#[tokio::test(start_paused = true)]
async fn cleanup_unread_list_without_records_is_honest() {
    for core in [None, Some("{")] {
        let mut x = Env::new().await;
        core.map(|t| put(x.t.join("data/core.json"), t));
        x.f.rule("", Reply::FailList);
        let e = x.run().await.unwrap_err();
        assert!(e.contains("не проверено, остались ли интерфейсы туннелей: список интерфейсов NDMS не прочитан: ") && !e.contains("не сняты"), "{e}");
    }
}

// Нечитаемый `core.json` (новее, испорчен, не файл) остаётся как был, а снято всё, что узнаётся без него:
// интерфейсы по меткам, порты, `amneziawg`, скрипты, токены, остатки. Мутации: `load_core(…)?` → не снято ничего;
// отказ не в итоге → `Ok`; прежняя последняя строка → «записей туннелей: 0» — красный.
#[tokio::test(start_paused = true)]
async fn cleanup_unreadable_core_json_still_clears() {
    let newer = json!({"schema": 2, "tunnels": {}}).to_string();
    for (text, why) in [(Some(newer.as_str()), "schema 2, ожидалась schema 1"), (Some("{\n oops"), "строка 2"), (None, "os error 21")] {
        let mut x = Env::two().await;
        x.kmod("0\n");
        x.f.rule(r#""name":"OpkgTun3""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"opkgtun3"}}}"#));
        x.f.acl(|l, _| *l = vec![awgm_devkit::port_line("USER", "aa", 2053)]);
        let core = x.t.join("data/core.json");
        match text {
            Some(t) => drop(put(core.clone(), t)),
            None => {
                std::fs::remove_file(&core).unwrap();
                std::fs::create_dir(&core).unwrap();
            }
        }
        let left = [put(x.t.join("root/opt/etc/ndm/ifcreated.d/50-awgm-core.sh"), "x"), put(under(&x.t.join("root"), RUN_DIR).join("crash.json"), "{}")];
        let was = core.metadata().unwrap();
        log::take_lines();
        let e = x.run().await.unwrap_err();
        assert!(e.starts_with(&format!("{}: ", core.display())) && e.contains(why) && !e.contains("; "), "{e}");
        assert_eq!((x.removed(), x.count("rmmod amneziawg")), (vec!["OpkgTun3".to_owned(), "Wireguard2".to_owned()], 1));
        assert_eq!((x.f.acl(|l, _| l.len()), left.iter().any(|p| p.exists())), (0, false));
        assert_eq!(*x.tokens.list.lock().unwrap(), [(2, "xkeen"), (4, "awg-manager")]);
        assert!(x.f.posts().last().is_some_and(awgm_devkit::is_save));
        let now = core.metadata().unwrap();
        assert_eq!((now.ino(), now.modified().unwrap(), std::fs::read_to_string(&core).ok().as_deref()), (was.ino(), was.modified().unwrap(), text));
        assert_eq!(std::fs::read_dir(x.t.join("data")).unwrap().count(), 1, "рядом что-то создано");
        let said = log::take_lines().pop().unwrap();
        assert!(said.starts_with(&format!("W {} не прочитан", core.display())) && said.contains("127.0.0.1:9009 и на порт панели (если его не меняли — 2222)"), "{said}");
    }
}
