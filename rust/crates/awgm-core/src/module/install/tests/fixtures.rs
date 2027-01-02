//! Стенд установщика: ядро, фейки загрузки и носителя, помощники проверок.

use super::*;
pub(super) const HOOK_FILE: &str = "ndm/netfilter.d/50-awgm-aa-x.sh";
/// Живёт, пока не попросят выйти.
pub(super) const RUN: &str = "echo up > \"$AWGM_MODULE_DIR/up\"; exec sleep 1000";
pub(super) const NO_HOOK: &str = "echo хук >> \"$D/log\"";

/// Ядро с модулями каталога в `<d>/mods` и всем, что удаление трогает: интерфейс `[awgm:aa/s1]`,
/// файл хука `aa`, `data/{aa,bb}.json`, `data/amneziawg.ko`. Скрипты видят `$D` — каталог теста,
/// с FIFO `at` (скрипт → тест), `gate` (тест → скрипт) и журналом `log`.
pub(super) struct Ix {
    pub(super) f: FakeNdms,
    pub(super) d: TmpDir,
    pub(super) w: World,
    pub(super) m: Modules,
    pub(super) ex: Exclusive,
    pub(super) inst: Installer,
    pub(super) access: crate::auth::access::Access,
    pub(super) app: axum::Router,
    pub(super) tap: mpsc::UnboundedReceiver<Arc<Event>>,
    pub(super) via: crate::update::Via,
    pub(super) listing: watch::Sender<Listing>,
    /// Повод обновить модули: путь загрузок появился или получен новый список.
    pub(super) wan: watch::Sender<u64>,
    /// FIFO открыты на чтение и запись до конца теста (см. `sup::tests::Mx`).
    _fifos: Vec<File>,
    _hooks: mpsc::Sender<Hook>,
}

pub(super) fn name(s: &str) -> ModuleName {
    s.parse().unwrap()
}

/// Модуль группы `routing` в раскладке установленного: `<d>/mods/<имя>/{current → 1.0, 1.0/}`.
pub(super) fn put(d: &Path, n: &str, body: &str, f: impl FnOnce(&mut Manifest)) -> Installed {
    put_at(d, n, "1.0", body, f)
}

/// То же с каталогом версии `v`; манифест — на диске.
pub(super) fn put_at(d: &Path, n: &str, v: &str, body: &str, f: impl FnOnce(&mut Manifest)) -> Installed {
    let i = module(&d.join("stage"), n, &format!("D='{}'\n{body}", d.display()));
    let home = d.join("mods").join(n);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::rename(&i.dir, home.join(v)).unwrap();
    std::os::unix::fs::symlink(v, home.join("current")).unwrap();
    let i = edit(i, |m| {
        m.exclusive = Some(Decl { group: "routing".into(), locks: vec![] });
        f(m);
    });
    std::fs::write(home.join(v).join("manifest.json"), serde_json::to_vec(&*i.manifest).unwrap()).unwrap();
    Installed { dir: home.join("current"), ..i }
}

/// Модуль версии ядра, как его ставит установщик.
pub(super) fn own(d: &Path, n: &str, body: &str) -> Vec<Found> {
    vec![Found::Ok(put_at(d, n, crate::VERSION, body, |_| {}))]
}

/// Содержимое архива `n`, которое распакует помощник: `<d>/tree/<n>/`, `bin` — копия
/// `/bin/true` без права на запуск, группа — `routing`.
/// Модуль `aa`, у которого `current` — настоящий каталог, а не ссылка.
pub(super) fn real_current(d: &Path, body: &str) -> Vec<Found> {
    let i = put(d, "aa", body, |_| {});
    std::fs::remove_file(d.join("mods/aa/current")).unwrap();
    std::fs::rename(d.join("mods/aa/1.0"), d.join("mods/aa/current")).unwrap();
    vec![Found::Ok(i)]
}

pub(super) fn tree(d: &Path, n: &str, f: impl FnOnce(&mut Manifest)) {
    let t = d.join("tree").join(n);
    std::fs::create_dir_all(&t).unwrap();
    let mut m = crate::grant::manifest(&[]);
    m.name = name(n);
    m.bin = "awgm-mod".into();
    m.exclusive = Some(Decl { group: "routing".into(), locks: vec![] });
    f(&mut m);
    std::fs::write(t.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    std::fs::copy("/bin/true", t.join("awgm-mod")).unwrap();
    std::fs::set_permissions(t.join("awgm-mod"), std::fs::Permissions::from_mode(0o644)).unwrap();
}

/// Фейк `awgm-fetch`: `<d>/argv`, `<d>/reqs` — чем и с каким запросом звали; дальше —
/// `<d>/fetch.sh`, где `$dir` — куда распаковать, `$n` — имя модуля, `$V` — версия ядра.
fn fake_fetch(d: &Path) {
    executable(&d.join("awgm-fetch"), &format!(
        "#!/bin/sh\nD='{}'\nV='{}'\n{}",
        d.display(),
        crate::VERSION,
        r#"echo "$*" >> "$D/argv"
req=$(cat)
printf '%s\n' "$req" >> "$D/reqs"
dir=${req##*\"dir\":\"}
dir=${dir%%\"*}
n=${dir%/.new}
n=${n##*/}
. "$D/fetch.sh"
"#
    ));
    std::fs::write(d.join("fetch.sh"), GOT).unwrap();
}

/// Удачный запуск помощника.
pub(super) const GOT: &str = r#"cp -r "$D/tree/$n" "$dir"
echo "download 7 7"; echo verify; echo "unpack 9 9"
echo "done 0000000000000000000000000000000000000000000000000000000000000000 7 9"
"#;

/// Свободное место — число в `<d>/space`, а пока есть `.staging` — в `<d>/space.staged`; файла
/// нет — неизвестно. Накопитель — ubifs, если есть `<d>/ubifs`.
pub(super) fn space(modules: &Path) -> Option<(u64, bool)> {
    let d = modules.parent()?;
    let f = if modules.join(".staging").exists() { "space.staged" } else { "space" };
    Some((std::fs::read_to_string(d.join(f)).ok()?.parse().unwrap(), d.join("ubifs").exists()))
}

pub(super) fn catalog() -> Catalog {
    let other = if disk::ARCH == "mipsel" { "mips" } else { "mipsel" };
    catalog_of(&[("aa", disk::ARCH, &[]), ("bb", disk::ARCH, &["aa"]), ("cc", other, &[])])
}

/// Каталог выпуска: имя, архитектура архива, `requires`.
pub(super) fn catalog_of(mods: &[(&str, &str, &[&str])]) -> Catalog {
    let ar = json!({"url": "https://h/a?key=SECRET", "size": 7, "unpackedSize": 9, "sha256": "0".repeat(64)});
    let entry = |(n, arch, req): &(&str, &str, &[&str])| {
        json!({"name": n, "version": crate::VERSION, "contract": awgm_proto::CONTRACT, "routes": [], "title": {"ru": format!("М {n}"), "en": n}, "description": {"ru": "о", "en": "d"}, "group": "rules", "requires": req, "archives": {*arch: ar}})
    };
    let c = json!({"modules": mods.iter().map(entry).collect::<Vec<_>>()});
    Catalog::parse(c.to_string().as_bytes()).unwrap()
}

/// Установщик без обновления на старте.
pub(super) async fn ix(mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
    ix_of(catalog(), launch, mods).await
}

/// Старт ядра с каталогом `mods` (имя и `requires`): `spawn` уже подал заявку обновления, но
/// до первого ожидания теста она не исполняется — `fetch` и `space` ещё можно задать.
pub(super) async fn ux(mods: &[(&str, &[&str])], found: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
    let mods: Vec<_> = mods.iter().map(|(n, req)| (*n, disk::ARCH, *req)).collect();
    ix_of(catalog_of(&mods), spawn, found).await
}

/// Модуль беты 3–6 (без номера контракта) версии `0.9` и архив новой.
pub(super) fn stale(d: &Path, n: &str) -> Found {
    tree(d, n, |_| {});
    Found::Ok(put_at(d, n, "0.9", "exit 0", |m| (m.version, m.contract) = ("0.9".into(), None)))
}

/// Помощник отказывает модулю `n`, прочим — удача.
pub(super) fn refuse(n: &str) -> String {
    format!("[ $n = {n} ] && {{ echo 'E сеть' >&2; exit 10; }}\n{GOT}")
}

pub(super) async fn ix_of(catalog: Catalog, start: fn(Ctx, watch::Receiver<Listing>, watch::Receiver<u64>) -> Installer, mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
    let d = TmpDir::new("inst");
    let mods = mods(&d);
    let mut fifos = Vec::new();
    let mut open = |p: PathBuf| fifos.push(File::options().read(true).write(true).open(p).unwrap());
    for f in ["at", "gate"] {
        fifo(&d.join(f));
        open(d.join(f));
    }
    for i in &mods {
        if let Found::Ok(i) = i {
            open(i.dir.join("up"));
        }
    }
    for (f, text) in [(HOOK_FILE, "#!/bin/sh"), ("data/aa.json", "{}"), ("data/bb.json", "{}"), ("data/amneziawg.ko", "ko")] {
        std::fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
        std::fs::write(d.join(f), text).unwrap();
    }
    fake_fetch(&d);
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard1", json!({"description": "[awgm:aa/s1]"}));
    let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
    let (hooks, rx) = mpsc::channel(HOOKS_CAP);
    let t = supervisor::spawn(w.clone(), rx, Box::new(File::open("/dev/urandom").unwrap()), || 1);
    let tap = w.bus.tap();
    let reg = Registry::new(mods).unwrap();
    let ex = Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), reg.clone());
    let p = Paths { run: d.join("run"), data: d.join("data"), fetch: d.join("awgm-fetch") };
    let m = crate::module::spawn(reg, p, w.bus.clone(), Some(t.clone()), Boot::Run);
    let cfg = Cfg { modules: d.join("mods"), ndm: d.join("ndm"), data: d.join("data"), fetch: d.join("awgm-fetch"), space };
    let access = crate::testutil::access(&w, &d);
    let via = crate::update::Via(t.clone());
    let app = crate::testutil::app(&w, &d, t, m.clone(), access.clone());
    let listing = watch::channel(Listing { catalog: Arc::new(catalog), ..Listing::default() }).0;
    let wan = watch::channel(0).0;
    let inst = start(Ctx { cfg, catalog: Default::default(), modules: m.clone(), exclusive: ex.clone(), ports: app.ports.clone(), publications: app.publications.clone(), guests: app.guests.clone(), unrestored: app.backup.unrestored().clone(), ndms: w.ndms.clone(), bus: w.bus.clone(), via: Some(via.clone()) }, listing.subscribe(), wan.subscribe());
    let app = http::router(App { exclusive: ex.clone(), installer: inst.clone(), ..app });
    crate::log::take_lines();
    Ix { f, d, w, m, ex, inst, access, app, tap, via, listing, wan, _fifos: fifos, _hooks: hooks }
}

impl Ix {
    pub(super) fn has(&self, f: &str) -> bool {
        self.d.join(f).symlink_metadata().is_ok()
    }

    /// Журнал скриптов.
    pub(super) fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.d.join("log")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    /// Строка из FIFO; чтение в `spawn_blocking` держит приостановленные часы.
    pub(super) async fn line(&self, f: &str) -> String {
        let p = self.d.join(f);
        let mut s = String::new();
        within(tokio::task::spawn_blocking(move || {
            std::io::BufRead::read_line(&mut std::io::BufReader::new(File::open(p).unwrap()), &mut s).unwrap();
            s.trim().to_owned()
        }))
        .await
        .unwrap()
    }

    pub(super) fn gate(&self) {
        std::fs::write(self.d.join("gate"), "\n").unwrap();
    }

    /// Дождаться смены состояния по событию: до первого запуска модуль тоже `stopped`.
    pub(super) async fn until(&mut self, n: &str, state: ModuleState) {
        let want = Event::Core(CoreEvent::ModuleChanged { name: name(n), state });
        while *self.tap.recv().await.unwrap() != want {}
    }

    /// Модуль работает и держит право группы.
    pub(super) async fn running_holder(&mut self, n: &str) -> i32 {
        self.line(&format!("mods/{n}/current/up")).await;
        self.m.ready(&name(n), awgm_proto::CONTRACT).await.unwrap();
        self.until(n, ModuleState::Running).await;
        self.ex.take(&name(n)).await.unwrap();
        self.m.pid(n).unwrap()
    }

    /// Право на маршрутизацию записано за модулем `n`.
    pub(super) async fn claim_right(&self, n: &str) {
        let holder = name(n);
        self.w.store.update(move |c| {
            c.exclusive.insert("routing".into(), holder);
            Ok::<(), ()>(())
        }).await.unwrap();
    }

    pub(super) fn right(&self) -> Option<String> {
        self.w.store.get().exclusive.get("routing").map(|n| n.as_str().to_owned())
    }

    /// Сколько операций начато, судя по ещё не прочитанным событиям.
    pub(super) fn begun(&mut self) -> usize {
        std::iter::from_fn(|| self.tap.try_recv().ok()).filter(|e| **e == changed("install")).count()
    }

    /// Час без повода после `finished`: установщик ничего не начал. Часы сами идут, только когда рантайму нечего
    /// делать; `h` — их удержание.
    pub(super) async fn quiet(&mut self, h: std::sync::mpsc::Sender<()>) -> std::sync::mpsc::Sender<()> {
        drop(h);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert_eq!(self.begun(), 0);
        hold()
    }

    pub(super) fn wan_up(&self) {
        self.wan.send_modify(|n| *n += 1);
    }

    /// Модуль остался прежним.
    pub(super) fn old(&self, n: &str) {
        assert_eq!((self.link(n).as_deref(), self.has(&format!("mods/{n}/0.9/run.sh"))), (Some("0.9"), true));
    }

    /// Конец операции; следом уже могла начаться другая.
    pub(super) async fn finished(&mut self) {
        while *self.tap.recv().await.unwrap() != changed("finished") {}
    }

    /// Конец операции, за которой другой нет; возврат — её отказ.
    pub(super) async fn done(&mut self, n: &str) -> Option<OpError> {
        self.finished().await;
        assert!(self.inst.view().operation.is_none());
        self.inst.view().errors.get(&name(n)).map(|f| f.error.clone())
    }

    pub(super) async fn uninstall(&mut self, n: &str, settings: Settings, force: bool) -> Option<OpError> {
        self.inst.uninstall(n, settings, force).await.unwrap();
        self.done(n).await
    }

    pub(super) async fn install(&mut self, n: &str) -> Option<OpError> {
        self.inst.install(n).await.unwrap();
        self.done(n).await
    }

    /// Запросы, полученные помощником, по порядку.
    pub(super) fn reqs(&self) -> Vec<Value> {
        let s = std::fs::read_to_string(self.d.join("reqs")).unwrap_or_default();
        s.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// Модули, за которыми звали помощника.
    pub(super) fn fetched(&self) -> Vec<String> {
        let of = |r: Value| Path::new(r["dir"].as_str().unwrap()).parent().unwrap().file_name().unwrap().to_str().unwrap().to_owned();
        self.reqs().into_iter().map(of).collect()
    }

    pub(super) fn fetch(&self, body: &str) {
        std::fs::write(self.d.join("fetch.sh"), body).unwrap();
    }

    pub(super) fn link(&self, n: &str) -> Option<String> {
        Some(std::fs::read_link(self.d.join("mods").join(n).join("current")).ok()?.to_str().unwrap().to_owned())
    }

    /// Имена в `<d>/<dir>`, по алфавиту.
    pub(super) fn ls(&self, dir: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.d.join(dir)).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    /// Установлена версия ядра и ничего кроме неё; прежних файлов нет.
    pub(super) fn fresh(&self, n: &str) {
        assert_eq!(self.link(n).as_deref(), Some(crate::VERSION));
        assert_eq!(self.ls(&format!("mods/{n}")), [crate::VERSION, "current"]);
        assert_eq!(self.ls(&format!("mods/{n}/current")), ["awgm-mod", "manifest.json"]);
    }

    pub(super) fn code(&self, n: &str) -> Option<Code> {
        self.inst.view().errors.get(&name(n)).map(|f| f.error.code)
    }

    /// Имена отказов каталога и `kind` каждого — как в ответе ручки.
    pub(super) async fn kinds(&self) -> Value {
        let c = self.call("GET", "/api/modules/catalog", "").await.1;
        c["errors"].as_object().unwrap().iter().map(|(n, e)| (n.clone(), e["kind"].clone())).collect()
    }

    pub(super) async fn call(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let req = Request::builder().method(method).uri(path).body(Body::from(body.to_owned())).unwrap();
        let r = self.app.clone().oneshot(req).await.unwrap();
        let s = r.status().as_u16();
        let b = r.into_body().collect().await.unwrap().to_bytes();
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    pub(super) async fn row(&self, n: &str) -> Option<Value> {
        self.call("GET", "/api/modules", "").await.1.as_array().unwrap().iter().find(|r| r["name"] == n).cloned()
    }

    /// Сколько раз NDMS просили снести `Wireguard1`.
    pub(super) fn removals(&self) -> usize {
        self.f.posts().into_iter().filter(|p| *p == forms::remove("Wireguard1")).count()
    }

    /// Модуль установлен, остановлен и свободен: запускается.
    pub(super) async fn intact(&mut self, n: &str) {
        assert!(self.has(&format!("mods/{n}/current/run.sh")) && self.has(&format!("data/{n}.json")));
        assert_eq!(self.m.state(n), Some(ModuleState::Stopped));
        self.m.start(n).await.unwrap();
        self.line(&format!("mods/{n}/current/up")).await;
    }

    /// От `aa` не осталось ничего, кроме настроек.
    pub(super) async fn gone(&self) {
        assert_eq!((self.has("mods/aa"), self.has(HOOK_FILE), self.right(), self.row("aa").await), (false, false, None, None));
    }

    pub(super) async fn fin(self) {
        let i = self.inst.shutdown();
        self.m.shutdown().await;
        i.await;
    }

    /// Строки `E` о модулях; читатель spool снесённого каталога пишет свои.
    pub(super) fn errors(&self) -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.starts_with("E модуль ") || l.starts_with("E [")).collect()
    }
}

pub(super) fn port_line(module: &str, n: u16) -> Value {
    awgm_devkit::port_line("USER", module, n)
}

impl Ix {
    /// Порты `aa`: заявка со строкой и строка без заявки; рядом — порт `bb` и правило человека.
    pub(super) async fn ports(&self) {
        for (who, n) in [("aa", 2053), ("bb", 2055)] {
            let c = crate::module::ports::PortClaim { module: name(who), on: ["PPPoE0".to_owned()].into(), closed: BTreeSet::new(), off: false };
            self.w.store.update(move |d| { d.ports.insert(format!("tcp/{n}").parse().unwrap(), c); Ok::<(), ()>(()) }).await.unwrap();
        }
        let mut ssh = port_line("x", 22);
        ssh["description"] = "ssh".into();
        self.f.acl(|l, _| *l = vec![ssh, port_line("aa", 2053), port_line("aa", 2054), port_line("bb", 2055)]);
    }

    /// Порты из описаний строк и порты заявок.
    pub(super) fn open(&self) -> (Vec<String>, Vec<String>) {
        let lines = self.f.acl(|l, _| l.iter().map(|l| l["destination-port"].as_str().unwrap().to_owned()).collect());
        (lines, self.w.store.get().ports.keys().map(ToString::to_string).collect())
    }
}

impl Ix {
    /// Публикация `cloud` модуля `aa`: заявка и запись.
    pub(super) async fn publication(&self) {
        let p = json!({"owned": ["cloud"], "claims": {"cloud": {"aa": [{"pathPrefix": "/", "target": {"port": 8080}}]}}});
        let p: crate::module::publications::Published = serde_json::from_value(p).unwrap();
        self.w.store.update(move |d| { d.publications = p; Ok::<(), ()>(()) }).await.unwrap();
        self.f.proxies(|p| drop(p.insert("cloud".into(), json!({}))));
    }

    /// Имена записей роутера и раздел `core.json`.
    pub(super) fn published(&self) -> (Vec<String>, Value) {
        let records = self.f.proxies(|p| p.keys().cloned().collect());
        (records, serde_json::to_value(&self.w.store.get().publications).unwrap())
    }
}

impl Ix {
    /// `POST /api/modules/apply`; `gone` — имя и что с настройками.
    pub(super) async fn apply(&self, put: &[&str], gone: &[(&str, &str)]) -> (u16, Value) {
        let gone: Vec<_> = gone.iter().map(|(n, s)| json!({"name": n, "settings": s})).collect();
        self.call("POST", "/api/modules/apply", &json!({"install": put, "uninstall": gone}).to_string()).await
    }

    /// Набор принят и дошёл до конца.
    pub(super) async fn applied(&mut self, put: &[&str], gone: &[(&str, &str)]) {
        assert_eq!(self.apply(put, gone).await.0, 202);
        self.finished().await;
        let v = self.inst.view();
        assert!(v.operation.is_none() && v.steps.is_empty());
    }

    /// Набор принят; возврат — его номер.
    pub(super) async fn started(&self, put: &[&str], gone: &[(&str, &str)]) -> u64 {
        let (s, v) = self.apply(put, gone).await;
        assert_eq!(s, 202, "{v}");
        v["id"].as_u64().unwrap()
    }

    /// `DELETE /api/modules/operation/{id}`.
    pub(super) async fn abort(&self, id: u64) -> (u16, Value) {
        self.call("DELETE", &format!("/api/modules/operation/{id}"), "").await
    }

    /// Шаги набора: имя, вид, состояние.
    pub(super) async fn steps(&self) -> Vec<String> {
        let c = self.catalog().await;
        let s = |v: &Value| v.as_str().unwrap().to_owned();
        c["operation"]["steps"].as_array().unwrap().iter().map(|v| format!("{}/{}/{}", s(&v["name"]), s(&v["kind"]), s(&v["state"]))).collect()
    }
}

impl Ix {
    /// `probe` до конца; возврат — его отказ, не отнесённый к модулю.
    pub(super) async fn probe(&mut self, url: &str) -> Option<OpError> {
        self.inst.probe(url).await.unwrap();
        self.finished().await;
        assert!(self.inst.view().operation.is_none());
        self.inst.view().probe_error.map(|f| f.error)
    }

    pub(super) async fn confirm(&mut self, n: &str, c: char) -> Option<OpError> {
        self.inst.confirm(&sha(c), None).await.unwrap();
        self.done(n).await
    }

    /// Имя и версия неподтверждённого.
    pub(super) fn pending(&self) -> Option<(String, String)> {
        self.inst.view().pending.map(|p| (p.manifest.name.to_string(), p.manifest.version.clone()))
    }

    pub(super) async fn catalog(&self) -> Value {
        self.call("GET", "/api/modules/catalog", "").await.1
    }

    pub(super) fn origin(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.d.join("mods/x-foo/current/origin.json")).unwrap()).unwrap()
    }
}
