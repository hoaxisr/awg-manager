//! ЦП и память для «Обзора» (system B17): замер раз в `STEP` идёт всегда, кольцо живёт в памяти,
//! событие `system.stats` — только пока открыта панель. Читает `/proc` и датчик (память — `sys/memory`),
//! на диск не пишет ничего. Температуры Wi-Fi — из общего списка интерфейсов, только при зрителе.

use axum::Json;
use axum::extract::{FromRef, State};
use serde::Serialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval};

use super::memory::{self, Memory, ModuleMem, Procs};
use super::procfs::{kb, parse_stat, parse_uptime};
use super::sampler::Sampler;
use crate::bus::{Bus, Event};
use crate::http::App;
use crate::ndms::ifaces::Ifaces;

pub const STEP: Duration = Duration::from_secs(3);
pub const RING: usize = 53;
const EVENT: &str = "system.stats";
/// Датчик процессора — путь, проверенный 2.x.
pub const THERMAL: &str = "/sys/devices/virtual/thermal/thermal_zone0/temp";
const WIFI_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    /// Нет у первого замера: загрузка — разница двух чтений.
    #[serde(rename = "cpuPercent", skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_total_kb: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_available_kb: Option<u32>,
    /// Панель: оба процесса ядра.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rss_kb: Option<u32>,
    /// Панель и модули.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_kb: Option<u32>,
    pub modules: Vec<ModuleMem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime_sec: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_temp_c: Option<i16>,
}

/// Три ряда одной длины: замер без какого-то из значений в кольцо не идёт — нуля вместо него нет.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct History {
    cpu: VecDeque<u8>,
    mem_used_kb: VecDeque<u32>,
    total_kb: VecDeque<u32>,
}

impl History {
    fn push(&mut self, s: &Sample) {
        let (Some(cpu), Some(total), Some(available), Some(own)) = (s.cpu, s.mem_total_kb, s.mem_available_kb, s.total_kb) else { return };
        if self.cpu.len() == RING {
            self.cpu.pop_front();
            self.mem_used_kb.pop_front();
            self.total_kb.pop_front();
        }
        self.cpu.push_back(cpu);
        self.mem_used_kb.push_back(total.saturating_sub(available));
        self.total_kb.push_back(own);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Body<'a> {
    #[serde(flatten)]
    sample: &'a Sample,
    core_uptime_sec: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    wifi24_temp_c: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wifi5_temp_c: Option<i16>,
    history: &'a History,
}

/// Процент занятости по двум чтениям `(total, idle)`. `None` — `idle` убыл (iowait это умеет,
/// proc(5)) или время не прошло.
fn cpu_percent(prev: (u64, u64), now: (u64, u64)) -> Option<u8> {
    let total = now.0.checked_sub(prev.0).filter(|&d| d > 0)?;
    let idle = now.1.checked_sub(prev.1)?.min(total);
    u8::try_from(((total - idle) * 100 + total / 2) / total).ok()
}

/// Милли-градусы (как у ядра) или градусы; ноль — датчика нет.
fn parse_temp(text: &str) -> Option<i16> {
    let v: i32 = text.trim().parse().ok()?;
    let c = if v >= 1000 { v / 1000 } else { v };
    i16::try_from(c).ok().filter(|&c| c != 0)
}

pub type Stats = Sampler<Value>;

impl Stats {
    /// Тело последнего замера; `null` — замера ещё не было.
    pub fn view(&self) -> Value {
        self.with(Value::clone)
    }
}

impl FromRef<App> for Stats {
    fn from_ref(a: &App) -> Stats {
        a.stats.clone()
    }
}

/// `GET /api/system/stats` — то же тело, что событие: новому зрителю, не дожидаясь замера.
pub async fn get_view(State(s): State<Stats>) -> Json<Value> {
    Json(s.view())
}

/// `proc` — `/proc`, `thermal` — файл `temp` датчика процессора, `procs` — чью память считать.
pub fn spawn(proc: PathBuf, thermal: PathBuf, bus: Bus, ifaces: Ifaces, procs: impl Fn() -> Procs + Send + 'static) -> Stats {
    Sampler::spawn(|view| run(proc, thermal, bus, ifaces, procs, view))
}

async fn run(proc: PathBuf, thermal: PathBuf, bus: Bus, ifaces: Ifaces, procs: impl Fn() -> Procs, view: watch::Sender<Value>) {
    let started = Instant::now();
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    let mut prev = None;
    let mut history = History::default();
    // Список интерфейсов — в своей задаче: зависший замер не держит. Снятие сборщика снимает и её.
    let mut wifi = JoinSet::new();
    let mut wifi_at: Option<Instant> = None;
    let mut temps = (None, None);
    let mut tick = interval(STEP);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        // Минута — по назначенному времени тика: опоздание чтения сдвинуло бы её на лишний тик.
        let t = tick.tick().await;
        let cpu_now = parse_stat(&read(&proc.join("stat")));
        let mem = read(&proc.join("meminfo"));
        let own = memory::measure(&proc, &procs());
        let total_kb = own.total_kb();
        let Memory { panel_kb, modules } = own;
        let sample = Sample {
            cpu: prev.zip(cpu_now).and_then(|(p, n)| cpu_percent(p, n)),
            mem_total_kb: kb(&mem, "MemTotal"),
            mem_available_kb: kb(&mem, "MemAvailable"),
            rss_kb: panel_kb,
            total_kb,
            modules,
            uptime_sec: parse_uptime(&read(&proc.join("uptime"))).map(|s| s as u64),
            cpu_temp_c: parse_temp(&read(&thermal)),
        };
        prev = cpu_now.or(prev);
        history.push(&sample);

        let viewers = bus.viewers();
        while let Some(done) = wifi.try_join_next() {
            temps = done.unwrap_or_default();
        }
        if viewers && wifi.is_empty() && wifi_at.is_none_or(|w| t - w >= WIFI_EVERY) {
            wifi_at = Some(t);
            let ifaces = ifaces.clone();
            wifi.spawn(async move {
                // Возраст меньше периода: прошлый наш список к этому тику уже старый.
                let Ok(map) = ifaces.snapshot(WIFI_EVERY - STEP).await else { return (None, None) };
                let temp = |id: &str| map.get(id).and_then(|i| i.temperature);
                (temp("WifiMaster0"), temp("WifiMaster1"))
            });
        }

        let body = Body { sample: &sample, core_uptime_sec: started.elapsed().as_secs(), wifi24_temp_c: temps.0, wifi5_temp_c: temps.1, history: &history };
        // Числа и ряды чисел — сериализация не отказывает.
        let body = serde_json::to_value(body).expect("числа");
        if viewers {
            bus.publish(Event::Stream { name: EVENT.to_owned(), data: body.clone() });
        }
        view.send_replace(body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::SubKind;
    use crate::testutil::{FakeNdms, TmpDir, streamed};
    use crate::tunnel::world::{World, test_world};
    use awgm_proto::name::ModuleName;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tokio::time::sleep;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");
    const LIST: &str = "/rci/show/interface/";

    struct Hx {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        cpu: (u64, u64),
        modules: Arc<Mutex<Vec<(ModuleName, i32)>>>,
    }

    impl Hx {
        /// Следующее чтение `/proc/stat` даст `pct` процентов.
        fn load(&mut self, pct: u64) {
            self.cpu = (self.cpu.0 + 100, self.cpu.1 + 100 - pct);
            self.stat(self.cpu.0, self.cpu.1);
        }

        fn stat(&self, total: u64, idle: u64) {
            self.put("stat", &format!("cpu  {} 0 0 {idle} 0 0 0 0 0 0\ncpu0 1 2 3 4\n", total - idle));
        }

        fn put(&self, name: &str, text: &str) {
            std::fs::write(self.d.join("proc").join(name), text).unwrap();
        }

        /// Ровно один замер (тики — в 3, 6, …; тест идёт со сдвигом в секунду).
        async fn step(&mut self, pct: u64) {
            self.load(pct);
            sleep(STEP).await;
        }

        fn spawn(&self) -> Stats {
            let modules = self.modules.clone();
            let procs = move || Procs { supervisor: Some(1), modules: modules.lock().unwrap().clone() };
            spawn(self.d.join("proc"), self.d.join("temp"), self.w.bus.clone(), self.w.ndms.ifaces().clone(), procs)
        }

        /// Сборщик после первого замера.
        async fn start(&mut self) -> Stats {
            self.load(0);
            let s = self.spawn();
            sleep(Duration::from_secs(1)).await;
            s
        }
    }

    async fn hx_prep(prep: impl FnOnce(&FakeNdms)) -> Hx {
        let f = FakeNdms::start(KN1810).await;
        prep(&f);
        let d = TmpDir::new("stats");
        let (w, ..) = test_world(&f, &d).await;
        let x = Hx { f, d, w, cpu: (1000, 800), modules: Default::default() };
        std::fs::create_dir_all(x.d.join("proc/self")).unwrap();
        x.put("meminfo", "MemTotal:  255000 kB\nMemFree: 1 kB\nMemAvailable:  117000 kB\n");
        x.put("self/status", "Name:\tawgm-core\nVmRSS:\t    4300 kB\n");
        x.put("uptime", "1052000.12 2000.00\n");
        x
    }

    async fn hx() -> Hx {
        hx_prep(|_| {}).await
    }

    fn len(v: &Value) -> usize {
        v["history"]["cpu"].as_array().unwrap().len()
    }

    // Мутации: считать от нуля; принять убывший `idle`.
    #[tokio::test(start_paused = true)]
    async fn stats_cpu_from_delta() {
        assert_eq!(cpu_percent((1000, 800), (1100, 850)), Some(50));
        assert_eq!(cpu_percent((1000, 800), (1100, 799)), None);
        assert_eq!(cpu_percent((1000, 800), (1000, 800)), None);
        let x = hx().await;
        x.stat(1000, 800);
        let s = x.spawn();
        sleep(Duration::from_secs(1)).await;
        assert!(s.view().get("cpuPercent").is_none(), "{}", s.view());
        assert_eq!(len(&s.view()), 0);
        x.stat(1100, 850);
        sleep(STEP).await;
        assert_eq!((&s.view()["cpuPercent"], len(&s.view())), (&json!(50), 1));
        x.stat(1200, 840);
        sleep(STEP).await;
        assert!(s.view().get("cpuPercent").is_none(), "{}", s.view());
        assert_eq!(len(&s.view()), 1);
    }

    // Мутация: ноль вместо отсутствующего значения.
    #[tokio::test(start_paused = true)]
    async fn stats_sample_omits_unread_fields() {
        let mut x = hx().await;
        for f in ["meminfo", "self/status", "uptime"] {
            x.put(f, "мусор");
        }
        let s = x.start().await;
        x.step(10).await;
        let v = s.view();
        for k in ["memTotalKb", "memAvailableKb", "rssKb", "totalKb", "uptimeSec"] {
            assert!(v.get(k).is_none(), "{k}: {v}");
        }
        assert_eq!((&v["cpuPercent"], len(&v)), (&json!(10), 0), "{v}");
        x.put("stat", "cpu  1");
        sleep(STEP).await;
        assert!(s.view().get("cpuPercent").is_none());
    }

    // Мутации: без предела; срезать с хвоста.
    #[tokio::test(start_paused = true)]
    async fn stats_ring_capped_at_53() {
        let mut x = hx().await;
        let s = x.start().await;
        for i in 1..=60 {
            x.step(i).await;
        }
        let v = s.view();
        for k in ["cpu", "memUsedKb", "totalKb"] {
            assert_eq!(v["history"][k].as_array().unwrap().len(), RING, "{k}");
        }
        assert_eq!((&v["history"]["cpu"][0], &v["history"]["cpu"][52]), (&json!(8), &json!(60)));
        assert_eq!((&v["history"]["memUsedKb"][0], &v["history"]["totalKb"][0]), (&json!(138000), &json!(4300)));
    }

    // Мутации: публиковать всегда; не мерить без зрителя; стирать кольцо на смене зрителя.
    #[tokio::test(start_paused = true)]
    async fn stats_collects_without_viewer_publishes_nothing() {
        let mut x = hx().await;
        let mut tap = x.w.bus.tap();
        let s = x.start().await;
        for i in 1..=9 {
            x.step(i).await;
        }
        assert_eq!(streamed(&mut tap, EVENT), Vec::<Value>::new());
        assert_eq!(len(&s.view()), 9);
        let _panel = x.w.bus.subscribe(SubKind::Panel).unwrap();
        x.step(10).await;
        let got = streamed(&mut tap, EVENT);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["history"]["cpu"], json!([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]));
        assert_eq!(got[0], s.view());
    }

    // Мутация: ноль вместо отсутствия.
    #[tokio::test(start_paused = true)]
    async fn stats_thermal_optional() {
        let mut x = hx().await;
        let s = x.start().await;
        assert!(s.view().get("cpuTempC").is_none(), "{}", s.view());
        std::fs::write(x.d.join("temp"), "61000\n").unwrap();
        x.step(1).await;
        assert_eq!(s.view()["cpuTempC"], json!(61));
        std::fs::write(x.d.join("temp"), "0\n").unwrap();
        x.step(1).await;
        assert!(s.view().get("cpuTempC").is_none(), "{}", s.view());
    }

    // Мутации: спрашивать всегда; искать по началу id; ноль вместо отсутствия.
    #[tokio::test(start_paused = true)]
    async fn stats_wifi_temp_only_for_viewer_once_a_minute() {
        let mut x = hx_prep(|f| {
            f.set_iface("WifiMaster0/AccessPoint0", json!({"temperature": 99}));
            f.set_iface("WifiMaster1", json!({"id": "WifiMaster1", "temperature": 55}));
        })
        .await;
        let s = x.start().await;
        let before = x.f.gets(LIST);
        sleep(Duration::from_secs(300)).await;
        assert_eq!(x.f.gets(LIST), before);
        let _panel = x.w.bus.subscribe(SubKind::Panel).unwrap();
        // Тик 303 обработан на 4 мс позже срока (до 5 мс tokio расписание не сдвигает): следующее чтение
        // всё равно в тик 363, а не 366.
        tokio::time::advance(Duration::from_millis(2004)).await;
        sleep(Duration::from_secs(61)).await;
        assert_eq!(x.f.gets(LIST) - before, 2);
        sleep(Duration::from_secs(117)).await;
        let asked = x.f.gets(LIST) - before;
        assert!((3..=4).contains(&asked), "{asked}");
        let v = s.view();
        assert_eq!(v["wifi5TempC"], json!(55), "{v}");
        assert!(v.get("wifi24TempC").is_none(), "{v}");
        x.f.set_iface("WifiMaster0", json!({"temperature": 58}));
        x.f.set_iface("WifiMaster1", json!({"temperature": 0}));
        sleep(Duration::from_secs(63)).await;
        let v = s.view();
        assert_eq!(v["wifi24TempC"], json!(58), "{v}");
        assert!(v.get("wifi5TempC").is_none(), "{v}");
    }

    // Мутация: ждать список в цикле замера.
    #[tokio::test(start_paused = true)]
    async fn stats_wifi_hung_list_does_not_hold_sampling() {
        let mut x = hx().await;
        let s = x.start().await;
        sleep(Duration::from_secs(120)).await;
        x.f.list_delay(Duration::from_secs(3600));
        let _panel = x.w.bus.subscribe(SubKind::Panel).unwrap();
        let before = x.f.gets(LIST);
        for i in 1..=4 {
            x.step(i).await;
        }
        assert_eq!(x.f.gets(LIST), before + 1);
        assert_eq!(s.view()["history"]["cpu"], json!([1, 2, 3, 4]));
    }

    // Мутации: список модулей раз при старте; сумма без модулей или без родителя.
    #[tokio::test(start_paused = true)]
    async fn stats_memory_follows_running_modules() {
        let mut x = hx().await;
        std::fs::create_dir_all(x.d.join("proc/1")).unwrap();
        x.put("1/status", "VmRSS:\t3000 kB\n");
        let pid = std::process::id() as i32;
        // SAFETY: getpgrp(2) без указателей.
        let group = unsafe { libc::getpgrp() };
        std::fs::create_dir_all(x.d.join(format!("proc/{pid}"))).unwrap();
        x.put(&format!("{pid}/status"), "VmRSS:\t500 kB\n");
        let s = x.start().await;
        x.step(1).await;
        assert_eq!((&s.view()["rssKb"], &s.view()["totalKb"], &s.view()["modules"]), (&json!(7300), &json!(7300), &json!([])));
        x.modules.lock().unwrap().push(("firc".parse::<ModuleName>().unwrap(), group));
        x.step(2).await;
        let v = s.view();
        assert_eq!((&v["rssKb"], &v["totalKb"], &v["modules"]), (&json!(7300), &json!(7800), &json!([{"name": "firc", "rssKb": 500}])), "{v}");
        assert_eq!(v["history"]["totalKb"], json!([7300, 7800]));
        x.modules.lock().unwrap().clear();
        x.step(3).await;
        assert_eq!(s.view()["modules"], json!([]));
    }

    // Мутации: лишний или пропавший ключ; `null` не до первого замера.
    #[tokio::test(start_paused = true)]
    async fn http_system_stats_shape() {
        let mut x = hx_prep(|f| f.set_iface("WifiMaster0", json!({"temperature": 58}))).await;
        std::fs::write(x.d.join("temp"), "61000\n").unwrap();
        x.load(0);
        let s = x.spawn();
        assert_eq!(get_view(State(s.clone())).await.0, Value::Null);
        // Список, снятый при старте, устаревает — иначе отдаётся из памяти.
        sleep(Duration::from_secs(61)).await;
        let _panel = x.w.bus.subscribe(SubKind::Panel).unwrap();
        x.step(10).await;
        x.step(10).await;
        let v = get_view(State(s)).await.0;
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(
            keys(&v),
            ["coreUptimeSec", "cpuPercent", "cpuTempC", "history", "memAvailableKb", "memTotalKb", "modules", "rssKb", "totalKb", "uptimeSec", "wifi24TempC"]
        );
        assert_eq!(keys(&v["history"]), ["cpu", "memUsedKb", "totalKb"]);
    }
}
