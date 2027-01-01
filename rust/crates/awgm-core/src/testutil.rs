//! Общий харнесс тестов ядра. Временный каталог, фейк RCI и spool хуков живут в `awgm-devkit`
//! (его же берут модули); здесь — стражи прод-кода, захват хуков стенда и адаптер `Spool` к `Hook`.

use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

pub(crate) use awgm_devkit::{FakeNdms, Reply, Req, TmpDir, by_itself, read_req, resp, tunnel_interface};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::sync::mpsc::UnboundedReceiver;
use tower::ServiceExt;

use crate::auth::Auth;
use crate::auth::access::Access;
use crate::auth::limit::Peer;
use crate::auth::shadow::ShadowFiles;
use crate::bus::{Bus, Event};
use crate::http::{self, App};
use crate::module::disk::empty_catalog;
use crate::module::exclusive::Exclusive;
use crate::module::install::{self, Installer};
use crate::module::{Boot, Installed, Modules, Paths, Registry};
use crate::ndms::facade::{self, Ndms, NdmsConfig};
use crate::ndms::hooks::{HOOKS_CAP, Hook, HookKind, SpoolLock};
use crate::ndms::transport::RciConfig;
use crate::sys::sampler::Sampler;
use crate::tunnel::guest::Guests;
use crate::tunnel::supervisor::{self, Tunnels};
use crate::tunnel::world::{World, test_world};

/// Модули из `test_module` под надзором: без туннелей, каталоги — в `d`.
pub(crate) fn modules_up(d: &Path, mods: Vec<Installed>) -> Modules {
    modules_on(Bus::new("t".into()), d, mods)
}

/// То же на шине мира.
pub(crate) fn modules_on(bus: Bus, d: &Path, mods: Vec<Installed>) -> Modules {
    spawn_modules(bus, d, Registry::of(mods), None)
}

fn spawn_modules(bus: Bus, d: &Path, reg: Registry, t: Option<Tunnels>) -> Modules {
    let paths = Paths { run: d.join("run"), data: d.join("data"), fetch: d.join("awgm-fetch") };
    crate::module::spawn(reg, paths, bus, t, Boot::Run)
}

/// Фейковый сервер на сокете модуля; звать после `modules_up`: запуск снимает прежний файл сокета.
pub(crate) fn serve_module(m: &Modules, name: &str, app: Router) {
    let l = tokio::net::UnixListener::bind(m.sock(name).unwrap()).unwrap();
    tokio::spawn(async move { axum::serve(l, app).await });
}

/// Прод-часть файла без комментариев: до тестового модуля (`#[cfg(test)]`, за которым
/// строка `… mod tests {` или `… mod tests;`), а не до первого `#[cfg(test)]` — в main.rs он стоит у
/// `mod testutil;` в начале файла. `//` вне строкового литерала — до конца строки.
/// `'"'` — символ, а не начало строки.
pub(crate) fn prod_code(src: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let end = tests_at(&lines).unwrap_or(lines.len());
    let mut code = String::new();
    for line in &lines[..end] {
        let b = line.as_bytes();
        let (mut i, mut in_str, mut end) = (0, false, b.len());
        while i < b.len() {
            match b[i] {
                b'\\' if in_str => i += 1,
                b'"' => in_str = !in_str,
                b'\'' if !in_str && b[i..].starts_with(b"'\"'") => i += 2,
                b'/' if !in_str && b[i..].starts_with(b"//") => {
                    end = i;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        code.push_str(&line[..end]);
        code.push('\n');
    }
    code
}

/// Строка `#[cfg(test)]` тестового модуля файла.
fn tests_at(lines: &[&str]) -> Option<usize> {
    lines.windows(2).position(|w| w[0].trim() == "#[cfg(test)]" && (w[1].trim_end().ends_with("mod tests {") || w[1].trim_end().ends_with("mod tests;")))
}

/// Вынесенные тесты: файл — `X/tests.rs` или лежит в `X/tests/`, а модуль `tests` в `X.rs` (`X/mod.rs`) — под `#[cfg(test)]`.
/// Или это `X_tests.rs`, подключённый из `X.rs` или `mod.rs` рядом под `#[cfg(test)]`. Иначе файл — прод, и стражи его видят.
fn moved_tests(file: &Path) -> bool {
    let name = file.file_name().unwrap().to_str().unwrap();
    if let Some(x) = name.strip_suffix("_tests.rs") {
        let links = [(format!("{x}.rs"), format!("#[cfg(test)]\n#[path = \"{name}\"]\n")), ("mod.rs".into(), format!("#[cfg(test)]\nmod {x}_tests;\n"))];
        return links.iter().any(|(owner, link)| std::fs::read_to_string(file.with_file_name(owner)).is_ok_and(|s| s.contains(link)));
    }
    file.with_extension("").ancestors().filter(|d| d.ends_with("tests")).filter_map(Path::parent).any(|x| {
        let owner = std::fs::read_to_string(x.with_extension("rs")).or_else(|_| std::fs::read_to_string(x.join("mod.rs")));
        owner.is_ok_and(|s| tests_at(&s.lines().collect::<Vec<_>>()).is_some())
    })
}

/// Прод-код всех файлов крейта: (путь от `src/`, код). Проверка `main.rs` — гард видит
/// прод-код и за ранним `#[cfg(test)] mod testutil;` (раньше файл резался на нём).
pub(crate) fn prod_sources() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    // Весь файл — `#[cfg(test)] mod testutil;`: харнесс тестов — не прод. Как и вынесенные тесты.
    files.retain(|f| f != &src.join("testutil.rs") && !moved_tests(f));
    let out: Vec<(String, String)> = files
        .iter()
        .map(|f| (f.strip_prefix(&src).unwrap().to_string_lossy().into_owned(), prod_code(&std::fs::read_to_string(f).unwrap())))
        .collect();
    assert!(out.len() > 3, "{files:?}");
    let main = out.iter().find(|(rel, _)| rel == "main.rs").expect("main.rs не найден");
    assert!(main.1.contains("async fn serve("), "сканер не видит прод-код main.rs");
    out
}

/// Инод файла: переписан он или остался тем же.
pub(crate) fn ino(p: &Path) -> u64 {
    std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(p).unwrap())
}

pub(crate) fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Spool devkit с записью `Hook` ядра; каталог и файл — у `awgm_devkit::Spool`.
pub(crate) struct Spool(awgm_devkit::Spool);

impl Spool {
    pub(crate) fn new() -> Self {
        Spool(awgm_devkit::Spool::new())
    }

    pub(crate) fn dir(&self) -> &Path {
        self.0.dir()
    }

    pub(crate) fn file(&self) -> std::path::PathBuf {
        self.0.file()
    }

    pub(crate) fn push(&self, h: &Hook) {
        let kind = match h.kind {
            HookKind::IfCreated => "ifcreated",
            HookKind::IfDestroyed => "ifdestroyed",
            HookKind::IfLayerChanged => "iflayerchanged",
            HookKind::IfIpChanged => "ifipchanged",
            HookKind::Time => "time",
        };
        self.0.push_line(kind, &h.id, &h.system_name, &h.layer, &h.level, &h.address);
    }

    pub(crate) fn push_all(&self, hs: &[Hook]) {
        hs.iter().for_each(|h| self.push(h));
    }
}

/// Строки журнала с этим началом (`"W "`); прочие тоже забыты.
pub(crate) fn lines(level: &str) -> Vec<String> {
    crate::log::take_lines().into_iter().filter(|l| l.starts_with(level)).collect()
}

/// Предупреждения с прошлого вызова.
pub(crate) fn warns() -> Vec<String> {
    lines("W ")
}

/// Маршрутизатор за допуском ядра; файлов панели нет. Концы соединения — `ConnectInfo<Peer>`.
pub(crate) fn guarded(full: Router, auth: Auth, modules: Modules) -> Router {
    let (r, gate) = http::gated(Default::default());
    gate.open(full, auth, modules);
    r
}

/// Запрос со страницы панели, открытой по адресу роутера; `who` — заголовок входа. `stack` — за допуском.
pub(crate) async fn from_page(stack: Router, method: &str, path: &str, who: (&str, &str)) -> Response {
    let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
    let r = Request::builder().method(method).uri(path).header("host", "192.168.1.1").header("origin", "http://192.168.1.1");
    stack.oneshot(r.header(who.0, who.1).extension(ConnectInfo(peer)).body(Body::empty()).unwrap()).await.unwrap()
}

/// `App` мира теста: сборщики и установщик стоят, исключительных групп нет, корень системы — `<dir>/root`. Своё
/// ставится поверх: `App { installer, ..app(…) }`.
pub(crate) fn app(w: &World, dir: &Path, tunnels: Tunnels, modules: Modules, access: Access) -> App {
    App {
        system: Default::default(),
        stats: Sampler::idle(),
        traffic: Sampler::idle(),
        journal: Box::leak(Box::default()),
        exclusive: Exclusive::new(w.store.clone(), w.bus.clone(), dir.join("root"), Registry::of(Vec::new())),
        ports: ports(w, modules.clone()),
        publications: publications(w, modules.clone()),
        bus: w.bus.clone(),
        installer: Installer::idle(empty_catalog()),
        saver: w.ndms.saver().clone(),
        diag: Default::default(),
        backup: crate::backup::Backup::new(dir.join("root"), modules.unrestored(w.store.clone())),
        updates: crate::update::Updates::idle(dir.join("root"), crate::update::Via(tunnels.clone()), w.bus.clone()),
        tunnels,
        guests: Guests::new(w.clone(), modules.clone()),
        modules,
        access,
        listen: crate::listen::Listen::idle(),
        restart: Default::default(),
        run: dir.join("run").into(),
    }
}

/// `app` с модулями `reg` под надзором и их исключительными группами.
pub(crate) fn app_on(w: &World, d: &Path, tunnels: Tunnels, reg: Registry, access: Access) -> App {
    let exclusive = Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), reg.clone());
    let modules = spawn_modules(w.bus.clone(), d, reg, Some(tunnels.clone()));
    App { exclusive, ..app(w, d, tunnels, modules, access) }
}

/// Установщик с задачей поверх частей `a`: компонентов нет ни на диске, ни в каталоге выпуска.
pub(crate) fn installer(a: &App, w: &World, d: &Path, space: fn(&Path) -> Option<(u64, bool)>) -> Installer {
    let cfg = install::Cfg { modules: d.join("mods"), ndm: d.join("ndm"), data: d.join("data"), catalog: Arc::new(empty_catalog()), fetch: d.join("awgm-fetch"), space };
    let ctx = install::Ctx { cfg, modules: a.modules.clone(), exclusive: a.exclusive.clone(), ports: a.ports.clone(), publications: a.publications.clone(), guests: a.guests.clone(), unrestored: a.backup.unrestored().clone(), ndms: w.ndms.clone(), bus: w.bus.clone(), via: Some(crate::update::Via(a.tunnels.clone())) };
    install::spawn(ctx, a.tunnels.wan_ups())
}

/// События потока `name`, накопленные в `tap`.
pub(crate) fn streamed(tap: &mut UnboundedReceiver<Arc<Event>>, name: &str) -> Vec<Value> {
    std::iter::from_fn(|| tap.try_recv().ok())
        .filter_map(|e| match &*e {
            Event::Stream { name: n, data } if n == name => Some(data.clone()),
            _ => None,
        })
        .collect()
}

/// Порты модулей; WAN один — PPPoE0, `/proc` пуст.
pub(crate) fn ports(w: &World, modules: Modules) -> crate::module::ports::Ports {
    crate::sys::listen::tests::empty(&w.proc);
    ports_over(w, modules)
}

/// То же по `w.proc`, какой есть.
pub(crate) fn ports_over(w: &World, modules: Modules) -> crate::module::ports::Ports {
    let ppp = "PPPoE0".to_owned();
    let wan = tokio::sync::watch::channel(crate::tunnel::wan::Wans { now: Some(ppp.clone()), all: [ppp].into() }).1;
    crate::module::ports::Ports::new(w.store.clone(), w.bus.clone(), w.ndms.clone(), modules, w.proc.clone(), wan)
}

/// Публикации; `/proc` пуст. Порт входа — настоящий, а адрес loopback у каждого свой: занятый порт дал бы отказ
/// параллельному тесту.
pub(crate) fn publications(w: &World, modules: Modules) -> crate::module::publications::Publications {
    crate::sys::listen::tests::empty(&w.proc);
    publications_over(w, modules)
}

/// То же по `w.proc`, какой есть: в нём может быть настоящий `/proc`.
pub(crate) fn publications_over(w: &World, modules: Modules) -> crate::module::publications::Publications {
    use std::sync::atomic::{AtomicU16, Ordering};
    // Тестов с публикациями больше 256: одного байта на адрес мало.
    static NEXT: AtomicU16 = AtomicU16::new(1);
    let [.., a, b] = std::process::id().to_be_bytes();
    let [hi, lo] = NEXT.fetch_add(1, Ordering::Relaxed).to_be_bytes();
    let addr = std::net::SocketAddr::from(([127, a | 1, b.wrapping_add(hi), lo], crate::ingress::ADDR.port()));
    let ingress = crate::ingress::Ingress::new(addr, 8, modules.clone());
    // Прошивки с nginx здесь нет: правка не делает ничего.
    let root = w.proc.join("no-nginx");
    let nginx = crate::sys::nginx::Nginx::new(root.clone(), root, std::sync::Arc::new(crate::sys::exec::Recorder::default()));
    crate::module::publications::Publications::new(w.store.clone(), w.bus.clone(), w.ndms.clone(), modules, crate::module::publications::Cfg { proc: w.proc.clone(), ingress, nginx, fixed: None })
}

/// `core.json` из `seed`, мир на `FakeNdms` и туннели с каналом хуков.
pub(crate) async fn tunnels_on(f: &FakeNdms, d: &TmpDir, seed: Option<Value>) -> (World, mpsc::Sender<Hook>, Tunnels) {
    if let Some(v) = seed {
        std::fs::write(d.join("core.json"), v.to_string()).unwrap();
    }
    let (mut w, _rec, _dns, _wg) = test_world(f, d).await;
    w.release = Some(crate::ndms::firmware::Release::kn1810());
    let (hooks, rx) = mpsc::channel(HOOKS_CAP);
    let t = supervisor::spawn(w.clone(), rx, Box::new(std::fs::File::open("/dev/urandom").unwrap()), || 1);
    (w, hooks, t)
}

/// Статус и тело ответа текстом.
pub(crate) async fn status_text<B: hyper::body::Body<Error: std::fmt::Debug>>(resp: hyper::Response<B>) -> (hyper::StatusCode, String) {
    let status = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(b.to_vec()).unwrap())
}

/// Вход в мире теста: файлы — в `dir`, баз Entware нет.
pub(crate) fn access(w: &World, dir: &Path) -> Access {
    let files = ShadowFiles { shadow: dir.join("shadow"), passwd: dir.join("passwd") };
    Access::open(dir.join("run/auth.json"), files, w.ndms.clone(), w.store.clone(), w.bus.clone(), || 1_000)
}

const HOOKCAP: &str = include_str!("tunnel/testdata/hookcap-2026-12-20.log");

/// Хуки из захвата стенда 20.12; `lines` — физические номера строк с 1. Смещение — по
/// второму столбцу (аптайм) от первой строки диапазона с аптаймом. `rename` — (id записи
/// захвата, наш id, наше имя ядра): подменяет их у хуков этой записи.
pub(crate) fn hookcap(lines: RangeInclusive<usize>, rename: Option<(&str, &str, &str)>) -> Vec<(Duration, Hook)> {
    hookcap_from(HOOKCAP, lines, rename)
}

/// Разбор текста захвата; пустые строки, `#`-заголовки секций и `ConfigurationSaved`
/// пропускаются, прочее негодное — паника с номером строки (не глотается).
fn hookcap_from(text: &str, lines: RangeInclusive<usize>, rename: Option<(&str, &str, &str)>) -> Vec<(Duration, Hook)> {
    let mut base = None;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l)) {
        if !lines.contains(&i) || line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = |why: &str| -> ! { panic!("hookcap: строка {i}: {why}: {line:?}") };
        let mut it = line.splitn(4, ' ');
        let (_clock, up, what, rest) = (it.next(), it.next(), it.next(), it.next());
        let (Some(up), Some(what)) = (up, what) else { bad("нет столбцов") };
        let Some(at) = parse_millis(up) else { bad("аптайм") };
        let base = *base.get_or_insert(at);
        if what == "ConfigurationSaved" {
            continue;
        }
        if what != "hook" {
            bad("не hook");
        }
        let Some(mut h) = rest.and_then(parse_hook) else { bad("не Hook { … }") };
        if let Some((_, id, name)) = rename.filter(|(from, ..)| *from == h.id) {
            h.id = id.to_owned();
            h.system_name = name.to_owned();
        }
        out.push((Duration::from_millis(at.saturating_sub(base)), h));
    }
    out
}

/// «273628.99» → миллисекунды без float: разности должны быть точными.
fn parse_millis(s: &str) -> Option<u64> {
    let (i, f) = s.split_once('.')?;
    let f = format!("{f:0<3}");
    Some(i.parse::<u64>().ok()? * 1000 + f.get(..3)?.parse::<u64>().ok()?)
}

fn parse_hook(s: &str) -> Option<Hook> {
    let s = s.strip_prefix("Hook { ")?.strip_suffix(" }")?;
    let kind = s.strip_prefix("kind: ")?.split(',').next()?;
    let q = |k: &str| -> Option<String> {
        let t = s.split_once(&format!("{k}: \""))?.1;
        Some(t.split_once('"')?.0.to_owned())
    };
    Some(Hook {
        kind: match kind {
            "IfCreated" => HookKind::IfCreated,
            "IfDestroyed" => HookKind::IfDestroyed,
            "IfLayerChanged" => HookKind::IfLayerChanged,
            "IfIpChanged" => HookKind::IfIpChanged,
            _ => return None,
        },
        id: q("id")?,
        system_name: q("system_name")?,
        layer: q("layer")?,
        level: q("level")?,
        address: q("address")?,
    })
}

/// Запись Wireguard на роутере: id, описание, открытый ключ и адрес сервера у её пира (пусто — запись сама сервер).
pub(crate) type WgRow = (&'static str, &'static str, &'static str, &'static str);

/// Записи `rows` — в списке и в настройках роутера; имя устройства `nwg<N>`. Возврат — эти имена.
pub(crate) fn wireguard_rows(f: &FakeNdms, rows: &[WgRow]) -> Vec<String> {
    let mut rc = serde_json::Map::new();
    let mut names = Vec::new();
    for (id, description, key, server) in rows {
        let kernel = id.replace("Wireguard", "nwg");
        f.set_iface(id, json!({"type": "Wireguard", "description": description, "wireguard": {"public-key": key}}));
        f.rule(&format!(r#""name":"{id}""#), Reply::Raw(json!({"show": {"interface": {"system-name": kernel}}}).to_string().leak()));
        rc.insert(id.to_string(), json!({"description": description, "wireguard": {"peer": [{"key": "K", "endpoint": {"address": server}}]}}));
        names.push(kernel);
    }
    f.get_rule("/rci/show/rc/interface/", Reply::Raw(Value::Object(rc).to_string().leak()));
    names
}

/// Настройки фасада NDMS над фейком: каталоги — в `d`, шины и времени работы роутера нет.
pub(crate) fn ndms_cfg(f: &FakeNdms, d: &TmpDir, sp: &Spool) -> NdmsConfig {
    NdmsConfig {
        rci: RciConfig { addr: f.addr(), ..RciConfig::router() },
        bus_socket: d.join("no-bus.sock"),
        spool: Arc::new(SpoolLock::take(sp.dir().to_owned()).unwrap()),
        ndm_dir: d.join("ndm"),
        sysfs: d.join("sysfs"),
        uptime: || None,
    }
}

/// Фасад над фейком с пустыми настройками ядра; каталоги живут, пока жив третий элемент.
pub(crate) async fn ndms_on_fake(tag: &str) -> (FakeNdms, Ndms, (TmpDir, Spool)) {
    let f = FakeNdms::start("{}").await;
    let (d, sp) = (TmpDir::new(tag), Spool::new());
    let n = facade::connect(ndms_cfg(&f, &d, &sp), crate::store::in_memory(crate::data::CoreData::default()));
    (f, n, (d, sp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::hooks::{Hook, HookKind, parse_line};
    use std::time::Duration;

    const CAP: &str = include_str!("tunnel/testdata/hookcap-2026-12-20.log");

    // Мутация: `ConfigurationSaved` не пропускается / смещение от нуля → красный.
    #[test]
    fn testutil_hookcap_parses_all_lines() {
        let hs = hookcap(1..=90, None);
        assert_eq!(hs.len(), 80);
        let h = &hookcap(23..=23, None)[0].1;
        assert_eq!(
            (h.kind, h.id.as_str(), h.system_name.as_str(), h.layer.as_str(), h.level.as_str()),
            (HookKind::IfLayerChanged, "Wireguard2", "nwg2", "conf", "disabled")
        );
        let d = hookcap(64..=67, None);
        assert_eq!(d[0].0, Duration::ZERO);
        assert_eq!(d.last().unwrap().0, Duration::from_millis(420));
        assert_eq!(d.last().unwrap().1.id, "Wireguard1");
        let r = hookcap(64..=64, Some(("Wireguard1", "OpkgTun7", "t2s7")));
        assert_eq!((r[0].1.id.as_str(), r[0].1.system_name.as_str()), ("OpkgTun7", "t2s7"));
        // Другой id не трогается.
        let r = hookcap(23..=23, Some(("Wireguard1", "OpkgTun7", "t2s7")));
        assert_eq!(r[0].1.id, "Wireguard2");
    }

    #[test]
    #[should_panic(expected = "строка 2")]
    fn testutil_hookcap_garbage_line_panics_with_line_number() {
        let text = format!("{}\nnot a hook line\n", CAP.lines().next().unwrap());
        hookcap_from(&text, 1..=2, None);
    }

    #[test]
    fn testutil_hookcap_skips_comment_lines() {
        let plain = hookcap_from(CAP, 1..=90, None);
        let with = format!("{}\n# opkgtun 14 section\n", CAP.trim_end());
        assert_eq!(hookcap_from(&with, 1..=91, None), plain);
        // Физические номера строк: комментарий в середине не сдвигает нумерацию.
        let mid: String = CAP.lines().enumerate().flat_map(|(i, l)| if i == 5 { vec!["# x", l] } else { vec![l] }).map(|l| format!("{l}\n")).collect();
        assert_eq!(hookcap_from(&mid, 1..=91, None).len(), 80);
        assert_eq!(hookcap_from(&mid, 7..=7, None)[0].1, hookcap_from(CAP, 6..=6, None)[0].1);
    }

    #[test]
    fn testutil_spool_push_roundtrips_through_parse_line() {
        let sp = Spool::new();
        let hs: Vec<Hook> = hookcap(1..=5, None).into_iter().map(|(_, h)| h).collect();
        sp.push(&hs[0]);
        sp.push_all(&hs[1..]);
        let text = std::fs::read_to_string(sp.file()).unwrap();
        let back: Vec<Hook> = text.lines().map(|l| parse_line(l).unwrap()).collect();
        assert_eq!(back, hs);
        assert_eq!(sp.file().parent().unwrap(), sp.dir());
    }

    // Каталог `tests/` — тесты, лишь когда модуль `tests` хозяина под `#[cfg(test)]`: иначе прод ушёл бы
    // от стражей. Так же `X_tests.rs`. Мутация: любой `tests/` или `_tests.rs` — тесты / хозяин `mod.rs` не найден → красный.
    #[test]
    fn testutil_moved_tests_need_cfg_test_owner() {
        let d = TmpDir::new("moved");
        let put = |rel: &str, text: &str| {
            let p = d.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let cfg = "#[cfg(test)]\nmod tests {\n    mod x;\n}\n";
        for (owner, text, want) in [
            ("a.rs", cfg, true),
            ("b/mod.rs", cfg, true),
            ("c.rs", "mod tests {\n    mod x;\n}\n", false),
            ("e/mod.rs", "mod tests;\n", false),
            ("j.rs", "#[cfg(test)]\nmod tests;\n", true),
            ("g/other.rs", cfg, false),
        ] {
            put(owner, text);
            let dir = owner.split(['/', '.']).next().unwrap();
            assert_eq!(moved_tests(&put(&format!("{dir}/tests/x.rs"), "")), want, "{owner}");
        }
        assert!(!moved_tests(&put("a/x.rs", "")));
        // Одна тема — файл `X/tests.rs`. Мутация: без `with_extension` → красный.
        assert!(moved_tests(&put("a/tests.rs", "")) && !moved_tests(&put("c/tests.rs", "")));
        for (x, cfg, want) in [("h", "#[cfg(test)]\n", true), ("i", "", false)] {
            put(&format!("{x}.rs"), &format!("{cfg}#[path = \"{x}_tests.rs\"]\nmod tests;\n"));
            assert_eq!(moved_tests(&put(&format!("{x}_tests.rs"), "")), want, "{x}");
        }
        put("m/mod.rs", "#[cfg(test)]\nmod x_tests;\nmod y_tests;\n");
        assert!(moved_tests(&put("m/x_tests.rs", "")) && !moved_tests(&put("m/y_tests.rs", "")));
    }

    // Мутация: сменить `SPOOL_FILE` в devkit → красный.
    #[test]
    fn testutil_spool_file_name_matches_core() {
        assert_eq!(awgm_devkit::SPOOL_FILE, crate::ndms::hooks::SPOOL_FILE);
    }

    // Мутация: сменить фразу `Reply::Created` в devkit → красный.
    #[tokio::test]
    async fn testutil_fake_created_phrase_accepted_by_core() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let f = FakeNdms::start(awgm_devkit::KN1810).await;
        f.rule("mk", Reply::Created("OpkgTun3"));
        let body = serde_json::json!({"interface":{"mk":{}}}).to_string();
        let mut s = tokio::net::TcpStream::connect(f.addr()).await.unwrap();
        s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let r: serde_json::Value = serde_json::from_str(out.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert!(crate::ndms::write::created(&r, "OpkgTun3"), "{r}");
    }
}
