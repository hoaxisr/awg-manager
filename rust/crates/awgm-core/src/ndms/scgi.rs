//! Обход закрытого loopback на KeeneticOS 5.01.C.9 (5.1.9): ndm отвечает на любой запрос к
//! 127.0.0.1:79/rci кодом 403 `0x1867`, а тот же RCI открыт через SCGI-сокет, за которым
//! стоит nginx прошивки (стенд KN-1810, F807). Соединение на запрос — SCGI так и устроен.
//! Токен здесь не нужен: `AUTH_ALLOWED=1` пускает без него.

use std::io;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// Что вернул SCGI-сокет, пока не разобрано как RCI-ответ.
pub(in crate::ndms) struct Reply {
    pub status: u16,
    pub detail: Option<String>,
    pub body: Vec<u8>,
}

pub(in crate::ndms) enum Failure {
    /// Сокета нет или в него не подключиться — запрос не ушёл.
    Connect(io::Error),
    /// Запрос ушёл, ответа целиком нет: команда могла примениться (Р5).
    Lost,
    /// Ответ получен, но не разбирается как CGI.
    Bad(String),
}

/// Netstring заголовков + `,` + тело. Порядок заголовков — как в Go `scgi.go`: nginx
/// прошивки передаёт именно такой набор, а `CONTENT_LENGTH` по SCGI обязан идти первым.
pub(in crate::ndms) fn encode(method: &str, uri: &str, content_type: &str, user_agent: &str, body: &[u8]) -> Vec<u8> {
    let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
    let len = body.len().to_string();
    let mut h = Vec::new();
    for (k, v) in [
        ("CONTENT_LENGTH", len.as_str()),
        ("SCGI", "1"),
        ("REQUEST_METHOD", method),
        ("REQUEST_URI", uri),
        ("NORMALIZED_URI", path),
        ("QUERY_STRING", query),
        ("CONTENT_TYPE", content_type),
        ("SERVER_PROTOCOL", "HTTP/1.1"),
        ("REMOTE_ADDR", "127.0.0.1"),
        ("SERVER_ADDR", "127.0.0.1"),
        ("SERVER_PORT", "79"),
        ("HTTP_HOST", "127.0.0.1:79"),
        ("REMOTE_IDENT", user_agent),
        ("SCGI_AGENT", "http/rci"),
        ("AUTH_ALLOWED", "1"),
    ] {
        h.extend_from_slice(k.as_bytes());
        h.push(0);
        h.extend_from_slice(v.as_bytes());
        h.push(0);
    }
    let mut out = format!("{}:", h.len()).into_bytes();
    out.extend_from_slice(&h);
    out.push(b',');
    out.extend_from_slice(body);
    out
}

/// Голова ответа в CGI-форме: `Status: 200 OK`, дальше заголовки. Возвращает код,
/// `X-Detail` и `Content-Length`. Имена заголовков — без учёта регистра.
pub(in crate::ndms) fn parse_head(head: &[u8]) -> Result<(u16, Option<String>, Option<usize>), String> {
    let head = std::str::from_utf8(head).map_err(|e| format!("scgi: заголовки не UTF-8: {e}"))?;
    let (mut status, mut detail, mut len) = (None, None, None);
    for line in head.lines() {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "status" => {
                let code = value.split_whitespace().next().unwrap_or("");
                status = Some(code.parse().map_err(|_| format!("scgi: плохой Status {value:?}"))?);
            }
            "x-detail" => detail = Some(value.to_owned()),
            "content-length" => len = value.parse().ok(),
            _ => {}
        }
    }
    status.map(|s| (s, detail, len)).ok_or_else(|| "scgi: в ответе нет Status".to_owned())
}

/// Один запрос на новом соединении; сервер закрывает его после ответа. Срок задаёт вызывающий.
pub(in crate::ndms) async fn request(
    path: &Path,
    method: &str,
    uri: &str,
    content_type: &str,
    user_agent: &str,
    body: &[u8],
) -> Result<Reply, Failure> {
    let mut s = UnixStream::connect(path).await.map_err(Failure::Connect)?;
    // Запись упала — запрос мог дойти частично; как отправленный.
    s.write_all(&encode(method, uri, content_type, user_agent, body)).await.map_err(|_| Failure::Lost)?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.map_err(|_| Failure::Lost)?;
    if raw.is_empty() {
        return Err(Failure::Lost);
    }
    let (head, rest) = split_head(&raw).ok_or_else(|| Failure::Bad("scgi: нет конца заголовков".to_owned()))?;
    let (status, detail, len) = parse_head(head).map_err(Failure::Bad)?;
    let mut body = rest.to_vec();
    if let Some(n) = len {
        if body.len() < n {
            return Err(Failure::Lost);
        }
        body.truncate(n);
    }
    Ok(Reply { status, detail, body })
}

/// Голова и остаток: граница — пустая строка (CRLF или LF).
fn split_head(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    let find = |sep: &[u8]| raw.windows(sep.len()).position(|w| w == sep).map(|i| (i, sep.len()));
    let (i, n) = match (find(b"\r\n\r\n"), find(b"\n\n")) {
        (Some(a), Some(b)) => if a.0 <= b.0 { a } else { b },
        (a, b) => a.or(b)?,
    };
    Some((&raw[..i], &raw[i + n..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rci_scgi_request_encoding() {
        let mut h = String::new();
        for (k, v) in [
            ("CONTENT_LENGTH", "2"),
            ("SCGI", "1"),
            ("REQUEST_METHOD", "POST"),
            ("REQUEST_URI", "/rci/"),
            ("NORMALIZED_URI", "/rci/"),
            ("QUERY_STRING", ""),
            ("CONTENT_TYPE", "application/json"),
            ("SERVER_PROTOCOL", "HTTP/1.1"),
            ("REMOTE_ADDR", "127.0.0.1"),
            ("SERVER_ADDR", "127.0.0.1"),
            ("SERVER_PORT", "79"),
            ("HTTP_HOST", "127.0.0.1:79"),
            ("REMOTE_IDENT", "awgm-core/x"),
            ("SCGI_AGENT", "http/rci"),
            ("AUTH_ALLOWED", "1"),
        ] {
            h.push_str(&format!("{k}\0{v}\0"));
        }
        let want = format!("{}:{h},{{}}", h.len());
        let got = encode("POST", "/rci/", "application/json", "awgm-core/x", b"{}");
        assert_eq!(String::from_utf8(got).unwrap(), want);
    }

    #[test]
    fn rci_scgi_query_split_from_path() {
        let got = String::from_utf8(encode("GET", "/rci/a?b=1", "", "ua", b"")).unwrap();
        assert!(got.contains("REQUEST_URI\0/rci/a?b=1\0NORMALIZED_URI\0/rci/a\0QUERY_STRING\0b=1\0"), "{got:?}");
    }

    #[test]
    fn rci_scgi_status_line_parsed() {
        let head = b"Status: 403 Forbidden\r\nX-Detail: 0x1867, invalid query\r\nContent-Length: 12\r\nContent-Type: x";
        assert_eq!(parse_head(head), Ok((403, Some("0x1867, invalid query".into()), Some(12))));
        assert_eq!(parse_head(b"status: 200 OK\n"), Ok((200, None, None)));
        assert!(parse_head(b"Content-Length: 1\r\n").is_err());
        assert!(parse_head(b"Status: abc\r\n").is_err());
    }
}
