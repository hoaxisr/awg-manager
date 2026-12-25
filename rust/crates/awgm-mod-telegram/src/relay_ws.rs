//! WebSocket-носитель `tproxy`: рукопожатие RFC 6455, кадры, лимиты и цикл полос.
//!
//! `upgrade` вызывается HTTP-слоем после проверки пути, токена и полосы. Он сам
//! проверяет параметры рукопожатия, захватывает WebSocket/полосу в сессии,
//! обслуживает один читатель и один писатель и освобождает захват при выходе.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use sha1::{Digest, Sha1};

use crate::config::{CarrierMode, TproxyLimits};
use crate::relay_http::Request;
use crate::relay_session::Session;
use crate::relay_types::Fault;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const WS_PROTOCOL_PREFIX: &str = "tproxy-v1.";
const WS_LANE_PROTOCOL_PREFIX: &str = "tproxy-lane-v1.";
const MAX_STREAM_ID: u32 = 0x00FF_FFFF;
const CONTROL_PAYLOAD_MAX: usize = 125;
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

const OP_CONTINUATION: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

const CLOSE_NORMAL: u16 = 1000;
const CLOSE_GOING_AWAY: u16 = 1001;
const CLOSE_PROTOCOL: u16 = 1002;
const CLOSE_UNSUPPORTED: u16 = 1003;
const CLOSE_INVALID_DATA: u16 = 1007;
const CLOSE_TOO_BIG: u16 = 1009;
const CLOSE_TRY_AGAIN: u16 = 1013;

/// Обслуживает один WebSocket-носитель поверх уже прочитанного HTTP-запроса.
///
/// Возвращает `Ok(())` при штатном закрытии (кадр Close, конец потока,
/// закрытие сессии или полосы) и `Fault` при ошибке рукопожатия, протокола,
/// лимита или захвата.
pub fn upgrade(
    stream: TcpStream,
    req: &Request,
    session: Arc<Session>,
    lane: u32,
    limits: &TproxyLimits,
) -> Result<(), Fault> {
    serve(stream, req, &session, lane, limits)
}

/// Внутренний срез сессии, нужный носителю; отделяет тесты от `Session`.
trait WsSession: Sync {
    fn carrier_mode(&self) -> CarrierMode;
    fn acquire_ws(&self, lane: u32) -> bool;
    fn release_ws(&self, lane: u32);
    fn process_up(&self, lane: u32, sequence: u64, body: &[u8]) -> Result<u64, Fault>;
    /// Обработка сообщения WebSocket с ожиданием временного Backpressure.
    fn process_up_ws(&self, lane: u32, sequence: u64, body: &[u8]) -> Result<u64, Fault> {
        self.process_up(lane, sequence, body)
    }
    fn poll(&self, lane: u32, cursor: u64) -> Result<(Vec<u8>, u64, bool), Fault>;
    fn close(&self);
    fn is_closed(&self) -> bool;
}

impl WsSession for Arc<Session> {
    fn carrier_mode(&self) -> CarrierMode {
        Session::carrier_mode(self)
    }

    fn acquire_ws(&self, lane: u32) -> bool {
        Session::acquire_ws(self, lane)
    }

    fn release_ws(&self, lane: u32) {
        Session::release_ws(self, lane);
    }

    fn process_up(&self, lane: u32, sequence: u64, body: &[u8]) -> Result<u64, Fault> {
        Session::process_up(self, lane, sequence, body)
    }

    fn process_up_ws(&self, lane: u32, sequence: u64, body: &[u8]) -> Result<u64, Fault> {
        Session::process_up_ws(self, lane, sequence, body)
    }

    fn poll(&self, lane: u32, cursor: u64) -> Result<(Vec<u8>, u64, bool), Fault> {
        Session::poll(self, lane, cursor)
    }

    fn close(&self) {
        Session::close(self);
    }

    fn is_closed(&self) -> bool {
        Session::is_closed(self)
    }
}

/// Захват WebSocket: одиночный закрывает сессию, полосный освобождает полосу.
struct Lease<'a, L: WsSession + ?Sized> {
    session: &'a L,
    lane: u32,
    active: bool,
}

impl<'a, L: WsSession + ?Sized> Lease<'a, L> {
    fn new(session: &'a L, lane: u32) -> Self {
        Self {
            session,
            lane,
            active: true,
        }
    }

    fn release(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if self.lane == 0 {
            self.session.close();
        } else {
            self.session.release_ws(self.lane);
        }
    }
}

impl<'a, L: WsSession + ?Sized> Drop for Lease<'a, L> {
    fn drop(&mut self) {
        self.release();
    }
}

struct Handshake {
    accept: String,
    protocol: String,
}

struct InboundFrame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

enum ReadError {
    Protocol,
    TooLarge,
    Io,
}

fn serve<L: WsSession + ?Sized>(
    mut stream: TcpStream,
    req: &Request,
    session: &L,
    lane: u32,
    limits: &TproxyLimits,
) -> Result<(), Fault> {
    let handshake = match validate_handshake(req, lane, session) {
        Ok(handshake) => handshake,
        Err(fault) => {
            let _ = write_http_error(&mut stream, "400 Bad Request");
            return Err(fault);
        }
    };
    if !session.acquire_ws(lane) {
        let _ = write_http_error(&mut stream, "404 Not Found");
        return Err(if session.is_closed() {
            Fault::Closed
        } else {
            Fault::Concurrent
        });
    }
    let mut lease = Lease::new(session, lane);

    let response = handshake_response(&handshake);
    if stream
        .write_all(response.as_bytes())
        .and_then(|_| stream.flush())
        .is_err()
    {
        return Err(Fault::Io);
    }
    if stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err() {
        return Err(Fault::Io);
    }
    let mut read_stream = match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return Err(Fault::Io),
    };
    let shutdown = match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return Err(Fault::Io),
    };
    let wire = Wire {
        writer: Mutex::new(stream),
        shutdown,
        stopped: AtomicBool::new(false),
        close_sent: AtomicBool::new(false),
    };

    let writer_fault = Mutex::new(None);
    let scope_result = thread::scope(|scope| -> Result<Result<(), Fault>, Fault> {
        let spawned = thread::Builder::new()
            .name("relay-ws-writer".to_owned())
            .spawn_scoped(scope, || {
                if let Some(fault) = write_loop(&wire, session, lane) {
                    let mut slot = writer_fault
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    *slot = Some(fault);
                }
                wire.stop();
            });
        let Ok(handle) = spawned else {
            lease.release();
            wire.stop();
            return Err(Fault::Io);
        };

        let read_result = read_loop(&mut read_stream, &wire, session, lane, limits);
        wire.stop();
        lease.release();
        if handle.join().is_err() {
            return Err(Fault::Io);
        }
        Ok(read_result)
    });
    let writer_fault = writer_fault.into_inner().unwrap_or_default();
    match scope_result {
        Err(fault) | Ok(Err(fault)) => Err(fault),
        Ok(Ok(())) => match writer_fault {
            Some(fault) => Err(fault),
            None => Ok(()),
        },
    }
}

fn validate_handshake<L: WsSession + ?Sized>(
    req: &Request,
    lane: u32,
    session: &L,
) -> Result<Handshake, Fault> {
    if req.method != "GET" || !req.body.is_empty() || lane > MAX_STREAM_ID {
        return Err(Fault::Protocol);
    }
    if header_values(&req.headers, "authorization")
        .iter()
        .any(|value| !value.is_empty())
    {
        return Err(Fault::Protocol);
    }
    let expected_mode = if lane == 0 {
        CarrierMode::WebSocket
    } else {
        CarrierMode::WebSocketLanes
    };
    if session.carrier_mode() != expected_mode {
        return Err(Fault::Protocol);
    }

    // Как и в Go-сервере: отсутствующие/переписанные hop-by-hop заголовки
    // при наличии ключа считаются выставленными; явно чужой Upgrade — нет.
    let upgrade_values = header_values(&req.headers, "upgrade");
    let upgrade_ok = match upgrade_values.first() {
        None => true,
        Some(first) => first.trim().is_empty() || header_has_token(&upgrade_values, "websocket"),
    };
    if !upgrade_ok {
        return Err(Fault::Protocol);
    }

    let key_values = header_values(&req.headers, "sec-websocket-key");
    if key_values.len() != 1 {
        return Err(Fault::Protocol);
    }
    let key = key_values[0].trim();
    if key.is_empty() {
        return Err(Fault::Protocol);
    }
    let decoded_key = STANDARD.decode(key).map_err(|_| Fault::Protocol)?;
    if decoded_key.len() != 16 {
        return Err(Fault::Protocol);
    }

    let version_values = header_values(&req.headers, "sec-websocket-version");
    if version_values.len() != 1 || version_values[0].trim() != "13" {
        return Err(Fault::Protocol);
    }

    let protocol_values = header_values(&req.headers, "sec-websocket-protocol");
    if protocol_values.len() != 1 {
        return Err(Fault::Protocol);
    }
    let protocols: Vec<&str> = protocol_values[0]
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .collect();
    if protocols.len() != 1 {
        return Err(Fault::Protocol);
    }
    let protocol = protocols[0];
    let Some((token, parsed_lane)) = web_socket_credentials(protocol) else {
        return Err(Fault::Protocol);
    };
    if parsed_lane != lane || !valid_token_format(token) {
        return Err(Fault::Protocol);
    }

    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(WS_GUID.as_bytes());
    let accept = STANDARD.encode(hasher.finalize());
    Ok(Handshake {
        accept,
        protocol: protocol.to_owned(),
    })
}

fn header_values<'a>(headers: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
        .collect()
}

fn header_has_token(values: &[&str], token: &str) -> bool {
    for value in values {
        for part in value.split(',') {
            if part.trim().eq_ignore_ascii_case(token) {
                return true;
            }
        }
    }
    false
}

fn canonical_lane(text: &str) -> Option<u32> {
    if text.is_empty()
        || (text.len() > 1 && text.starts_with('0'))
        || !text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let lane: u32 = text.parse().ok()?;
    if lane == 0 || lane > MAX_STREAM_ID {
        return None;
    }
    Some(lane)
}

fn web_socket_credentials(protocol: &str) -> Option<(&str, u32)> {
    if let Some(token) = protocol.strip_prefix(WS_PROTOCOL_PREFIX) {
        return (!token.is_empty()).then_some((token, 0));
    }
    let rest = protocol.strip_prefix(WS_LANE_PROTOCOL_PREFIX)?;
    let (token, lane_text) = rest.split_once('.')?;
    if token.is_empty() {
        return None;
    }
    Some((token, canonical_lane(lane_text)?))
}

fn valid_token_format(token: &str) -> bool {
    let Ok(decoded) = URL_SAFE_NO_PAD.decode(token) else {
        return false;
    };
    decoded.len() == 32 && URL_SAFE_NO_PAD.encode(decoded) == token
}

fn handshake_response(handshake: &Handshake) -> String {
    let accept = &handshake.accept;
    let protocol = &handshake.protocol;
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nCache-Control: no-store\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: {protocol}\r\nUpgrade: websocket\r\n\r\n"
    )
}

fn write_http_error(stream: &mut TcpStream, status: &str) -> io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

struct Wire {
    writer: Mutex<TcpStream>,
    shutdown: TcpStream,
    stopped: AtomicBool,
    close_sent: AtomicBool,
}

impl Wire {
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn stop(&self) {
        // При конкурентном закрытии ждём дописывания Close. Обычную зависшую
        // передачу по-прежнему прерываем через shutdown без ожидания writer.
        let _writer = self.close_sent.load(Ordering::Acquire).then(|| {
            self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        });
        if !self.stopped.swap(true, Ordering::AcqRel) {
            let _ = self.shutdown.shutdown(Shutdown::Both);
        }
    }

    fn send_frame(&self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::write_frame(&mut writer, opcode, payload)
    }

    fn write_frame(writer: &mut TcpStream, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut header = [0u8; 10];
        header[0] = 0x80 | opcode;
        let payload_len = u64::try_from(payload.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
        let header_len = match payload_len {
            0..=125 => {
                header[1] = payload_len as u8;
                2
            }
            126..=65535 => {
                header[1] = 126;
                let length = u16::try_from(payload_len)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
                header[2..4].copy_from_slice(&length.to_be_bytes());
                4
            }
            _ => {
                header[1] = 127;
                header[2..10].copy_from_slice(&payload_len.to_be_bytes());
                10
            }
        };
        writer.write_all(&header[..header_len])?;
        if !payload.is_empty() {
            writer.write_all(payload)?;
        }
        Ok(())
    }

    fn send_control(&self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::write_control(&mut writer, opcode, payload)
    }

    fn write_control(writer: &mut TcpStream, opcode: u8, payload: &[u8]) -> io::Result<()> {
        if payload.len() > CONTROL_PAYLOAD_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "control payload too large",
            ));
        }
        Self::write_frame(writer, opcode, payload)
    }

    fn send_close(&self, code: u16) -> io::Result<()> {
        self.send_close_payload(&code.to_be_bytes())
    }

    fn send_close_payload(&self, payload: &[u8]) -> io::Result<()> {
        // Обе стороны сначала берут writer. Повторный Close видит флаг лишь
        // после записи кадра, поэтому не обрывает его вызовом stop().
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_stopped() || self.close_sent.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        Self::write_control(&mut writer, OP_CLOSE, payload)
    }
}

fn fail_frame(wire: &Wire, code: u16, fault: Fault) -> Result<(), Fault> {
    if !wire.is_stopped() {
        let _ = wire.send_close(code);
        wire.stop();
    }
    Err(fault)
}

fn read_loop<L: WsSession + ?Sized>(
    reader: &mut TcpStream,
    wire: &Wire,
    session: &L,
    lane: u32,
    limits: &TproxyLimits,
) -> Result<(), Fault> {
    let max_body = u64::from(limits.max_body_bytes);
    let mut sequence: u64 = 1;
    let mut fragment: Option<Vec<u8>> = None;

    loop {
        if wire.is_stopped() {
            return Ok(());
        }
        let frame = match read_frame(reader, max_body) {
            Ok(Some(frame)) => frame,
            Ok(None) => return Ok(()),
            Err(ReadError::Protocol) => {
                return fail_frame(wire, CLOSE_PROTOCOL, Fault::Protocol);
            }
            Err(ReadError::TooLarge) => {
                return fail_frame(wire, CLOSE_TOO_BIG, Fault::Limit);
            }
            Err(ReadError::Io) => {
                return if wire.is_stopped() {
                    Ok(())
                } else {
                    Err(Fault::Io)
                };
            }
        };

        match frame.opcode {
            OP_CONTINUATION => {
                let Some(data) = fragment.as_mut() else {
                    return fail_frame(wire, CLOSE_PROTOCOL, Fault::Protocol);
                };
                let Some(next_len) = data.len().checked_add(frame.payload.len()) else {
                    return fail_frame(wire, CLOSE_TOO_BIG, Fault::Limit);
                };
                let Ok(next_len_u64) = u64::try_from(next_len) else {
                    return fail_frame(wire, CLOSE_TOO_BIG, Fault::Limit);
                };
                if next_len_u64 > max_body {
                    return fail_frame(wire, CLOSE_TOO_BIG, Fault::Limit);
                }
                data.extend_from_slice(&frame.payload);
                if frame.fin {
                    let body = fragment.take().unwrap_or_default();
                    process_up_message(session, lane, &mut sequence, &body, wire)?;
                }
            }
            OP_TEXT => {
                return fail_frame(wire, CLOSE_UNSUPPORTED, Fault::Protocol);
            }
            OP_BINARY => {
                if fragment.is_some() {
                    return fail_frame(wire, CLOSE_PROTOCOL, Fault::Protocol);
                }
                if frame.fin {
                    process_up_message(session, lane, &mut sequence, &frame.payload, wire)?;
                } else {
                    fragment = Some(frame.payload);
                }
            }
            OP_CLOSE => match validate_close_payload(&frame.payload) {
                Ok(()) => {
                    if !wire.is_stopped() {
                        let _ = wire.send_close_payload(&frame.payload);
                        wire.stop();
                    }
                    return Ok(());
                }
                Err(code) => return fail_frame(wire, code, Fault::Protocol),
            },
            OP_PING => {
                if wire.send_control(OP_PONG, &frame.payload).is_err() {
                    if wire.is_stopped() {
                        return Ok(());
                    }
                    wire.stop();
                    return Err(Fault::Io);
                }
            }
            OP_PONG => {}
            _ => return fail_frame(wire, CLOSE_PROTOCOL, Fault::Protocol),
        }
    }
}

fn process_up_message<L: WsSession + ?Sized>(
    session: &L,
    lane: u32,
    sequence: &mut u64,
    body: &[u8],
    wire: &Wire,
) -> Result<(), Fault> {
    if body.is_empty() {
        return fail_frame(wire, CLOSE_PROTOCOL, Fault::Protocol);
    }
    match session.process_up_ws(lane, *sequence, body) {
        Ok(ack) if ack == *sequence => {
            let Some(next) = (*sequence).checked_add(1) else {
                return fail_frame(wire, CLOSE_TOO_BIG, Fault::Limit);
            };
            *sequence = next;
            Ok(())
        }
        Ok(_) => fail_frame(wire, CLOSE_PROTOCOL, Fault::Protocol),
        Err(fault) => fail_frame(wire, fault_close_code(fault), fault),
    }
}

fn fault_close_code(fault: Fault) -> u16 {
    match fault {
        Fault::Protocol | Fault::Authentication | Fault::Io => CLOSE_PROTOCOL,
        Fault::Limit => CLOSE_TOO_BIG,
        Fault::Backpressure | Fault::Concurrent => CLOSE_TRY_AGAIN,
        Fault::Closed => CLOSE_GOING_AWAY,
    }
}

fn write_loop<L: WsSession + ?Sized>(wire: &Wire, session: &L, lane: u32) -> Option<Fault> {
    let mut cursor: u64 = 0;
    loop {
        if wire.is_stopped() {
            return None;
        }
        match session.poll(lane, cursor) {
            Ok((body, next, lane_closed)) => {
                if lane_closed {
                    if !wire.is_stopped() {
                        let _ = wire.send_close(CLOSE_NORMAL);
                        wire.stop();
                    }
                    return None;
                }
                if body.is_empty() {
                    if wire.send_control(OP_PING, &[]).is_err() {
                        wire.stop();
                        return None;
                    }
                    continue;
                }
                if wire.is_stopped() {
                    return None;
                }
                if wire.send_frame(OP_BINARY, &body).is_err() {
                    wire.stop();
                    return None;
                }
                cursor = next;
            }
            Err(Fault::Closed) => {
                if !wire.is_stopped() {
                    let _ = wire.send_close(CLOSE_GOING_AWAY);
                    wire.stop();
                }
                return None;
            }
            Err(fault) => {
                if wire.is_stopped() {
                    return None;
                }
                let _ = wire.send_close(fault_close_code(fault));
                wire.stop();
                return Some(fault);
            }
        }
    }
}

fn read_frame<R: Read + ?Sized>(
    reader: &mut R,
    max_data: u64,
) -> Result<Option<InboundFrame>, ReadError> {
    let Some(header) = read_header(reader)? else {
        return Ok(None);
    };
    let first = header[0];
    let second = header[1];
    let fin = first & 0x80 != 0;
    let opcode = first & 0x0F;
    let masked = second & 0x80 != 0;
    let short_len = second & 0x7F;
    let control = opcode & 0x08 != 0;

    let (payload_len, minimal_ok) = match short_len {
        0..=125 => (u64::from(short_len), true),
        126 => {
            let mut ext = [0u8; 2];
            read_exact_mid(reader, &mut ext)?;
            let value = u64::from(u16::from_be_bytes(ext));
            (value, value >= 126)
        }
        127 => {
            let mut ext = [0u8; 8];
            read_exact_mid(reader, &mut ext)?;
            if ext[0] & 0x80 != 0 {
                return Err(ReadError::Protocol);
            }
            let value = u64::from_be_bytes(ext);
            (value, value > 0xFFFF)
        }
        _ => return Err(ReadError::Protocol),
    };

    let header_ok = first & 0x70 == 0
        && matches!(
            opcode,
            OP_CONTINUATION | OP_TEXT | OP_BINARY | OP_CLOSE | OP_PING | OP_PONG
        )
        && masked
        && minimal_ok
        && (!control
            || (fin
                && matches!(opcode, OP_CLOSE | OP_PING | OP_PONG)
                && payload_len <= CONTROL_PAYLOAD_MAX as u64));
    if !header_ok {
        drain_payload(reader, masked, payload_len, max_data)?;
        return Err(ReadError::Protocol);
    }
    if !control && payload_len > max_data {
        return Err(ReadError::TooLarge);
    }
    let len = usize::try_from(payload_len).map_err(|_| ReadError::TooLarge)?;
    let mut mask = [0u8; 4];
    read_exact_mid(reader, &mut mask)?;
    let mut payload = vec![0u8; len];
    if len != 0 {
        read_exact_mid(reader, &mut payload)?;
    }
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[index & 3];
    }
    Ok(Some(InboundFrame {
        fin,
        opcode,
        payload,
    }))
}

fn drain_payload<R: Read + ?Sized>(
    reader: &mut R,
    masked: bool,
    payload_len: u64,
    max_data: u64,
) -> Result<(), ReadError> {
    if payload_len > max_data {
        return Ok(());
    }
    let Ok(len) = usize::try_from(payload_len) else {
        return Ok(());
    };
    if masked {
        let mut mask = [0u8; 4];
        read_exact_mid(reader, &mut mask)?;
    }
    let mut remaining = len;
    let mut scratch = [0u8; 4096];
    while remaining > 0 {
        let chunk = remaining.min(scratch.len());
        read_exact_mid(reader, &mut scratch[..chunk])?;
        remaining -= chunk;
    }
    Ok(())
}

fn read_header<R: Read + ?Sized>(reader: &mut R) -> Result<Option<[u8; 2]>, ReadError> {
    let mut first = [0u8; 1];
    let read = loop {
        match reader.read(&mut first) {
            Ok(count) => break count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(ReadError::Io),
        }
    };
    if read == 0 {
        return Ok(None);
    }
    let mut second = [0u8; 1];
    read_exact_mid(reader, &mut second)?;
    Ok(Some([first[0], second[0]]))
}

fn read_exact_mid<R: Read + ?Sized>(reader: &mut R, buf: &mut [u8]) -> Result<(), ReadError> {
    reader.read_exact(buf).map_err(|_| ReadError::Io)
}

fn validate_close_payload(payload: &[u8]) -> Result<(), u16> {
    match payload.len() {
        0 => Ok(()),
        1 => Err(CLOSE_PROTOCOL),
        _ => {
            let code = u16::from_be_bytes([payload[0], payload[1]]);
            if !valid_close_code(code) {
                return Err(CLOSE_PROTOCOL);
            }
            if std::str::from_utf8(&payload[2..]).is_err() {
                return Err(CLOSE_INVALID_DATA);
            }
            Ok(())
        }
    }
}

fn valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashSet, VecDeque};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::Condvar;

    const TEST_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
    const TEST_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
    const MASK: [u8; 4] = [0x12, 0x34, 0x56, 0x78];

    struct FakeState {
        active: bool,
        active_lanes: HashSet<u32>,
        closed: bool,
        released_lanes: HashSet<u32>,
        acquires: Vec<u32>,
        releases: Vec<u32>,
        closes: usize,
        up: Vec<(u32, u64, Vec<u8>)>,
        downlink: VecDeque<(u32, Vec<u8>)>,
        empty_polls: usize,
        poll_active: usize,
        max_poll_active: usize,
        up_active: usize,
        max_up_active: usize,
        echo: bool,
        block_up: bool,
        up_blocked: bool,
    }

    struct FakeSession {
        mode: CarrierMode,
        state: Mutex<FakeState>,
        cv: Condvar,
    }

    impl FakeSession {
        fn create(mode: CarrierMode) -> Arc<Self> {
            Arc::new(Self {
                mode,
                state: Mutex::new(FakeState {
                    active: false,
                    active_lanes: HashSet::new(),
                    closed: false,
                    released_lanes: HashSet::new(),
                    acquires: Vec::new(),
                    releases: Vec::new(),
                    closes: 0,
                    up: Vec::new(),
                    downlink: VecDeque::new(),
                    empty_polls: 0,
                    poll_active: 0,
                    max_poll_active: 0,
                    up_active: 0,
                    max_up_active: 0,
                    echo: false,
                    block_up: false,
                    up_blocked: false,
                }),
                cv: Condvar::new(),
            })
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        fn set_echo(&self, echo: bool) {
            self.lock().echo = echo;
        }

        fn set_empty_polls(&self, count: usize) {
            self.lock().empty_polls = count;
        }

        fn block_next_up(&self) {
            self.lock().block_up = true;
        }

        fn wait_for_up_blocked(&self) {
            let mut state = self.lock();
            while !state.up_blocked {
                state = self
                    .cv
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn release_up_block(&self) {
            let mut state = self.lock();
            state.block_up = false;
            self.cv.notify_all();
        }
    }

    impl WsSession for FakeSession {
        fn carrier_mode(&self) -> CarrierMode {
            self.mode
        }

        fn acquire_ws(&self, lane: u32) -> bool {
            let mut state = self.lock();
            state.acquires.push(lane);
            if state.closed {
                return false;
            }
            if lane == 0 {
                if state.active {
                    return false;
                }
                state.active = true;
                true
            } else if lane > MAX_STREAM_ID
                || state.released_lanes.contains(&lane)
                || state.active_lanes.contains(&lane)
            {
                false
            } else {
                state.active_lanes.insert(lane);
                true
            }
        }

        fn release_ws(&self, lane: u32) {
            let mut state = self.lock();
            state.releases.push(lane);
            state.active_lanes.remove(&lane);
            state.released_lanes.insert(lane);
            self.cv.notify_all();
        }

        fn process_up(&self, lane: u32, sequence: u64, body: &[u8]) -> Result<u64, Fault> {
            let mut state = self.lock();
            state.up_active += 1;
            if state.up_active > state.max_up_active {
                state.max_up_active = state.up_active;
            }
            let result = if state.closed {
                Err(Fault::Closed)
            } else {
                state.up.push((lane, sequence, body.to_vec()));
                if state.echo {
                    state.downlink.push_back((lane, body.to_vec()));
                    self.cv.notify_all();
                }
                Ok(sequence)
            };
            state.up_active -= 1;
            result
        }

        fn process_up_ws(&self, lane: u32, sequence: u64, body: &[u8]) -> Result<u64, Fault> {
            let mut state = self.lock();
            while state.block_up {
                state.up_blocked = true;
                self.cv.notify_all();
                if state.closed {
                    state.up_blocked = false;
                    return Err(Fault::Closed);
                }
                state = self
                    .cv
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            state.up_blocked = false;
            drop(state);
            self.process_up(lane, sequence, body)
        }

        fn poll(&self, lane: u32, cursor: u64) -> Result<(Vec<u8>, u64, bool), Fault> {
            let mut state = self.lock();
            state.poll_active += 1;
            if state.poll_active > state.max_poll_active {
                state.max_poll_active = state.poll_active;
            }
            loop {
                if state.empty_polls > 0 {
                    state.empty_polls -= 1;
                    state.poll_active -= 1;
                    return Ok((Vec::new(), cursor, false));
                }
                let pending = state
                    .downlink
                    .iter()
                    .position(|(target, _)| *target == lane);
                if let Some((_, body)) = pending.and_then(|index| state.downlink.remove(index)) {
                    state.poll_active -= 1;
                    return Ok((body, cursor.saturating_add(1), false));
                }
                if state.closed {
                    state.poll_active -= 1;
                    return Err(Fault::Closed);
                }
                if lane != 0 && state.released_lanes.contains(&lane) {
                    state.poll_active -= 1;
                    return Ok((Vec::new(), cursor, true));
                }
                state = self
                    .cv
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn close(&self) {
            let mut state = self.lock();
            state.closes += 1;
            state.closed = true;
            self.cv.notify_all();
        }

        fn is_closed(&self) -> bool {
            self.lock().closed
        }
    }

    fn token() -> String {
        "A".repeat(43)
    }

    fn protocol_for(lane: u32) -> String {
        let token = token();
        if lane == 0 {
            format!("{WS_PROTOCOL_PREFIX}{token}")
        } else {
            format!("{WS_LANE_PROTOCOL_PREFIX}{token}.{lane}")
        }
    }

    fn test_request(protocol: &str) -> Request {
        Request {
            method: "GET".to_owned(),
            uri: "/api/v1/ws".to_owned(),
            headers: vec![
                ("Host".to_owned(), "proxy.example.com".to_owned()),
                ("Connection".to_owned(), "Upgrade".to_owned()),
                ("Upgrade".to_owned(), "websocket".to_owned()),
                ("Sec-WebSocket-Version".to_owned(), "13".to_owned()),
                ("Sec-WebSocket-Key".to_owned(), TEST_KEY.to_owned()),
                ("Sec-WebSocket-Protocol".to_owned(), protocol.to_owned()),
            ],
            body: Vec::new(),
            ip: "127.0.0.1".to_owned(),
        }
    }

    fn replace_header(req: &mut Request, name: &str, value: &str) {
        if let Some((_, slot)) = req
            .headers
            .iter_mut()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
        {
            *slot = value.to_owned();
        } else {
            req.headers.push((name.to_owned(), value.to_owned()));
        }
    }

    fn remove_header(req: &mut Request, name: &str) {
        req.headers
            .retain(|(key, _)| !key.eq_ignore_ascii_case(name));
    }

    fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        let client = TcpStream::connect(address).expect("connect loopback");
        let (server, _) = listener.accept().expect("accept loopback");
        (server, client)
    }

    fn start_server(
        fake: &Arc<FakeSession>,
        req: Request,
        lane: u32,
        limits: TproxyLimits,
    ) -> (TcpStream, thread::JoinHandle<Result<(), Fault>>) {
        let (server, mut client) = tcp_pair();
        let server_fake = Arc::clone(fake);
        let handle =
            thread::spawn(move || serve(server, &req, server_fake.as_ref(), lane, &limits));
        let head = read_http_head(&mut client);
        assert!(
            head.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
            "unexpected handshake response: {head}"
        );
        (client, handle)
    }

    fn read_http_head(stream: &mut TcpStream) -> String {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).expect("read response head");
            head.push(byte[0]);
            assert!(head.len() < 8192, "response head too large");
        }
        String::from_utf8(head).expect("utf8 response head")
    }

    fn write_client_frame(
        stream: &mut TcpStream,
        fin: bool,
        rsv: u8,
        opcode: u8,
        mask: Option<[u8; 4]>,
        payload: &[u8],
    ) {
        let first = (if fin { 0x80 } else { 0 }) | (rsv & 0x70) | (opcode & 0x0F);
        let mut frame = vec![first];
        let len = payload.len();
        let masked_bit = if mask.is_some() { 0x80 } else { 0 };
        if len <= 125 {
            frame.push(masked_bit | len as u8);
        } else if len <= usize::from(u16::MAX) {
            frame.push(masked_bit | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(masked_bit | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        if let Some(key) = mask {
            frame.extend_from_slice(&key);
            let mut masked = payload.to_vec();
            for (index, byte) in masked.iter_mut().enumerate() {
                *byte ^= key[index & 3];
            }
            frame.extend_from_slice(&masked);
        } else {
            frame.extend_from_slice(payload);
        }
        stream.write_all(&frame).expect("write client frame");
    }

    fn send_client_frame(stream: &mut TcpStream, fin: bool, opcode: u8, payload: &[u8]) {
        write_client_frame(stream, fin, 0, opcode, Some(MASK), payload);
    }

    struct ServerFrame {
        fin: bool,
        opcode: u8,
        payload: Vec<u8>,
    }

    fn read_server_frame(stream: &mut TcpStream) -> io::Result<ServerFrame> {
        let mut header = [0u8; 2];
        stream.read_exact(&mut header)?;
        if header[0] & 0x70 != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "server rsv set"));
        }
        if header[1] & 0x80 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "server frame masked",
            ));
        }
        let fin = header[0] & 0x80 != 0;
        let opcode = header[0] & 0x0F;
        let short = header[1] & 0x7F;
        let len = match short {
            0..=125 => usize::from(short),
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext)?;
                usize::from(u16::from_be_bytes(ext))
            }
            127 => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext)?;
                usize::try_from(u64::from_be_bytes(ext))
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame length"))?
            }
            _ => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "frame length"));
            }
        };
        let mut payload = vec![0u8; len];
        if len != 0 {
            stream.read_exact(&mut payload)?;
        }
        Ok(ServerFrame {
            fin,
            opcode,
            payload,
        })
    }

    #[test]
    fn websocket_credentials_match_reference() {
        let token = token();
        let cases: [(String, Option<(&str, u32)>); 8] = [
            (
                format!("{WS_PROTOCOL_PREFIX}{token}"),
                Some((token.as_str(), 0)),
            ),
            (
                format!("{WS_LANE_PROTOCOL_PREFIX}{token}.17"),
                Some((token.as_str(), 17)),
            ),
            (format!("{WS_LANE_PROTOCOL_PREFIX}{token}.0"), None),
            (format!("{WS_LANE_PROTOCOL_PREFIX}{token}.017"), None),
            (format!("{WS_LANE_PROTOCOL_PREFIX}{token}.16777216"), None),
            (format!("{WS_LANE_PROTOCOL_PREFIX}{token}.17.extra"), None),
            (format!("{WS_LANE_PROTOCOL_PREFIX}{token}"), None),
            (WS_PROTOCOL_PREFIX.to_owned(), None),
        ];
        for (protocol, expected) in cases {
            assert_eq!(
                web_socket_credentials(&protocol),
                expected,
                "protocol {protocol}"
            );
        }
    }

    #[test]
    fn handshake_accept_key_matches_rfc6455_sample() {
        let protocol = protocol_for(0);
        let fake = FakeSession::create(CarrierMode::WebSocket);
        let req = test_request(&protocol);
        let handshake = validate_handshake(&req, 0, fake.as_ref()).expect("valid handshake");
        assert_eq!(handshake.accept, TEST_ACCEPT);
        assert_eq!(handshake.protocol, protocol);
        let response = handshake_response(&handshake);
        assert!(response.starts_with("HTTP/1.1 101 Switching Protocols\r\n"));
        assert!(response.contains(&format!("Sec-WebSocket-Accept: {TEST_ACCEPT}\r\n")));
        assert!(response.contains(&format!("Sec-WebSocket-Protocol: {protocol}\r\n")));
        assert!(response.contains("Upgrade: websocket\r\n"));
        assert!(response.contains("Connection: Upgrade\r\n"));
        assert!(response.contains("Cache-Control: no-store\r\n"));
    }

    #[test]
    fn handshake_rejects_bad_requests() {
        let ws = FakeSession::create(CarrierMode::WebSocket);
        let lanes = FakeSession::create(CarrierMode::WebSocketLanes);
        let protocol = protocol_for(0);

        let mut req = test_request(&protocol);
        req.method = "POST".to_owned();
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&protocol);
        req.body.push(1);
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&protocol);
        req.headers
            .push(("Authorization".to_owned(), "Bearer x".to_owned()));
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&protocol);
        remove_header(&mut req, "Sec-WebSocket-Key");
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&protocol);
        replace_header(&mut req, "Sec-WebSocket-Key", "c2hvcnQ=");
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&protocol);
        replace_header(&mut req, "Sec-WebSocket-Version", "8");
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&protocol);
        replace_header(&mut req, "Upgrade", "h2c");
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let req = test_request("chat");
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let req = test_request(&format!("{WS_PROTOCOL_PREFIX}short"));
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&protocol);
        req.headers
            .push(("Sec-WebSocket-Protocol".to_owned(), protocol.clone()));
        assert_eq!(
            validate_handshake(&req, 0, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let req = test_request(&protocol);
        assert_eq!(
            validate_handshake(&req, 17, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let lane_protocol = protocol_for(17);
        let req = test_request(&lane_protocol);
        assert_eq!(
            validate_handshake(&req, 17, ws.as_ref()).err(),
            Some(Fault::Protocol)
        );
        assert_eq!(validate_handshake(&req, 17, lanes.as_ref()).err(), None);

        let req = test_request(&protocol);
        assert_eq!(
            validate_handshake(&req, 0, lanes.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&lane_protocol);
        req.headers
            .push(("Sec-WebSocket-Protocol".to_owned(), lane_protocol));
        assert_eq!(
            validate_handshake(&req, 17, lanes.as_ref()).err(),
            Some(Fault::Protocol)
        );

        let mut req = test_request(&protocol);
        remove_header(&mut req, "Connection");
        remove_header(&mut req, "Upgrade");
        assert_eq!(validate_handshake(&req, 0, ws.as_ref()).err(), None);
    }

    #[test]
    fn rejected_handshake_writes_400_without_acquiring() {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        let protocol = protocol_for(0);
        let mut req = test_request(&protocol);
        remove_header(&mut req, "Sec-WebSocket-Key");
        let (server, mut client) = tcp_pair();
        let result = serve(server, &req, fake.as_ref(), 0, &TproxyLimits::default());
        assert_eq!(result, Err(Fault::Protocol));
        let head = read_http_head(&mut client);
        assert!(head.starts_with("HTTP/1.1 400 Bad Request\r\n"));
        let state = fake.lock();
        assert!(state.acquires.is_empty());
        assert_eq!(state.closes, 0);
    }

    #[test]
    fn acquire_failure_writes_404_without_release_or_close() {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        assert!(fake.acquire_ws(0));
        let protocol = protocol_for(0);
        let req = test_request(&protocol);
        let (server, mut client) = tcp_pair();
        let result = serve(server, &req, fake.as_ref(), 0, &TproxyLimits::default());
        assert_eq!(result, Err(Fault::Concurrent));
        let head = read_http_head(&mut client);
        assert!(head.starts_with("HTTP/1.1 404 Not Found\r\n"));
        let state = fake.lock();
        assert_eq!(state.acquires, vec![0u32, 0u32]);
        assert_eq!(state.closes, 0);
        assert!(state.releases.is_empty());
    }

    #[test]
    fn websocket_round_trip_echo_and_close() {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        fake.set_echo(true);
        let protocol = protocol_for(0);
        let (mut client, handle) =
            start_server(&fake, test_request(&protocol), 0, TproxyLimits::default());

        send_client_frame(&mut client, true, OP_BINARY, b"first");
        let first = read_server_frame(&mut client).expect("echo frame");
        assert!(first.fin);
        assert_eq!(first.opcode, OP_BINARY);
        assert_eq!(first.payload.as_slice(), b"first".as_slice());

        send_client_frame(&mut client, true, OP_BINARY, b"second");
        let second = read_server_frame(&mut client).expect("second echo frame");
        assert!(second.fin);
        assert_eq!(second.opcode, OP_BINARY);
        assert_eq!(second.payload.as_slice(), b"second".as_slice());

        let close_payload = 1000u16.to_be_bytes();
        send_client_frame(&mut client, true, OP_CLOSE, &close_payload);
        let close = read_server_frame(&mut client).expect("close reply");
        assert!(close.fin);
        assert_eq!(close.opcode, OP_CLOSE);
        assert_eq!(close.payload, close_payload.to_vec());

        assert_eq!(handle.join().expect("server thread"), Ok(()));
        let state = fake.lock();
        assert_eq!(state.acquires, vec![0u32]);
        assert!(state.releases.is_empty());
        assert_eq!(state.closes, 1);
        assert_eq!(state.max_poll_active, 1);
        assert_eq!(state.max_up_active, 1);
        assert_eq!(
            state.up,
            vec![
                (0u32, 1u64, b"first".to_vec()),
                (0u32, 2u64, b"second".to_vec()),
            ]
        );
    }

    #[test]
    fn fragmented_binary_with_interleaved_ping_is_assembled() {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        let protocol = protocol_for(0);
        let (mut client, handle) =
            start_server(&fake, test_request(&protocol), 0, TproxyLimits::default());

        let mut message = crate::relay_frame::encode(crate::relay_frame::OPEN, 7, &[]);
        message.extend_from_slice(&crate::relay_frame::encode(
            crate::relay_frame::DATA,
            7,
            b"fragmented!",
        ));

        let first_end = message.len() / 3;
        let second_end = message.len() * 2 / 3;
        send_client_frame(&mut client, false, OP_BINARY, &message[..first_end]);
        send_client_frame(&mut client, true, OP_PING, b"hello");
        let pong = read_server_frame(&mut client).expect("pong frame");
        assert!(pong.fin);
        assert_eq!(pong.opcode, OP_PONG);
        assert_eq!(pong.payload.as_slice(), b"hello".as_slice());

        send_client_frame(
            &mut client,
            false,
            OP_CONTINUATION,
            &message[first_end..second_end],
        );
        send_client_frame(&mut client, true, OP_CONTINUATION, &message[second_end..]);
        send_client_frame(&mut client, true, OP_CLOSE, &1000u16.to_be_bytes());
        let close = read_server_frame(&mut client).expect("close reply");
        assert_eq!(close.opcode, OP_CLOSE);

        assert_eq!(handle.join().expect("server thread"), Ok(()));
        let state = fake.lock();
        assert_eq!(state.up, vec![(0u32, 1u64, message)]);
        assert_eq!(state.max_poll_active, 1);
        assert_eq!(state.closes, 1);
    }

    #[test]
    fn writer_pings_empty_poll_and_sends_downlink() {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        fake.set_empty_polls(1);
        fake.lock().downlink.push_back((0, b"down".to_vec()));
        let protocol = protocol_for(0);
        let (mut client, handle) =
            start_server(&fake, test_request(&protocol), 0, TproxyLimits::default());

        let ping = read_server_frame(&mut client).expect("server ping");
        assert!(ping.fin);
        assert_eq!(ping.opcode, OP_PING);
        assert!(ping.payload.is_empty());
        send_client_frame(&mut client, true, OP_PONG, &ping.payload);

        let data = read_server_frame(&mut client).expect("downlink frame");
        assert!(data.fin);
        assert_eq!(data.opcode, OP_BINARY);
        assert_eq!(data.payload.as_slice(), b"down".as_slice());

        send_client_frame(&mut client, true, OP_CLOSE, &1000u16.to_be_bytes());
        let close = read_server_frame(&mut client).expect("close reply");
        assert_eq!(close.opcode, OP_CLOSE);
        assert_eq!(handle.join().expect("server thread"), Ok(()));
        let state = fake.lock();
        assert_eq!(state.closes, 1);
        assert_eq!(state.max_poll_active, 1);
    }

    #[test]
    fn websocket_lanes_are_independent_and_release_only_their_lane() {
        let fake = FakeSession::create(CarrierMode::WebSocketLanes);
        let lane17 = 17u32;
        let lane18 = 18u32;
        let (mut first, first_handle) = start_server(
            &fake,
            test_request(&protocol_for(lane17)),
            lane17,
            TproxyLimits::default(),
        );
        let (mut second, second_handle) = start_server(
            &fake,
            test_request(&protocol_for(lane18)),
            lane18,
            TproxyLimits::default(),
        );

        let (conflict_server, mut conflict_client) = tcp_pair();
        let conflict_req = test_request(&protocol_for(lane17));
        let conflict = serve(
            conflict_server,
            &conflict_req,
            fake.as_ref(),
            lane17,
            &TproxyLimits::default(),
        );
        assert_eq!(conflict, Err(Fault::Concurrent));
        assert!(read_http_head(&mut conflict_client).starts_with("HTTP/1.1 404 Not Found\r\n"));

        send_client_frame(&mut first, true, OP_BINARY, b"lane17");
        send_client_frame(&mut second, true, OP_BINARY, b"lane18");
        send_client_frame(&mut first, true, OP_CLOSE, &1000u16.to_be_bytes());
        let close = read_server_frame(&mut first).expect("lane close");
        assert_eq!(close.opcode, OP_CLOSE);
        assert_eq!(first_handle.join().expect("first thread"), Ok(()));
        assert!(!fake.lock().closed);
        assert!(!fake.lock().active_lanes.contains(&lane17));

        send_client_frame(&mut second, true, OP_BINARY, b"still independent");
        send_client_frame(&mut second, true, OP_CLOSE, &1000u16.to_be_bytes());
        let close2 = read_server_frame(&mut second).expect("second lane close");
        assert_eq!(close2.opcode, OP_CLOSE);
        assert_eq!(second_handle.join().expect("second thread"), Ok(()));

        let state = fake.lock();
        assert!(!state.closed);
        assert_eq!(state.closes, 0);
        assert_eq!(state.releases, vec![17u32, 18u32]);
        assert!(state.active_lanes.is_empty());
        let mut up = state.up.clone();
        up.sort_by_key(|(lane, sequence, _)| (*lane, *sequence));
        assert_eq!(
            up,
            vec![
                (17u32, 1u64, b"lane17".to_vec()),
                (18u32, 1u64, b"lane18".to_vec()),
                (18u32, 2u64, b"still independent".to_vec()),
            ]
        );
    }

    fn expect_close_after(
        limits: TproxyLimits,
        send: impl FnOnce(&mut TcpStream),
        expected_close: u16,
        expected_fault: Fault,
    ) {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        let protocol = protocol_for(0);
        let (mut client, handle) = start_server(&fake, test_request(&protocol), 0, limits);
        send(&mut client);
        let close = read_server_frame(&mut client).expect("server close frame");
        assert!(close.fin);
        assert_eq!(close.opcode, OP_CLOSE);
        assert_eq!(close.payload, expected_close.to_be_bytes().to_vec());
        assert_eq!(handle.join().expect("server thread"), Err(expected_fault));
        let state = fake.lock();
        assert_eq!(state.closes, 1);
        assert!(state.releases.is_empty());
    }

    #[test]
    fn protocol_violations_close_with_expected_codes() {
        expect_close_after(
            TproxyLimits::default(),
            |client| write_client_frame(client, true, 0, OP_BINARY, None, b"unmasked"),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| write_client_frame(client, true, 0x40, OP_BINARY, Some(MASK), b"rsv"),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| write_client_frame(client, true, 0, 0x03, Some(MASK), b""),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| send_client_frame(client, false, OP_PING, b"x"),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| send_client_frame(client, true, OP_PING, &[0u8; 126]),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| send_client_frame(client, true, OP_CONTINUATION, b"x"),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| send_client_frame(client, true, OP_BINARY, b""),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| {
                send_client_frame(client, false, OP_BINARY, b"a");
                send_client_frame(client, true, OP_BINARY, b"b");
            },
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| send_client_frame(client, true, OP_TEXT, b"text"),
            CLOSE_UNSUPPORTED,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| send_client_frame(client, true, OP_CLOSE, &[0x03]),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| send_client_frame(client, true, OP_CLOSE, &1005u16.to_be_bytes()),
            CLOSE_PROTOCOL,
            Fault::Protocol,
        );
        expect_close_after(
            TproxyLimits::default(),
            |client| send_client_frame(client, true, OP_CLOSE, &[0x03, 0xE8, 0xFF]),
            CLOSE_INVALID_DATA,
            Fault::Protocol,
        );
    }

    #[test]
    fn messages_above_max_body_bytes_are_rejected() {
        let limits = TproxyLimits {
            max_body_bytes: 16,
            ..TproxyLimits::default()
        };
        expect_close_after(
            limits,
            |client| {
                let header = [0x82u8, 0x80 | 17u8];
                client.write_all(&header).expect("write oversized header");
            },
            CLOSE_TOO_BIG,
            Fault::Limit,
        );

        let limits = TproxyLimits {
            max_body_bytes: 16,
            ..TproxyLimits::default()
        };
        expect_close_after(
            limits,
            |client| {
                send_client_frame(client, false, OP_BINARY, &[1u8; 10]);
                send_client_frame(client, true, OP_CONTINUATION, &[2u8; 7]);
            },
            CLOSE_TOO_BIG,
            Fault::Limit,
        );
    }

    #[test]
    fn close_without_status_is_echoed_empty() {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        let protocol = protocol_for(0);
        let (mut client, handle) =
            start_server(&fake, test_request(&protocol), 0, TproxyLimits::default());
        send_client_frame(&mut client, true, OP_CLOSE, &[]);
        let close = read_server_frame(&mut client).expect("close reply");
        assert!(close.fin);
        assert_eq!(close.opcode, OP_CLOSE);
        assert!(close.payload.is_empty());
        assert_eq!(handle.join().expect("server thread"), Ok(()));
        assert_eq!(fake.lock().closes, 1);
    }

    #[test]
    fn websocket_backpressure_waits_then_delivers_once() {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        fake.set_echo(true);
        fake.block_next_up();
        let protocol = protocol_for(0);
        let (mut client, handle) =
            start_server(&fake, test_request(&protocol), 0, TproxyLimits::default());
        let body = crate::relay_frame::encode(crate::relay_frame::OPEN, 9, &[]);

        send_client_frame(&mut client, true, OP_BINARY, &body);
        fake.wait_for_up_blocked();
        fake.release_up_block();

        let reply = read_server_frame(&mut client).expect("echo after backpressure");
        assert!(reply.fin);
        assert_eq!(reply.opcode, OP_BINARY);
        assert_eq!(reply.payload, body);
        send_client_frame(&mut client, true, OP_CLOSE, &1000u16.to_be_bytes());
        let close = read_server_frame(&mut client).expect("close reply");
        assert_eq!(close.opcode, OP_CLOSE);
        assert_eq!(handle.join().expect("server thread"), Ok(()));
        let state = fake.lock();
        assert_eq!(state.up, vec![(0u32, 1u64, body)]);
        assert_eq!(state.max_up_active, 1);
        assert_eq!(state.closes, 1);
    }

    #[test]
    fn websocket_backpressure_stops_on_close() {
        let fake = FakeSession::create(CarrierMode::WebSocket);
        fake.block_next_up();
        let protocol = protocol_for(0);
        let (mut client, handle) =
            start_server(&fake, test_request(&protocol), 0, TproxyLimits::default());
        let body = crate::relay_frame::encode(crate::relay_frame::OPEN, 10, &[]);

        send_client_frame(&mut client, true, OP_BINARY, &body);
        fake.wait_for_up_blocked();
        fake.close();

        let close = read_server_frame(&mut client).expect("close reply");
        assert!(close.fin);
        assert_eq!(close.opcode, OP_CLOSE);
        assert_eq!(close.payload, CLOSE_GOING_AWAY.to_be_bytes().to_vec());
        assert_eq!(handle.join().expect("server thread"), Err(Fault::Closed));
        assert!(fake.lock().up.is_empty());
    }
}
