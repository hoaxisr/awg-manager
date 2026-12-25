//! Бинарный формат кадров веб-прокси, совместимый с Go `tproxy/frame`.

use crate::relay_types::Fault;

/// Размер заголовка кадра в байтах.
pub const HEADER_SIZE: usize = 8;
/// Максимальный размер полезной нагрузки одного кадра.
pub const MAX_PAYLOAD: usize = 1024 * 1024;
/// Начальное окно потока.
pub const INITIAL_STREAM_WINDOW: u32 = 4 * 1024 * 1024;
/// Размер порции данных потока.
pub const DATA_CHUNK: usize = 64 * 1024;
/// Максимальный 24-битный идентификатор потока.
pub const MAX_STREAM_ID: u32 = 0x00ff_ffff;
/// Максимальное число кадров в одном пакете.
pub const MAX_BATCH_FRAMES: usize = 4096;

/// Кадр открытия потока.
pub const OPEN: u8 = 0x01;
/// Кадр данных потока.
pub const DATA: u8 = 0x02;
/// Кадр закрытия потока.
pub const CLOSE: u8 = 0x03;
/// Кадр изменения окна потока.
pub const WINDOW: u8 = 0x04;
/// Кадр проверки соединения.
pub const PING: u8 = 0x05;
/// Ответ на проверку соединения.
pub const PONG: u8 = 0x06;
/// Кадр приветствия клиента.
pub const HELLO: u8 = 0x10;
/// Кадр подтверждения сессии.
pub const WELCOME: u8 = 0x11;
/// Кадр завершения сессии.
pub const BYE: u8 = 0x1f;

/// Разобранный кадр.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Тип кадра.
    pub kind: u8,
    /// Идентификатор потока (24 бита в заголовке).
    pub stream_id: u32,
    /// Полезная нагрузка.
    pub payload: Vec<u8>,
}

/// Кодирует кадр в заголовок из 8 байт и полезную нагрузку.
///
/// Паникует при `id > MAX_STREAM_ID`, как Go-реализация.
pub fn encode(kind: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    assert!(id <= MAX_STREAM_ID, "stream id exceeds 24 bits");
    let length = u32::try_from(payload.len()).expect("frame payload exceeds u32");
    let total = HEADER_SIZE
        .checked_add(payload.len())
        .expect("frame size overflow");
    let mut result = Vec::with_capacity(total);
    result.push(kind);
    result.push((id >> 16) as u8);
    result.push((id >> 8) as u8);
    result.push(id as u8);
    result.extend_from_slice(&length.to_be_bytes());
    result.extend_from_slice(payload);
    result
}

/// Разбирает последовательность кадров целиком.
///
/// `max_payload`, равный нулю или превышающий `MAX_PAYLOAD`, заменяется на
/// `MAX_PAYLOAD`, как в Go. Неполный кадр и пустой пакет — `Protocol`;
/// превышение лимита полезной нагрузки или числа кадров — `Limit`.
pub fn parse_all(input: &[u8], max_payload: usize) -> Result<Vec<Frame>, Fault> {
    let max_payload = if max_payload == 0 || max_payload > MAX_PAYLOAD {
        MAX_PAYLOAD
    } else {
        max_payload
    };
    let mut frames = Vec::with_capacity(4);
    let mut rest = input;
    while !rest.is_empty() {
        if frames.len() == MAX_BATCH_FRAMES {
            return Err(Fault::Limit);
        }
        if rest.len() < HEADER_SIZE {
            return Err(Fault::Protocol);
        }
        let length = u64::from(u32::from_be_bytes([rest[4], rest[5], rest[6], rest[7]]));
        if length > max_payload as u64 {
            return Err(Fault::Limit);
        }
        // length <= MAX_PAYLOAD = 1 MiB, so this addition and cast cannot overflow.
        let full = (HEADER_SIZE as u64) + length;
        if full > rest.len() as u64 {
            return Err(Fault::Protocol);
        }
        let full = full as usize;
        let stream_id = (u32::from(rest[1]) << 16) | (u32::from(rest[2]) << 8) | u32::from(rest[3]);
        frames.push(Frame {
            kind: rest[0],
            stream_id,
            payload: rest[HEADER_SIZE..full].to_vec(),
        });
        rest = &rest[full..];
    }
    if frames.is_empty() {
        return Err(Fault::Protocol);
    }
    Ok(frames)
}

/// Проверяет, что вход содержит ровно один корректный кадр `HELLO` версии 1.
pub fn parse_hello(input: &[u8]) -> Result<(), Fault> {
    let frames = parse_all(input, MAX_PAYLOAD)?;
    if frames.len() != 1 {
        return Err(Fault::Protocol);
    }
    let value = &frames[0];
    if value.kind != HELLO
        || value.stream_id != 0
        || value.payload.len() != 1
        || value.payload[0] != 1
    {
        return Err(Fault::Protocol);
    }
    Ok(())
}

/// Читает ненулевую величину окна из четырёхбайтной полезной нагрузки.
pub fn window_amount(payload: &[u8]) -> Result<u32, Fault> {
    let bytes: [u8; 4] = payload.try_into().map_err(|_| Fault::Protocol)?;
    let value = u32::from_be_bytes(bytes);
    if value == 0 {
        return Err(Fault::Protocol);
    }
    Ok(value)
}

/// Проверяет форму кадра, отправленного клиентом на релей.
pub fn validate_client_shape(f: &Frame) -> Result<(), Fault> {
    if f.stream_id == 0 {
        if f.kind != PONG || f.payload.len() > 64 {
            return Err(Fault::Protocol);
        }
        return Ok(());
    }
    match f.kind {
        OPEN | CLOSE => {
            if !f.payload.is_empty() {
                return Err(Fault::Protocol);
            }
        }
        DATA => {
            if f.payload.is_empty() {
                return Err(Fault::Protocol);
            }
        }
        WINDOW => {
            window_amount(&f.payload)?;
        }
        _ => return Err(Fault::Protocol),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_matches_go_wire_layout() {
        assert_eq!(
            encode(OPEN, MAX_STREAM_ID, &[]),
            vec![0x01, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00]
        );
        assert_eq!(
            encode(DATA, 7, b"payload"),
            vec![
                0x02, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x07, b'p', b'a', b'y', b'l', b'o', b'a',
                b'd'
            ]
        );
        assert_eq!(HELLO, 0x10);
        assert_eq!(WELCOME, 0x11);
        assert_eq!(BYE, 0x1f);
    }

    #[test]
    #[should_panic(expected = "stream id exceeds 24 bits")]
    fn encode_rejects_stream_id_above_24_bits() {
        let _ = encode(DATA, MAX_STREAM_ID + 1, &[]);
    }

    #[test]
    fn round_trip_multiple_frames() {
        let mut input = encode(OPEN, MAX_STREAM_ID, &[]);
        input.extend_from_slice(&encode(DATA, 7, b"payload"));
        let frames = parse_all(&input, MAX_PAYLOAD).expect("valid frames");
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].kind, OPEN);
        assert_eq!(frames[0].stream_id, MAX_STREAM_ID);
        assert!(frames[0].payload.is_empty());
        assert_eq!(frames[1].stream_id, 7);
        assert_eq!(frames[1].payload, b"payload");
    }

    #[test]
    fn parse_all_rejects_incomplete_oversized_and_empty() {
        let frame = encode(DATA, 1, b"x");
        assert_eq!(
            parse_all(&frame[..7], MAX_PAYLOAD).unwrap_err(),
            Fault::Protocol
        );
        assert_eq!(
            parse_all(&frame[..8], MAX_PAYLOAD).unwrap_err(),
            Fault::Protocol
        );
        assert_eq!(parse_all(&[], MAX_PAYLOAD).unwrap_err(), Fault::Protocol);
        assert_eq!(
            parse_all(&encode(DATA, 1, b"xx"), 1).unwrap_err(),
            Fault::Limit
        );
        // Лимит <= 0 заменяется на MAX_PAYLOAD.
        let small = encode(DATA, 1, b"xx");
        assert_eq!(parse_all(&small, 0).expect("fallback limit").len(), 1);
    }

    #[test]
    fn parse_all_handles_large_declared_length_safely() {
        let input = [DATA, 0, 0, 1, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(parse_all(&input, MAX_PAYLOAD).unwrap_err(), Fault::Limit);
        let short = [DATA, 0, 0, 1, 0, 0, 0, 2, b'x'];
        assert_eq!(parse_all(&short, MAX_PAYLOAD).unwrap_err(), Fault::Protocol);
    }

    #[test]
    fn parse_all_enforces_batch_frame_limit() {
        let one = encode(CLOSE, 1, &[]);
        let mut at_limit = Vec::new();
        for _ in 0..MAX_BATCH_FRAMES {
            at_limit.extend_from_slice(&one);
        }
        assert_eq!(
            parse_all(&at_limit, MAX_PAYLOAD)
                .expect("limit batch")
                .len(),
            MAX_BATCH_FRAMES
        );
        at_limit.extend_from_slice(&one);
        assert_eq!(parse_all(&at_limit, MAX_PAYLOAD).unwrap_err(), Fault::Limit);
    }

    #[test]
    fn hello_validation_matches_go() {
        assert!(parse_hello(&encode(HELLO, 0, &[1])).is_ok());
        assert!(parse_hello(&encode(HELLO, 0, &[2])).is_err());
        assert!(parse_hello(&encode(HELLO, 1, &[1])).is_err());
        assert!(parse_hello(&encode(HELLO, 0, &[])).is_err());
        assert!(parse_hello(&encode(HELLO, 0, &[1, 0])).is_err());
        assert!(parse_hello(&encode(PING, 0, &[1])).is_err());
        let mut two = encode(HELLO, 0, &[1]);
        two.extend_from_slice(&encode(HELLO, 0, &[1]));
        assert_eq!(parse_hello(&two).unwrap_err(), Fault::Protocol);
        assert_eq!(parse_hello(&[]).unwrap_err(), Fault::Protocol);
    }

    #[test]
    fn window_amount_requires_four_nonzero_bytes() {
        assert_eq!(window_amount(&[0, 0, 0, 5]).unwrap(), 5);
        assert_eq!(window_amount(&[0x80, 0, 0, 0]).unwrap(), 0x8000_0000);
        assert!(window_amount(&[0, 0, 0, 0]).is_err());
        assert!(window_amount(&[0, 0, 1]).is_err());
        assert!(window_amount(&[0, 0, 0, 1, 0]).is_err());
    }

    #[test]
    fn client_shape_validation() {
        let frame = |kind, stream_id, payload: &[u8]| Frame {
            kind,
            stream_id,
            payload: payload.to_vec(),
        };

        assert!(validate_client_shape(&frame(PONG, 0, &[])).is_ok());
        assert!(validate_client_shape(&frame(PONG, 0, &[0; 64])).is_ok());
        assert!(validate_client_shape(&frame(PONG, 0, &[0; 65])).is_err());
        assert!(validate_client_shape(&frame(PING, 0, &[])).is_err());
        assert!(validate_client_shape(&frame(PING, 1, &[])).is_err());
        assert!(validate_client_shape(&frame(OPEN, 1, &[])).is_ok());
        assert!(validate_client_shape(&frame(OPEN, 1, &[1])).is_err());
        assert!(validate_client_shape(&frame(CLOSE, 1, &[])).is_ok());
        assert!(validate_client_shape(&frame(CLOSE, 1, &[1])).is_err());
        assert!(validate_client_shape(&frame(DATA, 1, &[1])).is_ok());
        assert!(validate_client_shape(&frame(DATA, 1, &[])).is_err());
        assert!(validate_client_shape(&frame(WINDOW, 1, &[0, 0, 0, 1])).is_ok());
        assert!(validate_client_shape(&frame(WINDOW, 1, &[0, 0, 0, 0])).is_err());
        assert!(validate_client_shape(&frame(WINDOW, 1, &[0, 0, 1])).is_err());
        assert!(validate_client_shape(&frame(HELLO, 1, &[1])).is_err());
        assert!(validate_client_shape(&frame(WELCOME, 1, &[])).is_err());
        assert!(validate_client_shape(&frame(0x7f, 1, &[])).is_err());
    }
}
