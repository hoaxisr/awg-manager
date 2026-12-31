//! Трафик прокси FIRC (B44). `fircd` отдаёт не байты, а среднюю скорость ровно за время с прошлого ответа
//! `/tunnels/state`, один отрезок на всех спросивших; объём — скорость × время между соседними ответами. Поэтому в счёт
//! идёт каждый такой ответ, прошедший через модуль: и вопрос ядра, и страницы панели.
//!
//! Спросили `fircd` мимо модуля (его собственная страница) — скорость последнего отрезка считается верной и для
//! пропущенного: времени отрезка `fircd` не называет.

use std::collections::BTreeMap;

use awgm_proto::proxy_traffic::{LineId, ProxyLine, ProxyTraffic, Uplink, line_name};
use axum::body::{Body, Bytes};
use axum::http::Uri;
use axum::http::response::Parts;
use axum::response::Response;
use http_body_util::BodyExt;
use serde::Deserialize;
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::Instant;

use super::{Proxy, upstream_failure};

const STATE: &str = "/api/v1/tunnels/state";
/// Список прокси в панели.
const PAGE: &str = "/engine/firc/proxy";

#[derive(Default)]
pub(super) struct Meter(Mutex<BTreeMap<LineId, Count>>);

struct Count {
    /// Прошлый ответ, в котором прокси был.
    at: Instant,
    /// Приём и отдача, байты.
    total: [u64; 2],
}

#[derive(Deserialize)]
struct State {
    tunnels: Vec<Rate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rate {
    id: LineId,
    rx_bps: u64,
    tx_bps: u64,
}

/// Очередь спросить `/tunnels/state` — от запроса до учёта ответа: два ответа, учтённые не в том порядке, в каком их
/// считал `fircd`, приписали бы скорость чужому отрезку.
pub(super) struct Turn<'a>(MutexGuard<'a, BTreeMap<LineId, Count>>);

impl Meter {
    pub async fn turn(&self) -> Turn<'_> {
        Turn(self.0.lock().await)
    }

    /// Очередь — только запросу, ответ на который надо учесть.
    pub async fn turn_for(&self, method: &str, path: &str) -> Option<Turn<'_>> {
        if method == "GET" && path == STATE { Some(self.turn().await) } else { None }
    }
}

impl Turn<'_> {
    /// Учесть ответ `fircd` и отдать его клиенту байт в байт.
    pub async fn pass(mut self, parts: Parts, body: Body) -> Response {
        match whole(body).await {
            Ok((at, body)) => {
                self.saw(at, &body);
                Response::from_parts(parts, Body::from(body))
            }
            Err(refused) => refused,
        }
    }

    /// Первый ответ о прокси объёма не даёт, кого в ответе нет — забыт. `false` — тело не той формы, счёт прежний.
    pub fn saw(&mut self, at: Instant, body: &[u8]) -> bool {
        let Ok(state) = serde_json::from_slice::<State>(body) else { return false };
        let mut old = std::mem::take(&mut *self.0);
        for t in state.tunnels {
            let was = old.remove(&t.id).unwrap_or(Count { at, total: [0; 2] });
            let ms = at.saturating_duration_since(was.at).as_millis() as u64;
            let sum = |total: u64, bps: u64| total.saturating_add(bps.saturating_mul(ms) / 1000);
            let total = [sum(was.total[0], t.rx_bps), sum(was.total[1], t.tx_bps)];
            self.0.insert(t.id, Count { at, total });
        }
        true
    }

    #[cfg(test)]
    pub fn totals(&self) -> Vec<(String, u64, u64)> {
        self.0.iter().map(|(id, c)| (id.to_string(), c.total[0], c.total[1])).collect()
    }
}

/// Ответ `/tunnels/state` целиком и его момент — приход заголовков: скорость к нему уже посчитана, а тело бывает большим.
/// Предела нет: это же тело `fircd` уже собрал в памяти.
async fn whole(body: Body) -> Result<(Instant, Bytes), Response> {
    let at = Instant::now();
    let body = body.collect().await.map_err(|_| upstream_failure())?;
    Ok((at, body.to_bytes()))
}

/// Настройки прокси. Только названное здесь: в ответе `fircd` есть ссылки и адреса подписок. `Debug` у типов нет.
#[derive(Deserialize)]
struct Config {
    tunnels: Vec<Tunnel>,
}

#[derive(Deserialize)]
struct Tunnel {
    id: LineId,
    device: String,
    description: String,
    uplink: Way,
    sources: Vec<Source>,
}

/// У ссылки `url` нет: только у подписки. Дальше `host_of` он не идёт.
#[derive(Deserialize)]
struct Source {
    #[serde(default)]
    url: String,
}

#[derive(Deserialize)]
struct Way {
    kind: String,
    r#ref: String,
}

/// Узел подписки, как его пишет панель (`hostOf` в `tunnelCards.ts`): без пути, запроса и учётных данных.
fn host_of(url: &str) -> Option<String> {
    let u: Uri = url.parse().ok()?;
    let default = if u.scheme_str() == Some("https") { 443 } else { 80 };
    let host = u.host()?;
    Some(u.port_u16().filter(|p| *p != default).map_or_else(|| host.to_owned(), |p| format!("{host}:{p}")))
}

impl Tunnel {
    /// Имя — то же, что на странице прокси (`titleOf` в `tunnelCards.ts`).
    fn line(self, count: &Count) -> ProxyLine {
        let [rx, tx] = count.total;
        let host = self.sources.iter().find(|s| !s.url.is_empty()).and_then(|s| host_of(&s.url)).unwrap_or_default();
        let name = [&self.description, &host, &self.device].into_iter().find_map(|s| line_name(s)).unwrap_or_else(|| self.id.to_string());
        let uplink = match self.uplink.kind.as_str() {
            "iface" => Some(Uplink::Device(self.uplink.r#ref)),
            "tunnel" => self.uplink.r#ref.parse().ok().map(Uplink::Line),
            _ => None,
        };
        ProxyLine { id: self.id, name, rx, tx, uplink }
    }
}

impl Proxy {
    /// Ответ ядру на `GET /traffic`. Пакет и владельца не проверяет, как `handle`. Отказ — готовым ответом, счёт цел.
    pub async fn traffic(&self) -> Result<ProxyTraffic, Response> {
        // Настройки — первыми: чего нет в более свежем состоянии, того уже нет.
        let config: Config = self.read("/api/v1/tunnels").await?;
        let mut turn = self.meter.turn().await;
        let (at, body) = whole(self.ask(STATE).await?).await?;
        if !turn.saw(at, &body) {
            return Err(upstream_failure());
        }
        let line = |t: Tunnel| turn.0.get(&t.id).map(|count| t.line(count));
        let mut lines: Vec<_> = config.tunnels.into_iter().filter_map(line).collect();
        let known: Vec<_> = lines.iter().map(|l| l.id.clone()).collect();
        for l in &mut lines {
            l.uplink.take_if(|u| matches!(u, Uplink::Line(to) if !known.contains(to)));
        }
        Ok(ProxyTraffic { href: PAGE.to_owned(), lines })
    }
}
