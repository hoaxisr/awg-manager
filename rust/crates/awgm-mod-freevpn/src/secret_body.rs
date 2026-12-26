//! Тело запроса с ключом, лицензией, учётной записью или `relayUrl` (B50): serde цитирует присланное, поэтому
//! отказ разбора — постоянным текстом.

use awgm_proto::body::raw;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use serde::de::DeserializeOwned;

/// Пустое тело — то же, что `{}`: у обязательных полей и это отказ.
pub(crate) fn secret_body<T: DeserializeOwned>(b: Result<Bytes, BytesRejection>) -> Result<T, Fail> {
    let bytes = raw(b)?;
    let json = if bytes.iter().all(u8::is_ascii_whitespace) { b"{}" } else { &bytes[..] };
    serde_json::from_slice(json)
        .map_err(|_| Fail::common(Code::InvalidBody, "тело запроса не разобрано: не JSON, незнакомое поле или значение не того типа"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::get_warp::GetWarpRequest;

    // Кнопка «Получить WARP» тела не шлёт. Мутация: пустое тело — отказ → красный.
    #[test]
    fn empty_body_is_an_empty_object() {
        for body in ["", " \n", "{}"] {
            let req = secret_body::<GetWarpRequest>(Ok(body.into()));
            assert!(req.is_ok_and(|r| r == GetWarpRequest::default()), "{body:?}");
        }
    }
}
