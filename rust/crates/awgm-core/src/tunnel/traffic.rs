//! История и поток трафика туннелей и прокси модулей (system B19–B21, Q2(а)). Хранятся интервалы, а не точки: два
//! кольца постоянной длины на ряд, только в памяти. Счётчики туннелей — те же чтения, что у их наблюдения, без NDMS.

mod proxies;

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use awgm_proto::error::Code;
use awgm_proto::name::ModuleName;
use awgm_proto::proxy_traffic::LineId;
use awgm_proto::tunnel::AnyTunnelId;
use axum::Json;
use axum::extract::{FromRef, State};
use axum::http::Uri;
use axum::response::{IntoResponse, Response};
use serde::{Serialize, Serializer};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval};

use proxies::{Proxies, Proxy};
use super::observe;
use super::guest::Guests;
use super::world::World;
use crate::bus::Event;
use crate::http::{ApiError, App, param};
use crate::sys::sampler::Sampler;

const WATCHED_EVERY: Duration = Duration::from_secs(10);
const IDLE_EVERY: Duration = Duration::from_secs(60);
const EVENT: &str = "traffic";

/// Кольца: шаг, секунды, и длина. Час и сутки — завершённых интервалов, поэтому сверх них — текущий, а у суток
/// ещё четыре минуты: граница пятиминутки отстаёт от головы.
const RINGS: [(u64, usize); 2] = [(10, 360 + 1), (60, 1440 + 5)];
const FINE: usize = 0;
const COARSE: usize = 1;

/// Чтения дальше друг от друга — перевели часы: на какое время лёг объём, неизвестно.
const GAP: u64 = 180;

/// Приём и отдача, байты.
type Bytes2 = [u64; 2];

/// Чей ряд. Прокси — `<модуль>:<id>`; туннелей у такого модуля нет (манифест), ключи не совпадут.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Tunnel(AnyTunnelId),
    Proxy(ModuleName, LineId),
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::Tunnel(id) => id.fmt(f),
            Key::Proxy(module, id) => write!(f, "{module}:{id}"),
        }
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// Чтение ряда; `None` — стоит или счётчики не прочитались.
type Read = (Key, Option<Bytes2>);

#[derive(Clone)]
struct Ring {
    step: u64,
    /// Номер текущего интервала от эпохи.
    head: u64,
    cells: Vec<Bytes2>,
}

impl Ring {
    /// Голова — на `k`: пропущенные ячейки пусты. Часы перевели назад — пусто и всё, что стало будущим.
    fn seek(&mut self, k: u64) {
        let len = self.cells.len() as u64;
        let (from, to) = if k > self.head { (self.head + 1, k) } else { (k + 1, self.head) };
        for i in from.max((to + 1).saturating_sub(len))..=to {
            *self.cell(i) = [0; 2];
        }
        self.head = k;
    }

    fn cell(&mut self, k: u64) -> &mut Bytes2 {
        let len = self.cells.len() as u64;
        &mut self.cells[(k % len) as usize]
    }

    /// Объём отрезка `a..b` — по интервалам, пропорционально времени; сумма долей равна объёму.
    fn add(&mut self, a: u64, b: u64, volume: Bytes2) {
        let dt = b - a;
        let by = |v: u64, t: u64| v / dt * (t - a) + v % dt * (t - a) / dt;
        let mut from = a;
        while from < b {
            let k = from / self.step;
            let to = b.min((k + 1) * self.step);
            self.seek(k);
            for (cell, v) in self.cell(k).iter_mut().zip(volume) {
                *cell += by(v, to) - by(v, from);
            }
            from = to;
        }
    }
}

#[derive(Clone)]
struct Line {
    /// Прошлое чтение; `None` — до следующего объём неизвестен: туннель стоял.
    last: Option<u64>,
    /// Счётчики последнего чтения.
    total: Bytes2,
    rings: [Ring; 2],
}

impl Line {
    fn new() -> Line {
        let rings = RINGS.map(|(step, len)| Ring { step, head: 0, cells: vec![[0; 2]; len] });
        Line { last: None, total: [0; 2], rings }
    }

    fn feed(&mut self, at: u64, read: Option<Bytes2>) {
        if let (Some(last), Some([rx, tx])) = (self.last, read)
            && at > last
            && at - last <= GAP
            // Любой из счётчиков убыл — интерфейс создан заново, отсчёт с нуля у обоих.
            && let (Some(rx), Some(tx)) = (rx.checked_sub(self.total[0]), tx.checked_sub(self.total[1]))
        {
            self.rings.iter_mut().for_each(|r| r.add(last, at, [rx, tx]));
        }
        // И у стоящего: ячейки прошлого круга не должны вернуться.
        self.rings.iter_mut().for_each(|r| r.seek(at / r.step));
        self.last = read.map(|_| at);
        self.total = read.unwrap_or(self.total);
    }
}

/// Периоды `GET /api/traffic`.
#[derive(Clone, Copy)]
enum Period {
    M3,
    H1,
    H3,
    H24,
}

impl Period {
    fn parse(s: &str) -> Option<Period> {
        Some(match s {
            "3m" => Period::M3,
            "1h" => Period::H1,
            "3h" => Period::H3,
            "24h" => Period::H24,
            _ => return None,
        })
    }

    /// Кольцо, ячеек в интервале, интервалов.
    fn shape(self) -> (usize, u64, u64) {
        match self {
            Period::M3 => (FINE, 1, 18),
            Period::H1 => (FINE, 1, 360),
            Period::H3 => (COARSE, 1, 180),
            Period::H24 => (COARSE, 5, 288),
        }
    }
}

/// Завершённые интервалы подряд с `start`; тело ручки и события.
#[derive(Serialize)]
pub(crate) struct Out<'a> {
    /// Секунды.
    step: u64,
    start: u64,
    /// Ряды прокси — здесь же.
    tunnels: BTreeMap<&'a Key, Series>,
    proxies: &'a [Proxy],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Series {
    rx: Vec<u64>,
    tx: Vec<u64>,
    rx_total: u64,
    tx_total: u64,
}

#[derive(Clone, Default)]
pub struct History {
    /// Последнее чтение, секунды Unix; 0 — его не было. Завершённость интервала — по нему, а не по часам: объём
    /// после него ещё не известен.
    at: u64,
    lines: BTreeMap<Key, Line>,
    proxies: Vec<Proxy>,
}

impl History {
    /// Чтение всех рядов; кого в `read` нет — забыт.
    fn feed(&mut self, at: u64, read: Vec<Read>) {
        let mut old = std::mem::take(&mut self.lines);
        for (id, bytes) in read {
            // Память — с первого чтения: выключенному туннелю кольца не нужны.
            let Some(mut line) = old.remove(&id).or_else(|| bytes.map(|_| Line::new())) else { continue };
            line.feed(at, bytes);
            self.lines.insert(id, line);
        }
        self.at = at;
    }

    fn view(&self, p: Period) -> Out<'_> {
        let (ring, per, n) = p.shape();
        let end = self.at / (RINGS[ring].0 * per);
        self.out(ring, per, end.saturating_sub(n), end)
    }

    /// Интервалы, завершившиеся после чтения `since`; часы перевели — `None`.
    fn closed(&self, since: u64) -> Option<Out<'_>> {
        let step = RINGS[FINE].0;
        let (from, end) = (since / step, self.at / step);
        (from < end && self.at - since <= GAP).then(|| self.out(FINE, 1, from, end))
    }

    fn out(&self, ring: usize, per: u64, from: u64, end: u64) -> Out<'_> {
        let step = RINGS[ring].0 * per;
        let series = |l: &Line| {
            let r = &l.rings[ring];
            let len = r.cells.len() as u64;
            let sum = |i: usize| (from..end).map(|k| (k * per..(k + 1) * per).map(|c| r.cells[(c % len) as usize][i]).sum()).collect();
            Series { rx: sum(0), tx: sum(1), rx_total: l.total[0], tx_total: l.total[1] }
        };
        Out { step, start: from * step, tunnels: self.lines.iter().map(|(id, l)| (id, series(l))).collect(), proxies: &self.proxies }
    }
}

pub type Traffic = Sampler<History>;

impl FromRef<App> for Traffic {
    fn from_ref(a: &App) -> Traffic {
        a.traffic.clone()
    }
}

/// `GET /api/traffic?period=3m|1h|3h|24h`, без `period` — час.
pub(crate) async fn get_view(State(t): State<Traffic>, uri: Uri) -> Result<Response, ApiError> {
    let p = param(&uri, "period").unwrap_or("1h");
    let p = Period::parse(p).ok_or_else(|| ApiError::new(Code::InvalidBody, format!("period: {p} — не 3m, 1h, 3h и не 24h")))?;
    Ok(t.with(|h| Json(h.view(p)).into_response()))
}

/// `now` — секунды Unix.
pub fn spawn(w: World, guests: Guests, now: impl Fn() -> u64 + Send + Sync + 'static) -> Traffic {
    let sources = Sources { w, proxies: Proxies::new(guests.modules().clone()), guests };
    Sampler::spawn(|history| run(sources, now, history))
}

async fn run(mut sources: Sources, now: impl Fn() -> u64, history: watch::Sender<History>) {
    let mut last: Option<Instant> = None;
    let mut tick = interval(WATCHED_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        // Срок — по назначенному времени тика: опоздание самого чтения сдвинуло бы минуту на лишний тик.
        let t = tick.tick().await;
        let viewers = sources.w.bus.viewers();
        if !viewers && last.is_some_and(|l| t - l < IDLE_EVERY) {
            continue;
        }
        last = Some(t);
        sources.take(now(), viewers, &history).await;
    }
}

struct Sources {
    w: World,
    guests: Guests,
    proxies: Proxies,
}

impl Sources {
    /// Одно чтение в момент `at`; `viewers` — завершённые им интервалы нужны панели.
    async fn take(&mut self, at: u64, viewers: bool, history: &watch::Sender<History>) {
        // Молчащий модуль не сдвигает чтение туннелей: оно идёт рядом.
        let ((mut read, devices), proxies) = tokio::join!(counters(&self.w, &self.guests), self.proxies.read());
        read.extend(proxies);
        let proxies = self.proxies.list(&devices);
        let mut closed = None;
        history.send_modify(|h| {
            let since = h.at;
            h.feed(at, read);
            h.proxies = proxies;
            closed = h.closed(since).filter(|_| viewers).map(|o| serde_json::to_value(o).expect("ключи — строки, значения — числа"));
        });
        if let Some(data) = closed {
            self.w.bus.publish(Event::Stream { name: EVENT.to_owned(), data });
        }
    }
}

/// Счётчики по записям, своим и модулей, и чьё какое устройство ядра: выключенный туннель не читается.
async fn counters(w: &World, guests: &Guests) -> (Vec<Read>, BTreeMap<String, Key>) {
    let snap = w.store.get();
    let mut rows = guests.counters().await;
    for (id, t) in snap.tunnels.iter() {
        let bytes = if t.enabled() { observe::counters(w, t).await.1 } else { None };
        rows.push((id.clone().into(), t.link().map(|l| l.kernel().to_owned()), bytes.map(|(rx, tx)| [rx, tx])));
    }
    let devices = rows.iter().filter_map(|(id, dev, _)| Some((dev.clone()?, Key::Tunnel(id.clone())))).collect();
    (rows.into_iter().map(|(id, _, bytes)| (Key::Tunnel(id), bytes)).collect(), devices)
}

#[cfg(test)]
mod tests;
