//! HTTP/1.1 and WebSocket over the controller's unix socket, for one peer: the
//! shoes process this module started.
//!
//! One connection carries one request. Bodies and WebSocket messages are handed
//! out as readers and never collected, so memory does not follow their size.

use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use crate::config::Secret;
use crate::controller::ControllerError;

/// Longest status line with headers.
const MAX_HEAD: u64 = 16 * 1024;

/// Longest error body read for its message.
const MAX_ERROR_BODY: u64 = 4096;

/// The example key of RFC 6455 with its answer. The key lets a client notice a
/// cache or a server that does not speak WebSocket. A fixed one does the same
/// on a private socket and needs no SHA-1.
const WEBSOCKET_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const WEBSOCKET_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

pub(crate) struct Request<'a> {
    pub method: &'a str,
    /// Path and query, already encoded.
    pub target: &'a str,
    pub body: &'a str,
}

/// Sends a request and returns the reader of a successful answer's body.
///
/// `patience` limits the wait for each read and write: a hung shoes must not
/// hold the caller forever.
pub(crate) fn request(
    socket: &Path,
    secret: &Secret,
    request: &Request<'_>,
    patience: Duration,
) -> Result<io::Take<BufReader<UnixStream>>, ControllerError> {
    let mut extra = "Connection: close\r\n".to_owned();
    if !request.body.is_empty() {
        write!(
            extra,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            request.body.len()
        )
        .expect("writing to a String");
    }
    let (head, reader) = exchange(socket, secret, request, &extra, patience)?;
    if !(200..300).contains(&head.status) {
        return Err(refused(&head, reader));
    }
    let length = match (head.status, head.length) {
        (204, _) => 0,
        (_, Some(length)) => length,
        (_, None) => {
            return Err(ControllerError::Malformed(
                "the answer has no Content-Length".to_owned(),
            ));
        }
    };
    Ok(reader.take(length))
}

/// Opens a WebSocket. After the handshake a read waits as long as it takes.
pub(crate) fn websocket(
    socket: &Path,
    secret: &Secret,
    target: &str,
    patience: Duration,
) -> Result<BufReader<UnixStream>, ControllerError> {
    let request = Request {
        method: "GET",
        target,
        body: "",
    };
    let extra = format!(
        "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {WEBSOCKET_KEY}\r\n"
    );
    let (head, reader) = exchange(socket, secret, &request, &extra, patience)?;
    if head.status != 101 {
        return Err(refused(&head, reader));
    }
    if head.accept.as_deref() != Some(WEBSOCKET_ACCEPT) {
        return Err(ControllerError::Malformed(
            "the answer does not accept the WebSocket".to_owned(),
        ));
    }
    reader
        .get_ref()
        .set_read_timeout(None)
        .map_err(ControllerError::Lost)?;
    Ok(reader)
}

fn exchange(
    socket: &Path,
    secret: &Secret,
    request: &Request<'_>,
    extra: &str,
    patience: Duration,
) -> Result<(Head, BufReader<UnixStream>), ControllerError> {
    let mut stream = UnixStream::connect(socket).map_err(ControllerError::Connect)?;
    stream
        .set_read_timeout(Some(patience))
        .and_then(|()| stream.set_write_timeout(Some(patience)))
        .map_err(ControllerError::Lost)?;
    let text = format!(
        "{} {} HTTP/1.1\r\nHost: shoes\r\nAuthorization: Bearer {}\r\n{extra}\r\n{}",
        request.method,
        request.target,
        secret.expose(),
        request.body
    );
    stream
        .write_all(text.as_bytes())
        .map_err(ControllerError::Lost)?;
    let mut reader = BufReader::new(stream);
    let head = Head::read(&mut reader)?;
    Ok((head, reader))
}

fn refused(head: &Head, reader: BufReader<UnixStream>) -> ControllerError {
    if head.status == 507 {
        return ControllerError::TooLarge;
    }
    #[derive(serde::Deserialize)]
    struct Body {
        message: String,
    }
    let body = reader.take(head.length.unwrap_or(0).min(MAX_ERROR_BODY));
    // The status is the answer; the message only explains it.
    let message = serde_json::from_reader(body).map_or(String::new(), |body: Body| body.message);
    ControllerError::Refused {
        status: head.status,
        message,
    }
}

struct Head {
    status: u16,
    length: Option<u64>,
    accept: Option<String>,
}

impl Head {
    fn read(reader: &mut impl BufRead) -> Result<Self, ControllerError> {
        let mut limited = reader.take(MAX_HEAD);
        let mut line = Vec::new();
        let mut next = || {
            line.clear();
            limited
                .read_until(b'\n', &mut line)
                .map_err(ControllerError::Lost)?;
            if line.pop() != Some(b'\n') {
                return Err(ControllerError::Lost(io::ErrorKind::UnexpectedEof.into()));
            }
            Ok(String::from_utf8_lossy(&line).trim_end().to_owned())
        };
        let status_line = next()?;
        let status = status_line
            .strip_prefix("HTTP/1.1 ")
            .and_then(|rest| rest.get(..3)?.parse().ok())
            .ok_or_else(|| ControllerError::Malformed(format!("status line {status_line:?}")))?;
        let mut head = Self {
            status,
            length: None,
            accept: None,
        };
        loop {
            let line = next()?;
            let Some((name, value)) = line.split_once(':') else {
                return if line.is_empty() {
                    Ok(head)
                } else {
                    Err(ControllerError::Malformed(format!("header {line:?}")))
                };
            };
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                head.length = value.parse().ok();
            } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
                head.accept = Some(value.to_owned());
            }
        }
    }
}

/// One WebSocket message as a reader that ends where the message ends.
///
/// Nothing is ever sent back: shoes sends no pings, and leaving is closing the
/// socket.
pub(crate) struct Message<'a, R> {
    source: &'a mut R,
    /// Bytes left in the current frame.
    left: u64,
    /// The current frame is the last one of the message.
    last: bool,
}

impl<'a, R: Read> Message<'a, R> {
    /// Waits for the next message.
    pub(crate) fn next(source: &'a mut R) -> Result<Self, ControllerError> {
        let (left, last) = data_frame(source)?;
        Ok(Self { source, left, last })
    }
}

impl<R: Read> Read for Message<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.left == 0 {
            if self.last {
                return Ok(0);
            }
            (self.left, self.last) = data_frame(self.source).map_err(|error| match error {
                ControllerError::Lost(error) => error,
                other => io::Error::other(other),
            })?;
        }
        let read = self.source.take(self.left).read(out)?;
        if read == 0 && !out.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= read as u64;
        Ok(read)
    }
}

/// Reads frame headers up to the next data frame: its length and FIN flag.
fn data_frame(source: &mut impl Read) -> Result<(u64, bool), ControllerError> {
    loop {
        let mut first = [0; 1];
        // Between frames the end of the socket is an ordinary end.
        match source.read_exact(&mut first) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(ControllerError::Ended);
            }
            result => result.map_err(ControllerError::Lost)?,
        }
        let length = match bytes::<1>(source)?[0] {
            masked @ 128.. => {
                return Err(ControllerError::Malformed(format!(
                    "frame length byte {masked:#x}"
                )));
            }
            126 => u16::from_be_bytes(bytes(source)?).into(),
            127 => u64::from_be_bytes(bytes(source)?),
            short => short.into(),
        };
        match first[0] & 0x0f {
            0..=2 => return Ok((length, first[0] & 0x80 != 0)),
            8 if length >= 2 && u16::from_be_bytes(bytes(source)?) == 1009 => {
                return Err(ControllerError::TooLarge);
            }
            8 => return Err(ControllerError::Ended),
            9 | 10 => {
                io::copy(&mut source.take(length), &mut io::sink())
                    .map_err(ControllerError::Lost)?;
            }
            other => {
                return Err(ControllerError::Malformed(format!("frame opcode {other}")));
            }
        }
    }
}

fn bytes<const N: usize>(source: &mut impl Read) -> Result<[u8; N], ControllerError> {
    let mut out = [0; N];
    source.read_exact(&mut out).map_err(ControllerError::Lost)?;
    Ok(out)
}
