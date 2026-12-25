use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::config::{TproxyLimits, TproxyTimeouts, ValidatedTproxyConfig};
use crate::relay_http::Server;

const HOST: &str = "proxy.example.com";
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const FIRST_DATA_TIMEOUT: Duration = Duration::from_secs(2);

fn test_config(public_upstream: String) -> ValidatedTproxyConfig {
    let timeouts = TproxyTimeouts {
        read_header: "1s".to_owned(),
        idle: "1s".to_owned(),
        ..TproxyTimeouts::default()
    };
    ValidatedTproxyConfig {
        public_hostname: HOST.to_owned(),
        base_path: String::new(),
        listen: "127.0.0.1:8080".to_owned(),
        admin_listen: "127.0.0.1:8081".to_owned(),
        public_dir: String::new(),
        public_upstream,
        public_fallback: "builtin".to_owned(),
        static_routes: "exact".to_owned(),
        token_key_file: "token.key".to_owned(),
        profiles_file: "profiles.json".to_owned(),
        enable_pprof: false,
        limits: TproxyLimits::default(),
        timeouts,
    }
}

fn test_server(public_upstream: String) -> Arc<Server> {
    let cfg = test_config(public_upstream);
    let raw = br#"{"profiles":[{"name":"default","secret":"000102030405060708090a0b0c0d0e0f","backend":"127.0.0.1:1","carrier_mode":"https"}]}"#;
    let profiles = crate::relay_token::profiles(&cfg, raw).expect("test profiles");
    Server::new(cfg, profiles, [7u8; 32]).expect("test server")
}

fn backend_listener() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind backend");
    let address = listener.local_addr().expect("backend address");
    (listener, address)
}

fn configure_stream(stream: &TcpStream) {
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .expect("write timeout");
}

fn accept_backend(listener: &TcpListener) -> TcpStream {
    let (stream, _) = listener.accept().expect("accept backend");
    configure_stream(&stream);
    stream
}

fn connect(addr: SocketAddr, timeout: Duration) -> TcpStream {
    let stream = TcpStream::connect_timeout(&addr, timeout).expect("connect relay");
    stream
        .set_read_timeout(Some(timeout))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(timeout))
        .expect("write timeout");
    stream
}

fn spawn_relay(server: Arc<Server>, connections: usize) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind relay");
    let address = listener.local_addr().expect("relay address");
    let handle = thread::spawn(move || {
        for _ in 0..connections {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let _ = server.serve(stream, false);
        }
    });
    (address, handle)
}

struct BackendStopper {
    address: SocketAddr,
    armed: bool,
}

impl BackendStopper {
    fn new(address: SocketAddr) -> Self {
        Self {
            address,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for BackendStopper {
    fn drop(&mut self) {
        if self.armed {
            let _ = TcpStream::connect_timeout(&self.address, Duration::from_millis(200));
        }
    }
}

struct Gate {
    sender: Option<Sender<()>>,
}

impl Gate {
    fn new() -> (Self, Receiver<()>) {
        let (sender, receiver) = mpsc::channel();
        (
            Self {
                sender: Some(sender),
            },
            receiver,
        )
    }

    fn release(mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(());
        }
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(());
        }
    }
}

fn read_request_head(reader: &mut impl BufRead) -> io::Result<String> {
    let mut head = String::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Err(io::Error::new(ErrorKind::UnexpectedEof, "request head eof"));
        }
        head.push_str(&line);
        if head.len() > 64 * 1024 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "request head too large",
            ));
        }
        if line == "\r\n" || line == "\n" {
            return Ok(head);
        }
    }
}

fn take_request(stream: TcpStream) -> Result<(String, TcpStream), String> {
    let mut reader = BufReader::new(stream);
    let head =
        read_request_head(&mut reader).map_err(|error| format!("upstream request: {error}"))?;
    Ok((head, reader.into_inner()))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_until_marker(stream: &mut TcpStream, marker: &[u8]) -> Vec<u8> {
    let mut received = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        if find_subslice(&received, marker).is_some() {
            return received;
        }
        match stream.read(&mut buffer) {
            Ok(0) => panic!(
                "connection closed before marker {:?}: {:?}",
                String::from_utf8_lossy(marker),
                String::from_utf8_lossy(&received)
            ),
            Ok(read) => {
                received.extend_from_slice(&buffer[..read]);
                assert!(
                    received.len() <= 64 * 1024,
                    "response head too large before first data"
                );
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => panic!(
                "first data did not arrive before backend finished: {error}; received {:?}",
                String::from_utf8_lossy(&received)
            ),
        }
    }
}

fn read_to_end_bounded(stream: &mut TcpStream, limit: usize) -> Vec<u8> {
    let mut received = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return received,
            Ok(read) => {
                received.extend_from_slice(&buffer[..read]);
                assert!(received.len() <= limit, "response too large");
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => panic!("connection not closed after failure: {error}"),
        }
    }
}

struct ParsedResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn is_chunked_response(headers: &[(String, String)]) -> bool {
    header_value(headers, "Transfer-Encoding").is_some_and(|value| {
        value
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
    })
}

fn decode_chunked(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let line_end = find_subslice(raw, b"\r\n").expect("chunk size line");
        let line = std::str::from_utf8(&raw[..line_end]).expect("utf8 chunk size");
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).expect("chunk size");
        raw = &raw[line_end + 2..];
        if size == 0 {
            loop {
                let trailer_end = find_subslice(raw, b"\r\n").expect("trailer line");
                raw = &raw[trailer_end + 2..];
                if trailer_end == 0 {
                    break;
                }
            }
            assert!(raw.is_empty(), "trailing bytes after chunked body");
            return out;
        }
        assert!(raw.len() >= size + 2, "truncated chunk");
        out.extend_from_slice(&raw[..size]);
        assert_eq!(&raw[size..size + 2], b"\r\n", "chunk terminator");
        raw = &raw[size + 2..];
    }
}

fn parse_raw_response(raw: &[u8]) -> ParsedResponse {
    let head_end = find_subslice(raw, b"\r\n\r\n").expect("response head terminator");
    let head = std::str::from_utf8(&raw[..head_end]).expect("utf8 response head");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("invalid status line: {status_line:?}"));
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').expect("response header");
        headers.push((
            name.trim().to_owned(),
            value
                .trim_matches(|character| character == ' ' || character == '\t')
                .to_owned(),
        ));
    }
    let body_raw = &raw[head_end + 4..];
    let body = if is_chunked_response(&headers) {
        decode_chunked(body_raw)
    } else if let Some(length) = header_value(&headers, "Content-Length") {
        let length: usize = length.trim().parse().expect("content length");
        assert_eq!(body_raw.len(), length, "fixed response body length");
        body_raw.to_vec()
    } else {
        body_raw.to_vec()
    };
    ParsedResponse {
        status,
        headers,
        body,
    }
}

fn read_line_bytes(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let read = reader.read_until(b'\n', &mut line)?;
    if read == 0 {
        return Err(io::Error::new(
            ErrorKind::UnexpectedEof,
            "response line eof",
        ));
    }
    if line.len() > 64 * 1024 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "response line too long",
        ));
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(line)
}

fn read_chunked_body(reader: &mut impl BufRead) -> Vec<u8> {
    let mut body = Vec::new();
    loop {
        let line = read_line_bytes(reader).expect("chunk size line");
        let text = String::from_utf8_lossy(&line);
        let size_text = text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).expect("chunk size");
        if size == 0 {
            loop {
                let trailer = read_line_bytes(reader).expect("trailer line");
                if trailer.is_empty() {
                    return body;
                }
            }
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader
            .read_exact(&mut body[start..])
            .expect("chunk payload");
        let mut terminator = [0u8; 2];
        reader
            .read_exact(&mut terminator)
            .expect("chunk terminator");
        assert_eq!(&terminator, b"\r\n");
    }
}

struct Client {
    reader: BufReader<TcpStream>,
}

impl Client {
    fn connect(addr: SocketAddr) -> Self {
        Self {
            reader: BufReader::new(connect(addr, IO_TIMEOUT)),
        }
    }

    fn send(&mut self, request: &[u8]) {
        let stream = self.reader.get_mut();
        stream.write_all(request).expect("write request");
        stream.flush().expect("flush request");
    }

    fn read_response(&mut self, head_only: bool) -> ParsedResponse {
        let status_line = read_line_bytes(&mut self.reader).expect("response status line");
        let status_text = String::from_utf8_lossy(&status_line);
        let status: u16 = status_text
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("invalid status line: {status_text:?}"));
        let mut headers = Vec::new();
        loop {
            let line = read_line_bytes(&mut self.reader).expect("response header line");
            if line.is_empty() {
                break;
            }
            let text = String::from_utf8_lossy(&line);
            let (name, value) = text.split_once(':').expect("response header");
            headers.push((
                name.trim().to_owned(),
                value
                    .trim_matches(|character| character == ' ' || character == '\t')
                    .to_owned(),
            ));
        }
        let no_body = head_only || status == 204 || status == 304 || (100..200).contains(&status);
        let body = if no_body {
            Vec::new()
        } else if is_chunked_response(&headers) {
            read_chunked_body(&mut self.reader)
        } else if let Some(length) = header_value(&headers, "Content-Length") {
            let length: usize = length.trim().parse().expect("content length");
            let mut body = vec![0u8; length];
            self.reader.read_exact(&mut body).expect("response body");
            body
        } else {
            let mut body = Vec::new();
            self.reader
                .read_to_end(&mut body)
                .expect("close-delimited body");
            body
        };
        ParsedResponse {
            status,
            headers,
            body,
        }
    }
}

#[test]
fn fixed_length_streams_before_backend_finishes() {
    let (listener, backend_addr) = backend_listener();
    let (gate, gate_rx) = Gate::new();
    let backend = thread::spawn(move || -> Result<(), String> {
        let stream = accept_backend(&listener);
        let (head, mut stream) = take_request(stream)?;
        if !head.starts_with("GET /fixed HTTP/1.1\r\n") {
            return Err(format!("unexpected upstream request: {head:?}"));
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 12\r\n\r\nfirst-",
            )
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        gate_rx
            .recv_timeout(IO_TIMEOUT)
            .map_err(|error| error.to_string())?;
        stream
            .write_all(b"second")
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        Ok(())
    });
    let server = test_server(format!("http://{backend_addr}"));
    let (relay_addr, relay) = spawn_relay(server, 1);
    let mut client = connect(relay_addr, FIRST_DATA_TIMEOUT);
    client
        .write_all(b"GET /fixed HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n")
        .expect("write request");
    client.flush().expect("flush request");
    let mut raw = read_until_marker(&mut client, b"first-");
    gate.release();
    raw.extend_from_slice(&read_to_end_bounded(&mut client, 64 * 1024));
    drop(client);
    let response = parse_raw_response(&raw);
    assert_eq!(response.status, 200);
    assert_eq!(response.body.as_slice(), &b"first-second"[..]);
    relay.join().expect("relay thread");
    backend
        .join()
        .expect("backend thread")
        .expect("backend result");
}

#[test]
fn chunked_streams_before_backend_finishes() {
    let (listener, backend_addr) = backend_listener();
    let (gate, gate_rx) = Gate::new();
    let backend = thread::spawn(move || -> Result<(), String> {
        let stream = accept_backend(&listener);
        let (head, mut stream) = take_request(stream)?;
        if !head.starts_with("GET /chunked HTTP/1.1\r\n") {
            return Err(format!("unexpected upstream request: {head:?}"));
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nfirst-\r\n",
            )
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        gate_rx
            .recv_timeout(IO_TIMEOUT)
            .map_err(|error| error.to_string())?;
        stream
            .write_all(b"6\r\nsecond\r\n0\r\n\r\n")
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        Ok(())
    });
    let server = test_server(format!("http://{backend_addr}"));
    let (relay_addr, relay) = spawn_relay(server, 1);
    let mut client = connect(relay_addr, FIRST_DATA_TIMEOUT);
    client
        .write_all(b"GET /chunked HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n")
        .expect("write request");
    client.flush().expect("flush request");
    let mut raw = read_until_marker(&mut client, b"first-");
    gate.release();
    raw.extend_from_slice(&read_to_end_bounded(&mut client, 64 * 1024));
    drop(client);
    let response = parse_raw_response(&raw);
    assert_eq!(response.status, 200);
    assert_eq!(response.body.as_slice(), &b"first-second"[..]);
    relay.join().expect("relay thread");
    backend
        .join()
        .expect("backend thread")
        .expect("backend result");
}

#[test]
fn keepalive_serves_next_request_after_streamed_response() {
    let (listener, backend_addr) = backend_listener();
    let backend = thread::spawn(move || -> Result<(), String> {
        let stream = accept_backend(&listener);
        let (head, mut stream) = take_request(stream)?;
        if !head.starts_with("GET /one HTTP/1.1\r\n") {
            return Err(format!("unexpected first upstream request: {head:?}"));
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n3\r\none\r\n0\r\n\r\n",
            )
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        drop(stream);

        let stream = accept_backend(&listener);
        let (head, mut stream) = take_request(stream)?;
        if !head.starts_with("GET /two HTTP/1.1\r\n") {
            return Err(format!("unexpected second upstream request: {head:?}"));
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\n\r\ntwo",
            )
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        Ok(())
    });
    let mut stopper = BackendStopper::new(backend_addr);
    let server = test_server(format!("http://{backend_addr}"));
    let (relay_addr, relay) = spawn_relay(server, 1);
    let mut client = Client::connect(relay_addr);
    client.send(format!("GET /one HTTP/1.1\r\nHost: {HOST}\r\n\r\n").as_bytes());
    let first = client.read_response(false);
    assert_eq!(first.status, 200);
    assert_eq!(first.body.as_slice(), &b"one"[..]);
    assert!(
        !header_value(&first.headers, "Connection")
            .is_some_and(|value| value.eq_ignore_ascii_case("close")),
        "keep-alive response closed the connection"
    );

    client
        .send(format!("GET /two HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n").as_bytes());
    let second = client.read_response(false);
    assert_eq!(second.status, 200);
    assert_eq!(second.body.as_slice(), &b"two"[..]);
    drop(client);
    relay.join().expect("relay thread");
    backend
        .join()
        .expect("backend thread")
        .expect("backend result");
    stopper.disarm();
}

fn run_pipelined_failure(response: &'static [u8]) -> Vec<u8> {
    let (listener, backend_addr) = backend_listener();
    let backend = thread::spawn(move || -> Result<(), String> {
        let stream = accept_backend(&listener);
        let (head, mut stream) = take_request(stream)?;
        if !head.starts_with("GET /first HTTP/1.1\r\n") {
            return Err(format!("unexpected upstream request: {head:?}"));
        }
        stream
            .write_all(response)
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        Ok(())
    });
    let server = test_server(format!("http://{backend_addr}"));
    let (relay_addr, relay) = spawn_relay(server, 1);
    let mut client = connect(relay_addr, IO_TIMEOUT);
    client
        .write_all(
            b"GET /first HTTP/1.1\r\nHost: proxy.example.com\r\n\r\nGET /second HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n",
        )
        .expect("write pipelined requests");
    client.flush().expect("flush requests");
    let raw = read_to_end_bounded(&mut client, 64 * 1024);
    drop(client);
    relay.join().expect("relay thread");
    backend
        .join()
        .expect("backend thread")
        .expect("backend result");
    raw
}

#[test]
fn early_eof_and_malformed_chunks_never_mark_success() {
    let cases: [(&str, &'static [u8]); 3] = [
        (
            "fixed-eof",
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc",
        ),
        (
            "chunked-eof",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab",
        ),
        (
            "chunked-malformed",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nZZ\r\nbad\r\n",
        ),
    ];
    for (name, response) in cases {
        let raw = run_pipelined_failure(response);
        let text = String::from_utf8_lossy(&raw);
        assert!(raw.starts_with(b"HTTP/1.1 200 OK\r\n"), "{name}: {text:?}");
        assert_eq!(
            text.matches("HTTP/1.1 ").count(),
            1,
            "{name}: second response or local error written: {text:?}"
        );
        assert!(!text.contains("502"), "{name}: {text:?}");
        assert!(!text.contains("Bad Gateway"), "{name}: {text:?}");
        if name == "fixed-eof" {
            assert!(raw.ends_with(b"\r\n\r\nabc"), "{name}: {text:?}");
        }
    }
}

#[test]
fn client_disconnect_cancels_upstream_streaming() {
    const TOTAL: u64 = 8 * 1024 * 1024;
    const PREFIX: &[u8] = b"0123456789abcdef";
    const CHUNK: usize = 16 * 1024;

    let (listener, backend_addr) = backend_listener();
    let (gate, gate_rx) = Gate::new();
    let backend = thread::spawn(move || -> Result<(u64, Option<ErrorKind>), String> {
        let stream = accept_backend(&listener);
        let (head, mut stream) = take_request(stream)?;
        if !head.starts_with("GET /stream HTTP/1.1\r\n") {
            return Err(format!("unexpected upstream request: {head:?}"));
        }
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .map_err(|error| error.to_string())?;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {TOTAL}\r\n\r\n"
        );
        stream
            .write_all(head.as_bytes())
            .map_err(|error| error.to_string())?;
        stream
            .write_all(PREFIX)
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        gate_rx
            .recv_timeout(IO_TIMEOUT)
            .map_err(|error| error.to_string())?;

        let chunk = vec![b'x'; CHUNK];
        let mut remaining = TOTAL - PREFIX.len() as u64;
        let mut written = 0u64;
        while remaining > 0 {
            let amount = remaining.min(CHUNK as u64) as usize;
            if let Err(error) = stream.write_all(&chunk[..amount]) {
                return Ok((written, Some(error.kind())));
            }
            if let Err(error) = stream.flush() {
                return Ok((written, Some(error.kind())));
            }
            remaining -= amount as u64;
            written += amount as u64;
        }
        Ok((written, None))
    });
    let server = test_server(format!("http://{backend_addr}"));
    let (relay_addr, relay) = spawn_relay(server, 1);
    let mut client = connect(relay_addr, FIRST_DATA_TIMEOUT);
    client
        .write_all(b"GET /stream HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n")
        .expect("write request");
    client.flush().expect("flush request");
    let _prefix = read_until_marker(&mut client, PREFIX);
    client.shutdown(Shutdown::Both).expect("shutdown client");
    drop(client);
    gate.release();

    let (written, error_kind) = backend
        .join()
        .expect("backend thread")
        .expect("backend result");
    relay.join().expect("relay thread");
    let remaining = TOTAL - PREFIX.len() as u64;
    assert!(
        error_kind.is_some(),
        "upstream stream completed after disconnect: wrote {written} of {remaining}"
    );
    let kind = error_kind.expect("checked above");
    assert!(
        !matches!(kind, ErrorKind::TimedOut | ErrorKind::WouldBlock),
        "upstream was not closed on disconnect: {kind:?}, wrote {written}"
    );
    assert!(
        written < remaining,
        "wrote full body after disconnect: {written}"
    );
}

#[test]
fn sensitive_forwarding_stays_blocked() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    let (listener, backend_addr) = backend_listener();
    let backend = thread::spawn(move || -> Result<String, String> {
        let stream = accept_backend(&listener);
        let (head, mut stream) = take_request(stream)?;
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        Ok(head)
    });
    let server = test_server(format!("http://{backend_addr}"));
    let profile = server.manager().profiles()[0].clone();
    let bootstrap = server
        .manager()
        .issue_bootstrap(&profile, "127.0.0.1")
        .expect("bootstrap");
    let capability = URL_SAFE_NO_PAD.encode(profile.capability);
    let (relay_addr, relay) = spawn_relay(server, 3);

    for request in [
        format!(
            "GET /private HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: Bearer {bootstrap}\r\nConnection: close\r\n\r\n"
        ),
        format!("GET /leak/{capability} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n"),
    ] {
        let mut client = Client::connect(relay_addr);
        client.send(request.as_bytes());
        let response = client.read_response(false);
        assert_eq!(response.status, 404);
    }

    let mut client = Client::connect(relay_addr);
    client.send(
        format!("GET /safe HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    let response = client.read_response(false);
    assert_eq!(response.status, 200);
    assert_eq!(response.body.as_slice(), &b"ok"[..]);
    drop(client);
    relay.join().expect("relay thread");
    let captured = backend
        .join()
        .expect("backend thread")
        .expect("backend result");
    assert!(
        captured.starts_with("GET /safe HTTP/1.1\r\n"),
        "upstream got unexpected request: {captured:?}"
    );
    assert!(
        !captured.contains(&bootstrap),
        "upstream got bootstrap: {captured:?}"
    );
    assert!(
        !captured.contains(&capability),
        "upstream got capability: {captured:?}"
    );
}
