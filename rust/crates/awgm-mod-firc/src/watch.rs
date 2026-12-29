//! Живые состояния (B42): уведомления `fircd` (`GET /api/v1/system/changes`) становятся событиями
//! `firc.data`, причина события — название изменившейся части.
//!
//! Поток один на модуль и открыт, пока у панели есть зритель и не идёт операция. Кончился или не
//! открылся — новая попытка только по причине: появился зритель, пользователь что-то изменил,
//! операция кончилась. Таймеров и опроса нет; `fircd` без этого потока (404) работает без уведомлений.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, PoisonError};

use awgm_proto::core::Core;
use awgm_proto::invalidate::invalidate;
use awgm_proto::log;
use awgm_proto::sse::Frames;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde::Deserialize;
use tokio::sync::{Notify, watch};

use crate::oplock::OpLock;
use crate::proxy::{Proxy, RESOURCE_DATA, dial};

const PATH: &str = "/api/v1/system/changes";

/// Части, о которых панель знает (`FIRC_PARTS` в `frontend/src/lib/modules/firc/resources.ts`);
/// незнакомая пропускается.
const PARTS: [&str; 8] =
    ["groups", "tunnels", "autolist", "journal", "capture", "speedtest", "strategies", "settings"];

/// Причина «перечитать всё»: что было до подключения, `fircd` не досылает.
const ALL: &str = "all";

/// Событие `fircd`. Прочие поля в панель не идут: в них могли бы оказаться данные пользователя (B17).
#[derive(Deserialize)]
struct Changes {
    changed: Vec<String>,
}

pub struct Watch {
    proxy: Arc<Proxy>,
    lock: Arc<OpLock>,
    core: Core,
}

impl Watch {
    pub fn new(proxy: Arc<Proxy>, lock: Arc<OpLock>, core: Core) -> Self {
        Self { proxy, lock, core }
    }

    /// Конец ожидания закрывает поток.
    pub async fn run(self) -> Infallible {
        let unsent = Unsent::default();
        tokio::select! {
            never = self.follow(&unsent) => never,
            never = unsent.publish(&self.core) => never,
        }
    }

    /// Уход зрителя и начало операции (она может остановить `fircd`) закрывают поток сразу.
    async fn follow(&self, unsent: &Unsent) -> Infallible {
        let mut viewers = self.proxy.viewer_changes();
        let mut operation = self.lock.subscribe();
        loop {
            let wanted = *viewers.borrow_and_update() && !operation.borrow_and_update().busy;
            // Отправители живут в `self`: `changed` не отказывает.
            tokio::select! {
                _ = viewers.changed() => {}
                _ = operation.changed() => {}
                never = self.attempts(unsent), if wanted => match never {},
            }
        }
    }

    /// Одна попытка сейчас и по одной на правку пользователя, сделанную уже без потока.
    async fn attempts(&self, unsent: &Unsent) -> Infallible {
        let mut edits: watch::Receiver<()> = self.proxy.edits();
        loop {
            self.listen(unsent).await;
            edits.mark_unchanged();
            let _ = edits.changed().await;
        }
    }

    /// До конца потока. Панели не ждёт: клиента, который не читает, `fircd` отключает.
    async fn listen(&self, unsent: &Unsent) {
        let Some(mut sender) = dial(self.proxy.socket()).await else { return };
        let request = Request::get(PATH).header(header::HOST, "unix").body(Body::empty()).expect("запрос собирается");
        let Ok(response) = sender.send_request(request).await else { return };
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND => return,
            status => return log::warn(format_args!("уведомления FIRC: fircd ответил {status}")),
        }
        let mut body = response.into_body();
        let mut frames = Frames::default();
        let mut first = true;
        while let Some(Ok(chunk)) = body.frame().await {
            if let Ok(data) = chunk.into_data() {
                frames.push(&data);
            }
            loop {
                match frames.take() {
                    Ok(None) => break,
                    // Комментарий.
                    Ok(Some(frame)) if frame.data.is_empty() => {}
                    Ok(Some(frame)) => match serde_json::from_str::<Changes>(&frame.data) {
                        Ok(_) if std::mem::take(&mut first) => unsent.add([ALL]),
                        Ok(event) => unsent.add(PARTS.into_iter().filter(|part| event.changed.iter().any(|c| c == part))),
                        Err(_) => log::warn("уведомления FIRC: событие не разобрано"),
                    },
                    Err(_) => return log::warn("уведомления FIRC: событие длиннее предела"),
                }
            }
        }
    }
}

/// Причины, ещё не отданные ядру. Повторы складываются: сколько бы ядро ни молчало, больше
/// названий частей здесь не накопится.
#[derive(Default)]
struct Unsent {
    reasons: Mutex<BTreeSet<&'static str>>,
    more: Notify,
}

impl Unsent {
    fn add(&self, reasons: impl IntoIterator<Item = &'static str>) {
        self.reasons.lock().unwrap_or_else(PoisonError::into_inner).extend(reasons);
        self.more.notify_one();
    }

    async fn publish(&self, core: &Core) -> Infallible {
        loop {
            self.more.notified().await;
            let reasons = std::mem::take(&mut *self.reasons.lock().unwrap_or_else(PoisonError::into_inner));
            for reason in reasons {
                invalidate(core, RESOURCE_DATA, reason).await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
