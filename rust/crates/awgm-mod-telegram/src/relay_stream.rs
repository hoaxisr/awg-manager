//! Потоковая пересылка ответа loopback-апстрима вниз по соединению.
//!
//! Тело не буферизуется целиком: заголовки и trailer-поля ограничены 64 KiB,
//! тело копируется через `fill_buf` блоками не больше 16 KiB.

use std::io::{self, BufRead, Write};

const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;
const MAX_TRAILER_BYTES: usize = 64 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 8 * 1024;
const MAX_BODY_WRITE_BYTES: usize = 16 * 1024;
const MAX_HEADER_FIELDS: usize = 1024;
const MAX_CONNECTION_TOKENS: usize = 1024;

struct HeadMeta {
    status: u16,
    content_length: Option<u64>,
    chunked: bool,
    connection_tokens: Vec<String>,
}

enum BodyMode {
    None,
    Fixed(u64),
    Chunked,
    RawClose,
}

/// Пересылает один HTTP-ответ апстрима в `out`.
///
/// `Ok(true)` означает, что нижестоящее соединение нужно закрыть; `Ok(false)`
/// разрешает keep-alive. Ошибки до отправки заголовков превращаются в
/// локальный 502 с `Connection: close`; ошибки после отправки заголовков
/// возвращаются как `Err` без дописывания ответа.
pub(super) fn forward<R: BufRead, W: Write>(
    reader: &mut R,
    out: &mut W,
    method: &str,
    close: bool,
    http10: bool,
) -> io::Result<bool> {
    let mut header_buf = Vec::new();
    let mut used_header_bytes = 0usize;
    let head = loop {
        let limit = MAX_RESPONSE_HEADER_BYTES.saturating_sub(used_header_bytes);
        let Ok(head) = read_head(reader, &mut header_buf, limit) else {
            send_bad_gateway(out, method)?;
            return Ok(true);
        };
        used_header_bytes += header_buf.len();
        match head.status {
            101 => {
                send_bad_gateway(out, method)?;
                return Ok(true);
            }
            100..=199 => continue,
            _ => break head,
        }
    };

    let body_allowed =
        !(method.eq_ignore_ascii_case("HEAD") || head.status == 204 || head.status == 304);
    let mode = if !body_allowed {
        BodyMode::None
    } else if head.chunked {
        if http10 {
            BodyMode::RawClose
        } else {
            BodyMode::Chunked
        }
    } else if let Some(length) = head.content_length {
        BodyMode::Fixed(length)
    } else if http10 {
        BodyMode::RawClose
    } else {
        BodyMode::Chunked
    };

    if let BodyMode::Fixed(length) = mode
        && length > super::MAX_HTTP_RESPONSE_BODY as u64
    {
        send_bad_gateway(out, method)?;
        return Ok(true);
    }

    let must_close = close || matches!(mode, BodyMode::RawClose);
    let emitted_length = match mode {
        BodyMode::Fixed(length) => Some(length),
        BodyMode::None
            if method.eq_ignore_ascii_case("HEAD") && head.status != 204 && head.status != 304 =>
        {
            head.content_length
        }
        _ => None,
    };
    let emitted_chunked = matches!(mode, BodyMode::Chunked);
    write_downstream_head(
        out,
        &head,
        &header_buf,
        emitted_length,
        emitted_chunked,
        must_close,
        http10,
    )?;

    match mode {
        BodyMode::None => Ok(must_close),
        BodyMode::Fixed(length) => {
            let mut total = 0u64;
            copy_body(reader, out, Some(length), false, &mut total)?;
            Ok(must_close)
        }
        BodyMode::Chunked => {
            if head.chunked {
                stream_chunked(reader, out, &mut header_buf, true)?;
            } else {
                let mut total = 0u64;
                copy_body(reader, out, None, true, &mut total)?;
                write_chunk_size(out, 0)?;
                out.write_all(b"\r\n")?;
                out.flush()?;
            }
            Ok(must_close)
        }
        BodyMode::RawClose => {
            if head.chunked {
                stream_chunked(reader, out, &mut header_buf, false)?;
            } else {
                let mut total = 0u64;
                copy_body(reader, out, None, false, &mut total)?;
            }
            Ok(true)
        }
    }
}

fn read_head<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>, limit: usize) -> io::Result<HeadMeta> {
    buf.clear();
    read_line_crlf(reader, buf, limit)?;
    let (status_line, _) = next_line(buf, 0)?;
    let (status, version_http10) = parse_status_line(status_line)?;

    let mut content_length: Option<u64> = None;
    let mut has_transfer_encoding = false;
    let mut transfer_codings = 0usize;
    let mut transfer_chunked = true;
    let mut header_fields = 0usize;
    let mut connection_tokens = Vec::new();
    loop {
        let start = buf.len();
        read_line_crlf(reader, buf, limit)?;
        let line = &buf[start..buf.len() - 2];
        if line.is_empty() {
            break;
        }
        header_fields += 1;
        if header_fields > MAX_HEADER_FIELDS {
            return Err(invalid_data());
        }
        let (name, value) = split_header_line(line)?;
        if name.eq_ignore_ascii_case(b"Content-Length") {
            let text = std::str::from_utf8(value).map_err(|_| invalid_data())?;
            let parsed = super::parse_content_length(text).ok_or_else(invalid_data)?;
            if let Some(previous) = content_length
                && previous != parsed
            {
                return Err(invalid_data());
            }
            content_length = Some(parsed);
        } else if name.eq_ignore_ascii_case(b"Transfer-Encoding") {
            has_transfer_encoding = true;
            for part in value.split(|&byte| byte == b',') {
                let token = trim_ows(part);
                if token.is_empty() || !token.iter().all(|&byte| super::is_token_byte(byte)) {
                    return Err(invalid_data());
                }
                transfer_codings += 1;
                if !token.eq_ignore_ascii_case(b"chunked") {
                    transfer_chunked = false;
                }
            }
        } else if name.eq_ignore_ascii_case(b"Connection") {
            for part in value.split(|&byte| byte == b',') {
                let token = trim_ows(part);
                if token.is_empty() {
                    continue;
                }
                if !token.iter().all(|&byte| super::is_token_byte(byte)) {
                    return Err(invalid_data());
                }
                if connection_tokens.len() >= MAX_CONNECTION_TOKENS {
                    return Err(invalid_data());
                }
                let token = std::str::from_utf8(token).map_err(|_| invalid_data())?;
                connection_tokens.push(token.to_owned());
            }
        }
    }
    if has_transfer_encoding
        && (version_http10
            || content_length.is_some()
            || transfer_codings != 1
            || !transfer_chunked)
    {
        return Err(invalid_data());
    }
    Ok(HeadMeta {
        status,
        content_length,
        chunked: has_transfer_encoding,
        connection_tokens,
    })
}

fn parse_status_line(line: &[u8]) -> io::Result<(u16, bool)> {
    if line
        .iter()
        .any(|&byte| (byte < 0x20 && byte != b'\t') || byte == 0x7f)
    {
        return Err(invalid_data());
    }
    let mut parts = line
        .split(|&byte| byte == b' ' || byte == b'\t')
        .filter(|part| !part.is_empty());
    let version = parts.next().ok_or_else(invalid_data)?;
    let version_http10 = if version == b"HTTP/1.1" {
        false
    } else if version == b"HTTP/1.0" {
        true
    } else {
        return Err(invalid_data());
    };
    let code = parts.next().ok_or_else(invalid_data)?;
    if code.len() != 3 || !code.iter().all(u8::is_ascii_digit) {
        return Err(invalid_data());
    }
    let status = u16::from(code[0] - b'0') * 100
        + u16::from(code[1] - b'0') * 10
        + u16::from(code[2] - b'0');
    if !(100..=999).contains(&status) {
        return Err(invalid_data());
    }
    Ok((status, version_http10))
}

fn split_header_line(line: &[u8]) -> io::Result<(&[u8], &[u8])> {
    if line.is_empty() || matches!(line[0], b' ' | b'\t') {
        return Err(invalid_data());
    }
    let Some(colon) = line.iter().position(|&byte| byte == b':') else {
        return Err(invalid_data());
    };
    let name = &line[..colon];
    if name.is_empty() || !name.iter().all(|&byte| super::is_token_byte(byte)) {
        return Err(invalid_data());
    }
    let value = &line[colon + 1..];
    if !value.iter().all(|&byte| super::is_header_value_byte(byte)) {
        return Err(invalid_data());
    }
    Ok((name, trim_ows(value)))
}

fn trim_ows(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < bytes.len() && matches!(bytes[start], b' ' | b'\t') {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    &bytes[start..end]
}

fn next_line(bytes: &[u8], start: usize) -> io::Result<(&[u8], usize)> {
    let rest = bytes.get(start..).ok_or_else(invalid_data)?;
    let end = rest
        .windows(2)
        .position(|pair| pair == b"\r\n")
        .ok_or_else(invalid_data)?;
    Ok((&rest[..end], start + end + 2))
}

fn read_line_crlf<R: BufRead>(reader: &mut R, out: &mut Vec<u8>, limit: usize) -> io::Result<()> {
    enum Step {
        Append(usize),
        BoundaryCr,
        FinishLf,
        FinishCrLf,
    }
    let mut expects_lf = false;
    loop {
        let step = {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                return Err(unexpected_eof());
            }
            if expects_lf {
                if available[0] != b'\n' {
                    return Err(invalid_data());
                }
                if out.len().saturating_add(1) > limit {
                    return Err(invalid_data());
                }
                out.push(b'\n');
                Step::FinishLf
            } else if available[0] == b'\r' {
                if available.len() == 1 {
                    if out.len().saturating_add(1) > limit {
                        return Err(invalid_data());
                    }
                    out.push(b'\r');
                    Step::BoundaryCr
                } else if available[1] == b'\n' {
                    if out.len().saturating_add(2) > limit {
                        return Err(invalid_data());
                    }
                    out.extend_from_slice(b"\r\n");
                    Step::FinishCrLf
                } else {
                    return Err(invalid_data());
                }
            } else if available[0] == b'\n' {
                return Err(invalid_data());
            } else {
                let take = available
                    .iter()
                    .position(|&byte| byte == b'\r' || byte == b'\n')
                    .unwrap_or(available.len());
                if out.len().saturating_add(take) > limit {
                    return Err(invalid_data());
                }
                out.extend_from_slice(&available[..take]);
                Step::Append(take)
            }
        };
        match step {
            Step::Append(take) => reader.consume(take),
            Step::BoundaryCr => {
                reader.consume(1);
                expects_lf = true;
            }
            Step::FinishLf => {
                reader.consume(1);
                return Ok(());
            }
            Step::FinishCrLf => {
                reader.consume(2);
                return Ok(());
            }
        }
    }
}

fn write_downstream_head<W: Write>(
    out: &mut W,
    meta: &HeadMeta,
    head: &[u8],
    content_length: Option<u64>,
    chunked: bool,
    must_close: bool,
    http10: bool,
) -> io::Result<()> {
    write!(out, "HTTP/1.1 {} {}\r\n", meta.status, reason(meta.status))?;
    let (_, mut pos) = next_line(head, 0)?;
    loop {
        let (line, next) = next_line(head, pos)?;
        pos = next;
        if line.is_empty() {
            break;
        }
        let (name, value) = split_header_line(line)?;
        let name_text = std::str::from_utf8(name).map_err(|_| invalid_data())?;
        if super::is_hop_header(name_text)
            || name.eq_ignore_ascii_case(b"Content-Length")
            || super::header_listed_in_connection(name_text, &meta.connection_tokens)
        {
            continue;
        }
        out.write_all(name)?;
        out.write_all(b": ")?;
        out.write_all(value)?;
        out.write_all(b"\r\n")?;
    }
    if let Some(length) = content_length {
        write!(out, "Content-Length: {length}\r\n")?;
    }
    if chunked {
        out.write_all(b"Transfer-Encoding: chunked\r\n")?;
    }
    if must_close {
        out.write_all(b"Connection: close\r\n")?;
    } else if http10 {
        out.write_all(b"Connection: keep-alive\r\n")?;
    }
    out.write_all(b"\r\n")?;
    out.flush()
}

fn copy_body<R: BufRead, W: Write>(
    reader: &mut R,
    out: &mut W,
    mut remaining: Option<u64>,
    chunked: bool,
    total: &mut u64,
) -> io::Result<()> {
    let max_body = super::MAX_HTTP_RESPONSE_BODY as u64;
    loop {
        if remaining == Some(0) {
            return Ok(());
        }
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if remaining.is_none() {
                return Ok(());
            }
            return Err(unexpected_eof());
        }
        let mut take = available.len().min(MAX_BODY_WRITE_BYTES);
        if let Some(rem) = remaining
            && rem < take as u64
        {
            take = rem as usize;
        }
        if *total + take as u64 > max_body {
            return Err(body_too_large());
        }
        if chunked {
            write_chunk_size(out, take as u64)?;
        }
        out.write_all(&available[..take])?;
        if chunked {
            out.write_all(b"\r\n")?;
        }
        out.flush()?;
        reader.consume(take);
        *total += take as u64;
        if let Some(rem) = remaining {
            remaining = Some(rem - take as u64);
        }
    }
}

fn stream_chunked<R: BufRead, W: Write>(
    reader: &mut R,
    out: &mut W,
    line_buf: &mut Vec<u8>,
    rechunk: bool,
) -> io::Result<()> {
    let mut total = 0u64;
    let max_body = super::MAX_HTTP_RESPONSE_BODY as u64;
    loop {
        line_buf.clear();
        read_line_crlf(reader, line_buf, MAX_CHUNK_LINE_BYTES + 2)?;
        let size = parse_chunk_line(&line_buf[..line_buf.len() - 2])?;
        if size == 0 {
            read_trailers(reader, line_buf)?;
            if rechunk {
                write_chunk_size(out, 0)?;
                out.write_all(b"\r\n")?;
                out.flush()?;
            }
            return Ok(());
        }
        if size > max_body - total {
            return Err(body_too_large());
        }
        if rechunk {
            write_chunk_size(out, size)?;
        }
        copy_body(reader, out, Some(size), false, &mut total)?;
        read_crlf_exact(reader)?;
        if rechunk {
            out.write_all(b"\r\n")?;
            out.flush()?;
        }
    }
}

fn parse_chunk_line(line: &[u8]) -> io::Result<u64> {
    if line.is_empty()
        || line
            .iter()
            .any(|&byte| (byte < 0x20 && byte != b'\t') || byte == 0x7f)
    {
        return Err(invalid_data());
    }
    let (size_part, extension) = match line.iter().position(|&byte| byte == b';') {
        Some(index) => (&line[..index], Some(&line[index + 1..])),
        None => (line, None),
    };
    let size_part = trim_ows(size_part);
    if size_part.is_empty() {
        return Err(invalid_data());
    }
    if let Some(extension) = extension
        && !extension.iter().any(|&byte| byte != b' ' && byte != b'\t')
    {
        return Err(invalid_data());
    }
    let mut value = 0u64;
    for &byte in size_part {
        let digit = match byte {
            b'0'..=b'9' => u64::from(byte - b'0'),
            b'a'..=b'f' => u64::from(byte - b'a' + 10),
            b'A'..=b'F' => u64::from(byte - b'A' + 10),
            _ => return Err(invalid_data()),
        };
        value = value
            .checked_mul(16)
            .and_then(|current| current.checked_add(digit))
            .ok_or_else(invalid_data)?;
    }
    Ok(value)
}

fn read_crlf_exact<R: BufRead>(reader: &mut R) -> io::Result<()> {
    for expected in *b"\r\n" {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Err(unexpected_eof());
        }
        if available[0] != expected {
            return Err(invalid_data());
        }
        reader.consume(1);
    }
    Ok(())
}

fn read_trailers<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>) -> io::Result<()> {
    buf.clear();
    let mut trailer_fields = 0usize;
    loop {
        let start = buf.len();
        read_line_crlf(reader, buf, MAX_TRAILER_BYTES)?;
        let line = &buf[start..buf.len() - 2];
        if line.is_empty() {
            return Ok(());
        }
        trailer_fields += 1;
        if trailer_fields > MAX_HEADER_FIELDS {
            return Err(invalid_data());
        }
        let (name, _) = split_header_line(line)?;
        let name_text = std::str::from_utf8(name).map_err(|_| invalid_data())?;
        if super::is_hop_header(name_text)
            || name.eq_ignore_ascii_case(b"Content-Length")
            || name.eq_ignore_ascii_case(b"Host")
        {
            return Err(invalid_data());
        }
    }
}

fn write_chunk_size<W: Write>(out: &mut W, size: u64) -> io::Result<()> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buf = [0u8; 18];
    let mut pos = buf.len();
    buf[pos - 2] = b'\r';
    buf[pos - 1] = b'\n';
    pos -= 2;
    if size == 0 {
        pos -= 1;
        buf[pos] = b'0';
    } else {
        let mut value = size;
        while value > 0 {
            pos -= 1;
            buf[pos] = HEX[(value & 0x0f) as usize];
            value >>= 4;
        }
    }
    out.write_all(&buf[pos..])
}

fn send_bad_gateway<W: Write>(out: &mut W, method: &str) -> io::Result<()> {
    let body = b"Bad Gateway\n";
    out.write_all(b"HTTP/1.1 502 Bad Gateway\r\n")?;
    out.write_all(b"Content-Type: text/plain; charset=utf-8\r\n")?;
    out.write_all(b"X-Content-Type-Options: nosniff\r\n")?;
    write!(out, "Content-Length: {}\r\n", body.len())?;
    out.write_all(b"Connection: close\r\n\r\n")?;
    if !method.eq_ignore_ascii_case("HEAD") {
        out.write_all(body)?;
    }
    out.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        102 => "Processing",
        103 => "Early Hints",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        208 => "Already Reported",
        226 => "IM Used",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        _ => "Status",
    }
}

fn invalid_data() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid upstream HTTP response")
}

fn unexpected_eof() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "upstream closed before response complete",
    )
}

fn body_too_large() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "upstream response body too large",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, BufRead, Read};

    fn run(input: &[u8], method: &str, close: bool, http10: bool) -> (io::Result<bool>, Vec<u8>) {
        let mut reader = io::Cursor::new(input);
        let mut out = Vec::new();
        let result = forward(&mut reader, &mut out, method, close, http10);
        (result, out)
    }

    fn assert_bad_gateway(input: &[u8]) {
        let (result, output) = run(input, "GET", false, false);
        assert!(matches!(result, Ok(true)));
        let text = String::from_utf8_lossy(&output);
        assert!(text.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{text:?}");
        assert!(text.contains("Connection: close\r\n"), "{text:?}");
        assert!(text.ends_with("\r\n\r\nBad Gateway\n"), "{text:?}");
    }

    fn split_head_body(output: &[u8]) -> (String, &[u8]) {
        let marker = b"\r\n\r\n";
        let index = output
            .windows(4)
            .position(|window| window == marker)
            .expect("response head terminator");
        (
            String::from_utf8_lossy(&output[..index + 2]).into_owned(),
            &output[index + 4..],
        )
    }

    #[test]
    fn fixed_length_streams_and_keeps_alive() {
        let input = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\nConnection: keep-alive\r\n\r\nhello";
        let (result, output) = run(input, "GET", false, false);
        assert!(matches!(result, Ok(false)));
        let (head, body) = split_head_body(&output);
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(head.contains("Content-Length: 5\r\n"));
        assert!(head.contains("Content-Type: text/plain\r\n"));
        assert!(!head.contains("Connection: keep-alive"));
        assert_eq!(body, &b"hello"[..]);
    }

    #[test]
    fn close_flag_forces_connection_close() {
        let input = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        let (result, output) = run(input, "GET", true, false);
        assert!(matches!(result, Ok(true)));
        let (head, body) = split_head_body(&output);
        assert!(head.contains("Connection: close\r\n"));
        assert_eq!(body, &b"ok"[..]);
    }

    #[test]
    fn connection_listed_headers_are_removed() {
        let input = b"HTTP/1.1 200 OK\r\nConnection: keep-alive, X-Private\r\nX-Private: secret\r\nX-Keep: yes\r\nContent-Length: 0\r\n\r\n";
        let (result, output) = run(input, "GET", false, false);
        assert!(matches!(result, Ok(false)));
        let text = String::from_utf8_lossy(&output);
        assert!(!text.contains("X-Private"));
        assert!(text.contains("X-Keep: yes\r\n"));
    }

    #[test]
    fn http10_fixed_keep_alive_is_explicit() {
        let input = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        let (result, output) = run(input, "GET", false, true);
        assert!(matches!(result, Ok(false)));
        let (head, body) = split_head_body(&output);
        assert!(head.contains("Connection: keep-alive\r\n"));
        assert_eq!(body, &b"ok"[..]);
    }

    #[test]
    fn http10_chunked_becomes_close_delimited_body() {
        let input = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        let (result, output) = run(input, "GET", false, true);
        assert!(matches!(result, Ok(true)));
        let (head, body) = split_head_body(&output);
        assert!(head.contains("Connection: close\r\n"));
        assert!(!head.contains("Transfer-Encoding"));
        assert_eq!(body, &b"hello"[..]);
    }

    #[test]
    fn chunked_is_decoded_rechunked_and_trailers_dropped() {
        let input = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive, X-Secret\r\nTrailer: X-Sum\r\n\r\n5;foo=bar\r\nhello\r\n3\r\nabc\r\n0\r\nX-Sum: 8\r\nX-Secret: hidden\r\n\r\n";
        let (result, output) = run(input, "GET", false, false);
        assert!(matches!(result, Ok(false)));
        let (head, body) = split_head_body(&output);
        assert!(head.contains("Transfer-Encoding: chunked\r\n"));
        assert!(!head.contains("Trailer:"));
        assert_eq!(body, &b"5\r\nhello\r\n3\r\nabc\r\n0\r\n\r\n"[..]);
        let body_text = String::from_utf8_lossy(body);
        assert!(!body_text.contains("X-Sum"));
        assert!(!body_text.contains("X-Secret"));
        assert!(!body_text.contains("foo=bar"));
    }

    #[test]
    fn eof_delimited_is_rechunked_for_http11() {
        let input = b"HTTP/1.0 200 OK\r\n\r\nabc";
        let (result, output) = run(input, "GET", false, false);
        assert!(matches!(result, Ok(false)));
        let (head, body) = split_head_body(&output);
        assert!(head.contains("Transfer-Encoding: chunked\r\n"));
        assert_eq!(body, &b"3\r\nabc\r\n0\r\n\r\n"[..]);
    }

    #[test]
    fn eof_delimited_is_raw_and_closing_for_http10() {
        let input = b"HTTP/1.0 200 OK\r\n\r\nabc";
        let (result, output) = run(input, "GET", false, true);
        assert!(matches!(result, Ok(true)));
        let (head, body) = split_head_body(&output);
        assert!(head.contains("Connection: close\r\n"));
        assert!(!head.contains("Transfer-Encoding"));
        assert_eq!(body, &b"abc"[..]);
    }

    #[test]
    fn head_204_and_304_do_not_read_a_body() {
        let (result, output) = run(
            b"HTTP/1.1 200 OK\r\nContent-Length: 123\r\n\r\n",
            "HEAD",
            false,
            false,
        );
        assert!(matches!(result, Ok(false)));
        let (head, body) = split_head_body(&output);
        assert!(head.contains("Content-Length: 123\r\n"));
        assert!(body.is_empty());

        let (result, output) = run(
            b"HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\n",
            "GET",
            false,
            false,
        );
        assert!(matches!(result, Ok(false)));
        let (head, body) = split_head_body(&output);
        assert!(!head.contains("Content-Length"));
        assert!(body.is_empty());

        let (result, output) = run(
            b"HTTP/1.1 304 Not Modified\r\nContent-Length: 5\r\nETag: \"x\"\r\n\r\n",
            "GET",
            false,
            false,
        );
        assert!(matches!(result, Ok(false)));
        let (head, body) = split_head_body(&output);
        assert!(!head.contains("Content-Length"));
        assert!(head.contains("ETag: \"x\"\r\n"));
        assert!(body.is_empty());
    }

    #[test]
    fn informational_responses_are_consumed() {
        let input = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: <x>\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        let (result, output) = run(input, "GET", false, false);
        assert!(matches!(result, Ok(false)));
        let text = String::from_utf8_lossy(&output);
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(!text.contains("100 Continue"));
        assert!(!text.contains("103 Early Hints"));
        assert!(!text.contains("Link:"));
        assert!(text.ends_with("\r\n\r\nok"));
    }

    #[test]
    fn reject_101_and_ambiguous_or_malformed_heads() {
        assert_bad_gateway(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n");
        assert_bad_gateway(b"HTTP/2 200 OK\r\nContent-Length: 0\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.1 2xx OK\r\nContent-Length: 0\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.1 200 OK\nContent-Length: 0\n\n");
        assert_bad_gateway(b"HTTP/1.1 200 OK\r\nNoColon\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.1 200 OK\r\n Folded: yes\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.1 200 OK\r\nBad Name: yes\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.1 200 OK\r\nX-Test: a\rb\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n");
        assert_bad_gateway(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        assert_bad_gateway(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, chunked\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        assert_bad_gateway(b"HTTP/1.1 200 OK\r\nContent-Length: 67108865\r\n\r\n");
    }

    #[test]
    fn malformed_chunked_fails_after_headers_without_appending_error() {
        let cases: &[&[u8]] = &[
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhelloXX",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nBadTrailer\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nContent-Length: 1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n",
        ];
        for &input in cases {
            let (result, output) = run(input, "GET", false, false);
            assert!(result.is_err(), "input {input:?}");
            let text = String::from_utf8_lossy(&output);
            assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text:?}");
            assert!(!text.contains("502"), "{text:?}");
        }
    }

    #[test]
    fn fixed_length_early_eof_fails_after_headers() {
        let input = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhi";
        let (result, output) = run(input, "GET", false, false);
        assert!(result.is_err());
        let text = String::from_utf8_lossy(&output);
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(text.ends_with("\r\n\r\nhi"));
        assert!(!text.contains("502"));
    }

    #[test]
    fn header_and_chunk_line_limits_are_enforced() {
        let filler = "a".repeat(64 * 1024);
        let input = format!("HTTP/1.1 200 OK\r\nX-Fill: {filler}\r\nContent-Length: 0\r\n\r\n");
        assert_bad_gateway(input.as_bytes());

        let filler = "a".repeat(64 * 1024);
        let input = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nX-Fill: {filler}\r\n\r\n"
        );
        let (result, output) = run(input.as_bytes(), "GET", false, false);
        assert!(result.is_err());
        assert!(String::from_utf8_lossy(&output).starts_with("HTTP/1.1 200 OK\r\n"));

        let filler = "1".repeat(MAX_CHUNK_LINE_BYTES + 1);
        let input = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{filler}\r\n");
        let (result, output) = run(input.as_bytes(), "GET", false, false);
        assert!(result.is_err());
        assert!(String::from_utf8_lossy(&output).starts_with("HTTP/1.1 200 OK\r\n"));
    }

    #[test]
    fn header_field_and_connection_token_caps_are_enforced() {
        let mut input = String::from("HTTP/1.1 200 OK\r\n");
        for index in 0..MAX_HEADER_FIELDS {
            input.push_str(&format!("X-F{index}: v\r\n"));
        }
        input.push_str("Content-Length: 0\r\n\r\n");
        assert_bad_gateway(input.as_bytes());

        let mut tokens = String::from("Connection: ");
        for index in 0..=MAX_CONNECTION_TOKENS {
            if index > 0 {
                tokens.push_str(", ");
            }
            tokens.push_str(&format!("T{index}"));
        }
        tokens.push_str("\r\n");
        let input = format!("HTTP/1.1 200 OK\r\n{tokens}Content-Length: 0\r\n\r\n");
        assert_bad_gateway(input.as_bytes());
    }

    #[test]
    fn unknown_length_body_cap_is_cumulative() {
        let mut reader = io::BufReader::new(io::repeat(0u8));
        let mut out = io::sink();
        let mut total = 0u64;
        let result = copy_body(&mut reader, &mut out, None, false, &mut total);
        assert!(result.is_err());
        assert_eq!(total, super::super::MAX_HTTP_RESPONSE_BODY as u64);
    }

    struct StallReader {
        data: &'static [u8],
        pos: usize,
    }

    impl Read for StallReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let available = self.fill_buf()?;
            let count = available.len().min(buf.len());
            buf[..count].copy_from_slice(&available[..count]);
            self.consume(count);
            Ok(count)
        }
    }

    impl BufRead for StallReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            if self.pos >= self.data.len() {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "stalled"));
            }
            Ok(&self.data[self.pos..])
        }

        fn consume(&mut self, amount: usize) {
            self.pos += amount;
        }
    }

    #[test]
    fn first_body_bytes_are_written_before_more_input_arrives() {
        let data: &'static [u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc";
        let mut reader = StallReader { data, pos: 0 };
        let mut out = Vec::new();
        let result = forward(&mut reader, &mut out, "GET", false, false);
        assert!(result.is_err());
        let text = String::from_utf8_lossy(&out);
        assert!(text.ends_with("\r\n\r\nabc"), "{text:?}");
        assert!(!text.contains("502"));
    }
}
