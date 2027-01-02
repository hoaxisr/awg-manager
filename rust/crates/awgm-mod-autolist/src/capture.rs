//! Наблюдение за домашней сетью (B1–B7): сокеты с фильтром в ядре роутера, таблица соединений, поводы.

mod filter;
#[cfg(test)]
pub mod fixtures;
mod flows;
mod hello;
mod names;
mod packet;
mod socket;

use std::future::{pending, poll_fn};
use std::io;
use std::sync::Arc;
use std::task::Poll;

use serde::Serialize;
use tokio::time::{Instant, sleep_until};

pub use flows::{Cause, Suspect};
use flows::Table;
use socket::Tap;
pub use socket::index;

/// Пакетов с одного сокета подряд: остальная работа модуля идёт в том же потоке.
const ROUND: usize = 64;

/// Мост домашней сети: id NDMS и номер устройства. Мост пересоздали — номер другой.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bridge {
    pub id: Arc<str>,
    pub index: u32,
}

/// Счётчики наблюдения: без доменов и адресов.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub packets: u64,
    /// Потеряно ядром роутера: очередь сокета была полна.
    pub lost: u64,
    pub flows: usize,
    pub names: usize,
    pub missed: u64,
    pub nameless: u64,
}

pub struct Watch {
    taps: Vec<(Arc<str>, Tap)>,
    table: Table,
    packets: u64,
}

impl Watch {
    pub fn open(bridges: &[Bridge]) -> io::Result<Watch> {
        let open = |b: &Bridge| Ok((b.id.clone(), Tap::open(b.index)?));
        Ok(Watch { taps: bridges.iter().map(open).collect::<io::Result<_>>()?, table: Table::default(), packets: 0 })
    }

    /// Ждёт пакетов или срока ближайшего соединения и отдаёт поводы. Кончается только отказом сокета.
    pub async fn next(&mut self, buf: &mut [u8]) -> io::Result<Vec<Suspect>> {
        let due = self.table.next();
        let silence = async {
            match due {
                Some(at) => sleep_until(at).await,
                None => pending().await,
            }
        };
        let taps = &self.taps;
        let ready = poll_fn(|cx| {
            for (n, (_, tap)) in taps.iter().enumerate() {
                if let Poll::Ready(done) = tap.poll_ready(cx) {
                    return Poll::Ready(done.map(|()| n));
                }
            }
            Poll::Pending
        });
        let mut out = Vec::new();
        tokio::select! {
            n = ready => {
                let n = n?;
                self.read(n, buf, &mut out)?;
                // Первый сокет под нагрузкой не заслоняет остальные.
                self.taps.rotate_left(n + 1);
                tokio::task::yield_now().await;
            }
            () = silence => {}
        }
        out.extend(self.table.overdue(Instant::now()));
        Ok(out)
    }

    fn read(&mut self, n: usize, buf: &mut [u8], out: &mut Vec<Suspect>) -> io::Result<()> {
        let (bridge, tap) = &self.taps[n];
        for _ in 0..ROUND {
            match tap.read(buf) {
                Ok(Some((head, len))) => {
                    self.packets += 1;
                    out.extend(self.table.packet(bridge, head, &buf[..len], Instant::now()));
                }
                Ok(None) => break,
                // Мост опустили: поднимут — сокет услышит его снова сам.
                Err(e) if e.raw_os_error() == Some(libc::ENETDOWN) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// С прошлого вопроса — потерянное, остальное — с начала наблюдения.
    pub fn counts(&self) -> Counts {
        let (flows, names) = self.table.sizes();
        let lost = self.taps.iter().map(|(_, tap)| u64::from(tap.lost())).sum();
        Counts { packets: self.packets, lost, flows, names, missed: self.table.missed, nameless: self.table.nameless }
    }
}

/// Место под один пакет.
pub fn buffer() -> Vec<u8> {
    vec![0; filter::SNAP]
}

#[cfg(test)]
mod tests;
