//! Вход в панель.
//!
//! Пароль и всё, что его заменяет (хэши от него, ключи, состояния хэшей), после счёта затирается. Затереть
//! нельзя то, чем распоряжаются компилятор и сами крейты: копии в регистрах и на стеке, оставшиеся от
//! вычислений и перемещений, и рабочие буферы `sha-crypt`.

pub mod kdf;
pub mod limit;
pub mod router;
pub mod session;
pub mod shadow;

use md5::digest::{Digest, FixedOutputReset, Output};
use zeroize::{ZeroizeOnDrop, Zeroizing};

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
