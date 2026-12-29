//! Тело запроса к API модуля: отказ экстрактора axum — текстом, здесь — в форме контракта.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::http::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::error::Code;
use crate::fail::Fail;

pub fn raw(b: Result<Bytes, BytesRejection>) -> Result<Bytes, Fail> {
    b.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => Fail::common(Code::BodyTooLarge, "тело запроса длиннее 2 МиБ"),
        _ => Fail::common(Code::InvalidBody, e.body_text()),
    })
}

/// Тело JSON. Текст отказа — от serde, а он цитирует присланное. Телу с ключом, паролем или учётной записью
/// нужны [`raw`] и постоянный текст.
pub fn json<T: DeserializeOwned>(b: Result<Bytes, BytesRejection>) -> Result<T, Fail> {
    serde_json::from_slice(&raw(b)?).map_err(|e| Fail::common(Code::InvalidBody, e.to_string()))
}

/// Тело с ключом, паролем, адресом подписки или учётной записью: serde цитирует присланное, поэтому отказ
/// разбора — постоянным текстом. Пустое тело — то же, что `{}`: у обязательных полей и это отказ.
pub fn secret<T: DeserializeOwned>(b: Result<Bytes, BytesRejection>) -> Result<T, Fail> {
    let bytes = raw(b)?;
    let json = if bytes.iter().all(u8::is_ascii_whitespace) { b"{}" } else { &bytes[..] };
    serde_json::from_slice(json)
        .map_err(|_| Fail::common(Code::InvalidBody, "тело запроса не разобрано: не JSON, незнакомое поле или значение не того типа"))
}

/// `deserialize_with` поля частичной правки, которое `null` стирает: `Some(None)` — прислан `null`,
/// `None` (с `default`) — не прислано.
pub fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(from: D) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(from).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::{FromRequest, Request};
    use hyper::body::Frame;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    /// Тело, оборвавшееся на чтении.
    struct Broken;

    impl hyper::body::Body for Broken {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
            Poll::Ready(Some(Err(std::io::Error::other("обрыв"))))
        }
    }

    async fn parse(body: Body) -> Result<u8, (u16, String)> {
        let b = Bytes::from_request(Request::new(body), &()).await;
        json::<u8>(b).map_err(|Fail(status, body)| (status.as_u16(), body.code))
    }

    // Мутации: 413 — как негодное тело; отказ разбора — другим кодом → красный.
    #[tokio::test]
    async fn body_refusals_in_contract_form() {
        assert_eq!(parse(Body::from("7")).await, Ok(7));
        assert_eq!(parse(Body::from("{")).await, Err((400, "invalid_body".into())));
        // Предел axum по умолчанию; роутер модуля его не меняет.
        let long = " ".repeat(2 * 1024 * 1024 + 1);
        assert_eq!(parse(Body::from(long)).await, Err((413, "body_too_large".into())));
        assert_eq!(parse(Body::new(Broken)).await, Err((400, "invalid_body".into())));
    }

    #[derive(Debug, Default, PartialEq, Deserialize)]
    struct Patch {
        #[serde(default, deserialize_with = "present")]
        icon: Option<Option<String>>,
    }

    // Мутации: пустое тело — отказ; отказ цитирует присланное; `null` — то же, что «не прислано» → красный.
    #[test]
    fn a_secret_body_is_never_quoted_and_may_be_empty() {
        for body in ["", " \n", "{}"] {
            assert!(secret::<Patch>(Ok(body.into())).is_ok_and(|p| p == Patch::default()), "{body:?}");
        }
        assert_eq!(secret::<Patch>(Ok(r#"{"icon":null}"#.into())).unwrap().icon, Some(None));
        let Fail(_, refusal) = secret::<Patch>(Ok(r#""s3cret""#.into())).unwrap_err();
        assert_eq!(refusal.code, "invalid_body");
        assert!(!refusal.message.contains("s3cret"), "{}", refusal.message);
    }
}
