//! Запись разделов настроек ядра (system B12). Проверяет и применяет раздел его владелец.

use std::convert::Infallible;

use awgm_proto::error::Code;
use awgm_store::{Changed, StoreHandle, UpdateError};

use crate::auth::access::detached;
use crate::bus::{Bus, Event, Resource};
use crate::data::{CoreData, Settings};
use crate::http::ApiError;
use crate::log;

/// Записать, затем применить: незаписанное не действует. Записанное применяется и без клиента.
/// Не изменилось — ни записи, ни события. `what` — чьи настройки, для журнала.
pub async fn write(store: StoreHandle<CoreData>, bus: Bus, what: &'static str, set: impl FnOnce(&mut Settings) + Send + 'static, apply: impl FnOnce() + Send + 'static) -> Result<(), ApiError> {
    detached(async move {
        let r = store.update(|c| {
            set(&mut c.settings);
            Ok::<(), Infallible>(())
        });
        match r.await {
            Ok(Changed::Unchanged) => return Ok(()),
            Ok(Changed::Written) => {}
            Err(e @ UpdateError::Closed) => return Err(ApiError::new(Code::Unavailable, e.to_string())),
            Err(e) => {
                log::error(format_args!("настройки {what} не записаны: {e}"));
                return Err(ApiError::new(Code::Internal, e.to_string()));
            }
        }
        apply();
        bus.publish(Event::Invalidated { resource: Resource::Settings.into(), reason: "changed".to_owned() });
        Ok(())
    })
    .await
}
