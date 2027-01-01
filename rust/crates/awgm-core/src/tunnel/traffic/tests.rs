use std::collections::BTreeMap as Map;
use std::sync::{Arc, Mutex};

use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::sleep;

use super::*;
use crate::auth::session::{COOKIE, Method, Who};
use crate::bus::SubKind;
use crate::module::Modules;
use crate::sys::exec::Recorder;
use awgm_net::wgnl::{Family, PeerStat, WgError, WgRead};
use crate::testutil::{self, FakeNdms, TmpDir, from_page, guarded, streamed};
use crate::tunnel::link::Link;
use crate::tunnel::record::{self, Backend, TunnelCreate};
use crate::tunnel::supervisor;
use crate::tunnel::tests::kit::set_counters;
use crate::tunnel::world::{test_record, test_world};

/// Кратно часу.
const T0: u64 = 1_800_000_000;
const A: &str = "t-aaaaaa";
const B: &str = "t-bbbbbb";
const ALL: [Period; 4] = [Period::M3, Period::H1, Period::H3, Period::H24];

fn id(s: &str) -> Key {
    Key::Tunnel(s.parse().unwrap())
}

/// История одного туннеля; `at` — от `T0`.
#[derive(Default)]
struct One(History);

impl One {
    fn read(&mut self, at: u64, rx: u64, tx: u64) {
        self.0.feed(T0 + at, vec![(id(A), Some([rx, tx]))]);
    }

    fn stopped(&mut self, at: u64) {
        self.0.feed(T0 + at, vec![(id(A), None)]);
    }

    /// Начало от `T0`, шаг и ряды.
    fn get(&self, p: Period) -> (u64, u64, Vec<u64>, Vec<u64>) {
        let mut o = self.0.view(p);
        let s = o.tunnels.remove(&id(A)).unwrap();
        (o.start.wrapping_sub(T0), o.step, s.rx, s.tx)
    }

    fn sum(&self, p: Period) -> (u64, u64) {
        let (.., rx, tx) = self.get(p);
        (rx.iter().sum(), tx.iter().sum())
    }
}

/// Числа `7..=70` и объёмы — без закономерности, но те же в каждом прогоне.
fn noise(seed: &mut u64) -> u64 {
    *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    *seed >> 33
}

// B20. Мутации: всё в последний интервал; поровну между интервалами.
#[test]
fn traffic_volume_split_by_time() {
    let mut h = One::default();
    h.read(15, 0, 0);
    h.read(45, 3000, 30);
    h.read(50, 3000, 30);
    let (start, step, rx, tx) = h.get(Period::M3);
    assert_eq!((start.wrapping_add(180), step), (50, 10));
    assert_eq!(rx[13..], [0, 500, 1000, 1000, 500]);
    assert_eq!(tx[13..], [0, 5, 10, 10, 5]);
}

// B20. Мутации: класть только в `FINE`; терять остаток деления; кольцо суток — ровно 1440 ячеек.
#[test]
fn traffic_sum_equals_counter_delta() {
    let (mut h, mut seed) = (One::default(), 7);
    let mut reads = vec![(0, 1_000_003, 77)];
    for _ in 0..500 {
        let &(t, rx, tx) = reads.last().unwrap();
        reads.push((t + 7 + noise(&mut seed) % 64, rx + noise(&mut seed) % 90_000_001, tx + noise(&mut seed) % 97));
    }
    reads.iter().for_each(|&(t, rx, tx)| h.read(t, rx, tx));
    // Счётчики на границе — по прямой между соседними чтениями; до первого — его значение.
    let at = |t: u64| {
        let i = reads.partition_point(|r| r.0 <= t).clamp(1, reads.len() - 1);
        let (a, b) = (reads[i - 1], reads[i]);
        let line = |a1: u64, b1: u64| a1 + ((b1 - a1) as u128 * t.saturating_sub(a.0) as u128 / (b.0 - a.0) as u128) as u64;
        (line(a.1, b.1), line(a.2, b.2))
    };
    for p in ALL {
        let (start, step, rx, _) = h.get(p);
        // Сутки начинаются раньше первого чтения.
        let (from, end) = (at(if start > T0 { 0 } else { start }), at(start.wrapping_add(step * rx.len() as u64)));
        assert_eq!(h.sum(p), (end.0 - from.0, end.1 - from.1), "шаг {step}");
    }
}

// B20. Мутации: считать от нуля после сброса; отрицательное — в `u64`; сброс одного счётчика не касается другого.
#[test]
fn traffic_first_reading_and_reset_give_no_volume() {
    let mut h = One::default();
    h.read(0, 9000, 9000);
    h.read(10, 9000, 9000);
    assert_eq!(h.sum(Period::H1), (0, 0));
    h.read(20, 9100, 40);
    assert_eq!(h.sum(Period::H1), (0, 0));
    h.read(30, 9150, 90);
    assert_eq!(h.sum(Period::H1), (50, 50));
}

// Мутация: не забывать прошлое чтение у стоящего.
#[test]
fn traffic_pause_makes_gap() {
    let mut h = One::default();
    h.read(0, 0, 0);
    h.stopped(60);
    h.read(120, 1_000_000_000, 5);
    h.read(130, 1_000_000_007, 5);
    assert_eq!(h.sum(Period::H1), (7, 0));
    // Счётчики стоящего — последние прочитанные.
    h.stopped(140);
    assert_eq!(h.0.view(Period::M3).tunnels[&id(A)].rx_total, 1_000_000_007);
}

// Мутации: не обнулять пропущенные ячейки; не двигать кольцо стоящего.
#[test]
fn traffic_ring_reuse_zeroes_skipped() {
    let hour = || {
        let mut h = One::default();
        (0..=60).for_each(|m| h.read(m * 60, m * 600, m * 600));
        assert_eq!(h.sum(Period::H1), (36_000, 36_000));
        h
    };
    let mut h = hour();
    h.read(3 * 3600, 36_000, 36_000);
    assert_eq!(h.sum(Period::H1), (0, 0));
    let mut h = hour();
    (61..=180).for_each(|m| h.stopped(m * 60));
    assert_eq!(h.sum(Period::H1), (0, 0));
}

// Мутации: не стирать будущее при переводе назад; размазать объём по скачку вперёд.
#[test]
fn traffic_clock_change_keeps_history_honest() {
    let mut h = One::default();
    (0..=60).for_each(|m| h.read(m * 60, m * 600, 0));
    h.read(1795, 36_000, 0);
    assert_eq!(h.sum(Period::H1).0, 17_900);
    h.read(3600, 36_000, 0);
    assert_eq!(h.sum(Period::H1).0, 18_000);
    // Часы пошли с 1970 года до прихода NTP.
    let mut h = History::default();
    h.feed(5, vec![(id(A), Some([0, 0]))]);
    assert_eq!(h.view(Period::H24).tunnels[&id(A)].rx, [0; 0]);
    h.feed(65, vec![(id(A), Some([600, 0]))]);
    assert_eq!((h.view(Period::H1).start, &h.view(Period::H1).tunnels[&id(A)].rx[..]), (0, &[50, 100, 100, 100, 100, 100][..]));
    h.feed(T0, vec![(id(A), Some([9000, 0]))]);
    assert_eq!(h.view(Period::H24).tunnels[&id(A)].rx, [0; 288]);
    h.feed(T0 + 86_400, vec![(id(A), Some([9000, 0]))]);
    assert!(h.closed(T0).is_none(), "сутки нулей — не событие");
}

// B21. Мутации: отдавать текущий интервал; сутки — из `FINE`.
#[test]
fn traffic_periods_shape() {
    let (mut h, mut seed, mut total) = (One::default(), 3, 0);
    // 26 часов; голова — на пятой минуте пятиминутки, и та не завершена.
    let end = 26 * 3600 + 290;
    for t in (50..=end).step_by(60) {
        h.read(t, total, total);
        total += 1 + noise(&mut seed) % 100_000;
    }
    for (p, step, n) in [(Period::M3, 10, 18), (Period::H1, 10, 360), (Period::H3, 60, 180), (Period::H24, 300, 288)] {
        let (start, s, rx, tx) = h.get(p);
        assert_eq!((s, rx.len(), tx.len()), (step, n, n));
        let last = start + step * n as u64;
        assert!(start.is_multiple_of(step) && last <= end && end - last < step, "{step}: {start}");
        assert!(rx.iter().all(|&v| v > 0), "{step}: {rx:?}");
        assert_eq!(rx, tx);
    }
    // Минутки кончаются на 4 позже пятиминуток.
    let (minutes, fives) = (h.get(Period::H3).2, h.get(Period::H24).2);
    let sums: Vec<u64> = minutes[1..176].chunks(5).map(|c| c.iter().sum()).collect();
    assert_eq!(sums, fives[288 - 35..]);
}

/// Пиры `nwg…` со счётчиками теста; прочих устройств нет.
#[derive(Default)]
struct Wg {
    bytes: Mutex<Map<String, (u64, u64)>>,
    reads: Mutex<Vec<String>>,
}

impl WgRead for Wg {
    fn peers(&self, _: Family, dev: &str) -> Result<Vec<PeerStat>, WgError> {
        self.reads.lock().unwrap().push(dev.to_owned());
        let &(rx, tx) = self.bytes.lock().unwrap().get(dev).ok_or(WgError::NoDevice)?;
        Ok(vec![PeerStat { public_key: [1; 32], endpoint: None, last_handshake: None, rx, tx, allowed_ips: vec![] }])
    }
}

impl Wg {
    fn set(&self, dev: &str, rx: u64, tx: u64) {
        self.bytes.lock().unwrap().insert(dev.to_owned(), (rx, tx));
    }

    fn drain(&self) -> Vec<String> {
        std::mem::take(&mut *self.reads.lock().unwrap())
    }
}

struct Hx {
    f: FakeNdms,
    d: TmpDir,
    w: World,
    rec: Arc<Recorder>,
    wg: Arc<Wg>,
    guests: Guests,
}

impl Hx {
    /// Сборщик после первого чтения: оно — в `T0 + 5`, чтения дальше — через 10 с, тест идёт со сдвигом в секунду.
    async fn start(&self) -> Traffic {
        let t = Instant::now();
        let s = spawn(self.w.clone(), self.guests.clone(), move || T0 + 5 + t.elapsed().as_secs());
        sleep(Duration::from_secs(1)).await;
        s
    }
}

fn nativewg(ndms: &str, dev: &str) -> (TunnelCreate, Option<Link>) {
    let c = TunnelCreate { enabled: true, backend: Backend::NativeWg, ..record::sample("tun") };
    (c, Some(Link::from_system(Backend::NativeWg, ndms.into(), dev.into())))
}

/// Работает только `A` на `nwg1`.
async fn hx() -> Hx {
    let (f, d) = (FakeNdms::start(awgm_devkit::KN1810).await, TmpDir::new("traffic"));
    let (mut w, rec, ..) = test_world(&f, &d).await;
    let wg = Arc::new(Wg::default());
    w.wg = wg.clone();
    wg.set("nwg1", 0, 0);
    let (c, l) = nativewg("Wireguard1", "nwg1");
    test_record(&w, A, c, l).await;
    let guests = Guests::new(w.clone(), Modules::fixed(Vec::new()));
    Hx { f, d, w, rec, wg, guests }
}

async fn secs(n: u64) {
    sleep(Duration::from_secs(n)).await;
}

fn series(v: &Value, t: &str, k: &str) -> Vec<u64> {
    serde_json::from_value(v["tunnels"][t][k].clone()).unwrap()
}

// B20. Мутация: переносить и тех, кого нет в `read`.
#[tokio::test(start_paused = true)]
async fn traffic_deleted_tunnel_forgotten() {
    let x = hx().await;
    let s = x.start().await;
    let known = || s.with(|h| ALL.map(|p| h.view(p).tunnels.len()));
    assert_eq!(known(), [1; 4]);
    x.w.store.update(|d| record::remove(d, &A.parse().unwrap())).await.unwrap();
    secs(60).await;
    assert_eq!(known(), [0; 4]);
}

// Q2(а). Мутации: читать каждые 10 с; не читать без зрителя; читать выключенные.
#[tokio::test(start_paused = true)]
async fn traffic_reads_once_a_minute_without_viewer() {
    let x = hx().await;
    let (c, l) = nativewg("Wireguard2", "nwg2");
    x.wg.set("nwg2", 0, 0);
    test_record(&x.w, B, TunnelCreate { enabled: false, ..c }, l).await;
    test_record(&x.w, "t-cccccc", nativewg("Wireguard3", "nwg3").0, None).await;
    let _s = x.start().await;
    x.wg.drain();
    secs(300).await;
    assert_eq!(x.wg.drain(), ["nwg1"; 5]);
    let _panel = x.w.bus.subscribe(SubKind::Panel).unwrap();
    secs(60).await;
    assert_eq!(x.wg.drain(), ["nwg1"; 6]);
}

// B19, B21. Мутации: публиковать всегда; слать весь час; повторить интервал.
#[tokio::test(start_paused = true)]
async fn traffic_stream_only_for_viewer() {
    let x = hx().await;
    let mut tap = x.w.bus.tap();
    let s = x.start().await;
    secs(60).await;
    x.wg.set("nwg1", 6000, 60);
    secs(70).await;
    assert!(streamed(&mut tap, EVENT).is_empty());
    let shown = s.with(|h| h.view(Period::H1).start) + 3600;
    let _panel = x.w.bus.subscribe(SubKind::Panel).unwrap();
    x.wg.set("nwg1", 6200, 62);
    secs(20).await;
    let got = streamed(&mut tap, EVENT);
    // Первое событие продолжает ряды ручки с её последнего чтения, второе — первое.
    assert_eq!(got.len(), 2);
    let brief = |v: &Value| (v["start"].as_u64().unwrap(), v["step"].clone(), series(v, A, "rx"));
    assert_eq!(brief(&got[0]), (shown, json!(10), vec![500 + 50, 100]), "{got:?}");
    assert_eq!(brief(&got[1]), (shown + 20, json!(10), vec![50]), "{got:?}");
    assert_eq!((&got[1]["tunnels"][A]["rxTotal"], &got[1]["tunnels"][A]["txTotal"]), (&json!(6200), &json!(62)));
}

// Мутация: непрочитанное — нуль: следующее чтение дало бы весь счётчик объёмом.
#[tokio::test(start_paused = true)]
async fn traffic_unread_counters_are_not_zero() {
    let x = hx().await;
    x.wg.set("nwg1", 5_000_000, 5_000_000);
    let s = x.start().await;
    x.wg.bytes.lock().unwrap().clear();
    secs(60).await;
    x.wg.set("nwg1", 5_000_100, 5_000_100);
    secs(120).await;
    let v = s.with(|h| serde_json::to_value(h.view(Period::H1)).unwrap());
    assert_eq!(series(&v, A, "rx"), [0; 360]);
    assert_eq!(v["tunnels"][A]["rxTotal"], json!(5_000_100));
}

// B19. Мутация: собирать через `Tunnels::list`.
#[tokio::test(start_paused = true)]
async fn traffic_no_rci_no_exec() {
    let x = hx().await;
    x.w.ndms.ifaces().mark_dirty();
    let _panel = x.w.bus.subscribe(SubKind::Panel).unwrap();
    let was = (x.f.requests().len(), x.rec.calls().len());
    let _s = x.start().await;
    secs(300).await;
    assert_eq!(x.wg.drain().len(), 31);
    assert_eq!((x.f.requests().len(), x.rec.calls().len()), was);
}

// B21. Мутации: лишний ключ; незнакомый период — час; открытая ручка.
#[tokio::test(start_paused = true)]
async fn http_traffic_shape() {
    let x = hx().await;
    let link = Link::from_system(Backend::Kernel, "OpkgTun0".into(), "opkgtun0".into());
    test_record(&x.w, B, TunnelCreate { enabled: true, ..record::sample("k") }, Some(link)).await;
    let kernel = |rx| set_counters(&x.w.sysfs, "opkgtun0", rx, 20);
    kernel(10);
    let traffic = x.start().await;
    x.wg.set("nwg1", 6000, 600);
    kernel(70);
    secs(60).await;

    let (_hooks, rx) = mpsc::channel(1);
    let rand = Box::new(std::fs::File::open("/dev/urandom").unwrap());
    let tunnels = supervisor::spawn(x.w.clone(), rx, rand, || 1);
    let app = testutil::app(&x.w, &x.d, tunnels, Modules::fixed(vec![]), testutil::access(&x.w, &x.d));
    let auth = app.access.auth.clone();
    let cookie = format!("{COOKIE}={}", auth.sessions.create(Who { login: "admin".into(), method: Method::Router }, None));
    let stack = guarded(crate::http::router(App { traffic, ..app }), auth, Modules::fixed(vec![]));
    let ask = async |path: &str, who: (&str, &str)| {
        let r = from_page(stack.clone(), "GET", path, who).await;
        let status = r.status().as_u16();
        (status, serde_json::from_slice::<Value>(&r.into_body().collect().await.unwrap().to_bytes()).unwrap())
    };
    let me = ("cookie", cookie.as_str());
    // Чтения — в 5-ю и 65-ю секунду.
    let row = |v: [u64; 6]| [&[0; 12][..], &v].concat();
    let want = json!({"step": 10, "start": T0 + 60 - 180, "tunnels": {
        A: {"rx": row([500, 1000, 1000, 1000, 1000, 1000]), "tx": row([50, 100, 100, 100, 100, 100]), "rxTotal": 6000, "txTotal": 600},
        B: {"rx": row([5, 10, 10, 10, 10, 10]), "tx": row([0; 6]), "rxTotal": 70, "txTotal": 20},
    }, "proxies": []});
    assert_eq!(ask("/api/traffic?period=3m", me).await, (200, want));
    for (path, step, n) in [("/api/traffic", 10, 360), ("/api/traffic?period=1h", 10, 360), ("/api/traffic?period=3h", 60, 180), ("/api/traffic?period=24h", 300, 288)] {
        let (status, v) = ask(path, me).await;
        assert_eq!((status, &v["step"], series(&v, A, "rx").len()), (200, &json!(step), n), "{path}");
    }
    let (status, v) = ask("/api/traffic?period=1d", me).await;
    assert_eq!((status, &v["code"]), (400, &json!("invalid_body")));
    let (status, v) = ask("/api/traffic", ("accept", "*/*")).await;
    assert_eq!((status, &v["code"]), (401, &json!("auth_required")));
}
