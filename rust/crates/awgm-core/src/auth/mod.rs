//! Вход в панель.
//!
//! Пароль и всё, что его заменяет (хэши от него, ключи, состояния хэшей), после счёта затирается. Затереть
//! нельзя то, чем распоряжаются компилятор и сами крейты: копии в регистрах и на стеке, оставшиеся от
//! вычислений и перемещений, рабочие буферы `sha-crypt` и буферы HTTP и JSON,
//! через которые пароль пришёл.

pub mod access;
pub mod kdf;
pub mod limit;
pub mod router;
pub mod session;
pub mod shadow;

use std::fmt::Display;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use awgm_proto::error::Code;
use awgm_store::StoreHandle;
use md5::digest::{Digest, FixedOutputReset, Output};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tokio::time::Instant;
use zeroize::{ZeroizeOnDrop, Zeroizing};

use crate::data::CoreData;
use crate::http::ApiError;
use crate::log;
use limit::{ClientKey, Clients, Peer};
use session::{Lease, Sessions};

/// Вход в панель: сессии, ключ API и пределы попыток.
#[derive(Clone)]
pub struct Auth {
    pub sessions: Sessions,
    clients: Arc<Mutex<Clients>>,
    store: StoreHandle<CoreData>,
}

#[cfg(test)]
thread_local! {
    /// Один раз — сразу после сверки ключа: то, что успело случиться до ответа на неё.
    pub static AFTER_KEY_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

impl Auth {
    pub fn new(sessions: Sessions, store: StoreHandle<CoreData>) -> Auth {
        Auth { sessions, clients: Arc::default(), store }
    }

    /// Тот ли это ключ, что выпущен. Не выпущен — не подходит никакой, пустой — никогда.
    pub fn key_matches(&self, bearer: &str) -> bool {
        let data = self.store.get();
        let Some(want) = &data.settings.auth.api_key_hash else { return false };
        let got = key_hash(bearer);
        !bearer.is_empty() && got.as_bytes().ct_eq(want.as_bytes()).into()
    }

    /// Вход по ключу. Аренда берётся до сверки: взятая после неё пережила бы отзыв, случившийся между ними.
    pub fn enter_by_key(&self, bearer: &str) -> Option<Lease> {
        let lease = self.sessions.key_lease();
        let ok = self.key_matches(bearer);
        #[cfg(test)]
        if let Some(f) = AFTER_KEY_CHECK.take() {
            f();
        }
        ok.then_some(lease)
    }

    /// Неверный ключ — такой же отказ клиента, как неверный пароль (Q6). `Err` — клиент закрыт. Верного ключа
    /// блок не касается: он сверяется раньше. С loopback — не отказ: так ходят скрипты самого роутера, а счёт у
    /// них общий с прокси, и отозванный ключ в одном из них закрывал бы вход всем, кто снаружи.
    pub fn key_refused(&self, peer: &Peer) -> Result<(), ApiError> {
        let (now, mut clients) = (Instant::now(), self.clients());
        let a = clients.begin(ClientKey::of(peer), now).map_err(too_many)?;
        if !peer.remote.ip().to_canonical().is_loopback() && clients.failed(a, now) {
            client_closed(format_args!("ключ API: клиент {}", peer.remote.ip().to_canonical()));
        }
        Ok(())
    }

    fn clients(&self) -> MutexGuard<'_, Clients> {
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Одна строка на блок: его 429 в журнал не пишутся.
fn client_closed(from: impl Display) {
    log::warn(format_args!("{from}: отказов подряд — {}, клиент закрыт на {} с", limit::CLIENT_FAILS, limit::IP_BLOCK.as_secs()));
}

/// Хэш ключа API, каким он лежит в `core.json`.
fn key_hash(key: &str) -> Zeroizing<String> {
    router::hex(&*hash::<Sha256, 32>(&[key.as_bytes()]))
}

/// 429 с целым числом секунд, не меньшим остатка; его же ответ несёт в `Retry-After`.
fn too_many(wait: Duration) -> ApiError {
    let secs = wait.as_millis().div_ceil(1000) as u64;
    ApiError::new(Code::TooManyAttempts, format!("слишком много попыток, повторите через {secs} с"))
        .with_details(serde_json::json!({ "retryAfter": secs }))
}

/// Хэш частей подряд. Состояние хэша затирает его `Drop` — отсюда `ZeroizeOnDrop`; `finalize` и
/// `chain_update` перемещали бы его, оставляя копии, — поэтому `_reset` и `update`.
fn hash<D: Digest + FixedOutputReset + ZeroizeOnDrop, const N: usize>(parts: &[&[u8]]) -> Zeroizing<[u8; N]>
where
    for<'a> &'a mut Output<D>: From<&'a mut [u8; N]>,
{
    let (mut d, mut out) = (D::new(), Zeroizing::new([0; N]));
    for part in parts {
        Digest::update(&mut d, part);
    }
    Digest::finalize_into_reset(&mut d, (&mut *out).into());
    out
}

/// Затирается при `Drop` — проверяет компилятор.
#[cfg(test)]
fn wiped<T: ZeroizeOnDrop>(_: &T) {}
