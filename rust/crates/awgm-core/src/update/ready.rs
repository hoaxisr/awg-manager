//! «Путь загрузок появился» (package.md Q6): повод проверить версию и обновить компоненты. Это подъём WAN, выбранный
//! туннель, ставший годным, возвращение его связи и новый путь. Только события шины: ни таймера, ни опроса.
//!
//! Рукопожатие туннеля на модуле ядра события не даёт (R005), но ждать его незачем: годен уже поднятый
//! (`Via::interface`). Сервер, оживший у поднятого, виден лишь проверке туннеля (`tunnel.check`), если она включена.

use std::sync::Arc;

use awgm_proto::check::CheckEvent;
use awgm_proto::events::CoreEvent;
use awgm_proto::tunnel::{AnyTunnelId, TunnelId};
use tokio::sync::{mpsc, watch};

use super::check::changed;
use super::via::Via;
use crate::bus::Event;

enum Told {
    /// Состояние туннеля могло смениться.
    State,
    /// Проверка туннеля снова прошла.
    Alive,
}

fn told(e: &Event, via: &TunnelId) -> Option<Told> {
    match e {
        Event::Core(CoreEvent::TunnelChanged { id } | CoreEvent::TunnelDeleted { id }) if id == via => Some(Told::State),
        Event::Core(CoreEvent::TunnelCheck { id: AnyTunnelId::Own(id), state: CheckEvent::Recovered, .. }) if id == via => Some(Told::Alive),
        _ => None,
    }
}

/// Растит `ready` на каждый повод. О смене `via` говорит `edit` — когда записано всё; негодный новый путь не повод,
/// и проверку, которая покажет отказ, просит `check`.
pub async fn watch(via: Via, mut wan_ups: watch::Receiver<u64>, mut tap: mpsc::UnboundedReceiver<Arc<Event>>, ready: watch::Sender<u64>, check: impl Fn()) {
    let usable = async |id: &Option<TunnelId>| via.interface(id.as_ref()).await.is_ok();
    let mut path = via.setting();
    let mut was = usable(&path).await;
    loop {
        let go = tokio::select! {
            Ok(()) = wan_ups.changed() => true,
            e = tap.recv() => {
                let Some(e) = e else { return };
                if *e == changed("settings") && via.setting() != path {
                    path = via.setting();
                    was = usable(&path).await;
                    if !was {
                        check();
                    }
                    was
                } else {
                    match path.as_ref().and_then(|id| told(&e, id)) {
                        Some(Told::State) => {
                            let before = std::mem::replace(&mut was, usable(&path).await);
                            was && !before
                        }
                        Some(Told::Alive) => usable(&path).await,
                        None => false,
                    }
                }
            }
        };
        if go {
            ready.send_modify(|n| *n += 1);
        }
    }
}

#[cfg(test)]
#[path = "ready_tests.rs"]
mod tests;
