//! Место отказа в файле: ядро считает его внутри присланного куска (BEHAVIOR.md B4).

use awgm_proto::backup::{Place, Unread};
use awgm_proto::core::CoreError;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use axum::body::Bytes;

/// Отказ ядра на `part` — куске `file`. Строка и столбец — в файле; прочие отказы — как есть.
pub fn refusal(e: CoreError, file: &Bytes, part: &Bytes) -> Fail {
    let Fail(status, body) = e.into();
    let details = body.details.clone().filter(|_| body.is(Code::InvalidBody));
    match details.map(serde_json::from_value) {
        Some(Ok(e)) => unread(e, file, part),
        _ => Fail(status, body),
    }
}

/// `part` не читается; место в `e` — внутри неё.
pub fn unread(e: Unread, file: &Bytes, part: &Bytes) -> Fail {
    let start = part.as_ptr() as usize - file.as_ptr() as usize;
    Fail::common(Code::InvalidBody, Unread { at: shift(e.at, file, start), ..e }.to_string())
}

/// Место `at` в куске, который начинается с байта `start`, — местом в файле.
fn shift(at: Place, file: &[u8], start: usize) -> Place {
    let before = &file[..start];
    let lines = before.iter().filter(|b| **b == b'\n').count();
    // Столбец сдвинут только у первой строки куска.
    let indent = before.iter().rev().take_while(|b| **b != b'\n').count();
    Place { line: at.line + lines, column: at.column + if at.line == 1 { indent } else { 0 } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутация: сдвиг без учёта первой строки → красный.
    #[test]
    fn place_is_shifted() {
        let file = b"{\n  \"a\": 1,\n    {\"b\": 1,\n\"c\": 2}}";
        let start = 16;
        assert_eq!(&file[start..=start], b"{");
        for (at, want) in [((1, 7), (3, 11)), ((2, 4), (4, 4))] {
            let of = |(line, column)| Place { line, column };
            assert_eq!(shift(of(at), file, start), of(want));
        }
    }

    // Текст — тот же, каким отказывают в прочих полях файла. Мутации: текст ядра как есть; `details` остались; место
    // приписано отказу без него → красный.
    #[test]
    fn refusal_names_the_place_in_the_file() {
        let file = Bytes::from_static(b"{\n \"core\": {\"x\": 1}}");
        let part = file.slice(10..18);
        let api = |details| {
            let mut body = awgm_proto::error::ErrorBody::new(Code::InvalidBody, "текст ядра");
            body.details = details;
            CoreError::Api { status: 400, body }
        };
        let Fail(status, body) = refusal(api(Some(json!({"at": {"line": 1, "column": 4}, "field": "x"}))), &file, &part);
        assert_eq!((status.as_u16(), body.code.as_str(), body.details), (400, "invalid_body", None));
        assert_eq!(body.message, "копия не читается: строка 2, столбец 12, незнакомое поле «x»");
        assert_eq!(refusal(api(None), &file, &part).1.message, "текст ядра");
    }
}
