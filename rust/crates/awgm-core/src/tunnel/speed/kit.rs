//! Поддельный `iperf3` под `--sys-root` теста (`<d>/root`) и зритель потока `speedtest`.

use std::sync::Arc;

use awgm_devkit::{TmpDir, pipe_line, within};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedReceiver;

use super::{Goal, IPERF3};
use crate::bus::{Bus, Event, Sub, SubKind};
use crate::testutil::streamed;
use crate::tunnel::world::World;

pub(crate) const SECOND: &str = "[  5]   0.00-1.00   sec   256 KBytes  2.10 Mbits/sec    0    107 KBytes";

pub(crate) fn install(d: &TmpDir, body: &str) {
    d.script(&format!("root{IPERF3}"), body);
}

/// `iperf3`, который отдал первую секунду и висит; ответ — его pid, когда он запустится.
pub(crate) fn hung(d: &TmpDir) -> impl Future<Output = u32> {
    let (path, pid) = d.pipe("iperf-pid");
    install(d, &format!("echo '{SECOND}'\necho $$ > {}\nexec sleep 60", path.display()));
    async { pipe_line(pid).await.parse().unwrap() }
}

pub(crate) struct Viewer {
    _panel: Sub,
    tap: UnboundedReceiver<Arc<Event>>,
}

impl Viewer {
    pub(crate) fn new(bus: &Bus) -> Viewer {
        Viewer { _panel: bus.subscribe(SubKind::Panel).unwrap(), tap: bus.tap() }
    }

    /// Следующее событие `speedtest`.
    pub(crate) async fn next(&mut self) -> Value {
        let next = async {
            loop {
                if let Event::Stream { name, data } = &*self.tap.recv().await.unwrap()
                    && name == "speedtest"
                {
                    return data.clone();
                }
            }
        };
        within("события speedtest нет", next).await
    }

    /// Пришедшее и ещё не прочитанное.
    pub(crate) fn rest(&mut self) -> Vec<Value> {
        streamed(&mut self.tap, "speedtest")
    }
}

/// Идущий замер туннеля `id` мимо ручки: его процесс и зритель, прочитавший первую секунду.
pub(crate) async fn measuring(w: &World, d: &TmpDir, id: &str) -> (u32, Viewer) {
    let pid = hung(d);
    let mut v = Viewer::new(&w.bus);
    let goal: Goal = serde_json::from_str(r#"{"host":"a.example","port":5201,"direction":"upload"}"#).unwrap();
    w.speed.claim(id.parse().unwrap(), goal.direction).unwrap().start(&goal, "nwg2");
    let pid = pid.await;
    assert_eq!(v.next().await["second"], 1);
    (pid, v)
}
