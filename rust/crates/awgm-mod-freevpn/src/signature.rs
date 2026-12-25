// Adapted from payloadGen (MIT) — https://github.com/Sketchystan1/payloadGen
//! Сигнатуры `I1`: пакет, который туннель отправляет перед рукопожатием, чтобы его разговор
//! выглядел обычным QUIC, DNS или DTLS. Имя внутри пакета — всегда из [`RU_WHITELIST`].

use aes_gcm::aes::Aes128;
use aes_gcm::aes::cipher::BlockCipherEncrypt;
use aes_gcm::{Aes128Gcm, KeyInit, aead::AeadInOut};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::error::FreeVpnError;
use crate::warp::{AwgParams, fill_os_random, hex_encode};

/// Профили, для которых `I1` собирает модуль, — в порядке перебора маскировок. Первый —
/// умолчание настроек.
pub const GENERATED_PROFILES: [&str; 3] = ["quic_initial", "dns", "dtls"];

/// Имена, соединения с которыми провайдеры в России пропускают при любых ограничениях.
const RU_WHITELIST: [&str; 36] = [
    "gosuslugi.ru", "esia.gosuslugi.ru", "vk.com", "yandex.ru", "ya.ru",
    "sberbank.ru", "online.sberbank.ru", "tbank.ru", "vtb.ru", "alfabank.ru",
    "gazprombank.ru", "ozon.ru", "wildberries.ru", "mail.ru", "dzen.ru",
    "rutube.ru", "kinopoisk.ru", "avito.ru", "2gis.ru", "mos.ru",
    "nalog.ru", "rbc.ru", "ria.ru", "lenta.ru", "kp.ru",
    "hh.ru", "habr.com", "pikabu.ru", "ok.ru", "rustore.ru",
    "ivi.ru", "okko.tv", "mts.ru", "megafon.ru", "beeline.ru", "rostelecom.ru",
];

pub fn is_generated_profile(profile: &str) -> bool {
    GENERATED_PROFILES.contains(&profile)
}

/// Собирает `I1`, если профиль — генератор, а готовой сигнатуры нет. Готовая не трогается:
/// поиск и туннель обязаны идти с одной и той же.
pub fn ensure_signature(mut awg: AwgParams) -> Result<AwgParams, FreeVpnError> {
    if awg.i1.is_empty() && is_generated_profile(&awg.signature_profile) {
        awg.i1 = generate(&awg.signature_profile)?;
        for rest in [&mut awg.i2, &mut awg.i3, &mut awg.i4, &mut awg.i5] {
            rest.clear();
        }
    }
    Ok(awg)
}

fn generate(profile: &str) -> Result<String, FreeVpnError> {
    let host = pick(&RU_WHITELIST)?;
    match profile {
        "quic_initial" => Ok(tok_b(&quic_initial(host, &QuicSeed::random()?))),
        "dns" => Ok(dns(host, pick(&DNS_QUERY_TYPES)?)),
        "dtls" => Ok(dtls(host)),
        other => Err(FreeVpnError::InvalidInput(format!("неизвестный профиль сигнатуры {other:?}"))),
    }
}

fn os_random<const N: usize>() -> Result<[u8; N], FreeVpnError> {
    let mut buf = [0u8; N];
    fill_os_random(&mut buf)?;
    Ok(buf)
}

fn pick<T: Copy>(items: &[T]) -> Result<T, FreeVpnError> {
    Ok(items[u32::from_be_bytes(os_random()?) as usize % items.len()])
}

/// Один токен `<b 0x…>`.
fn tok_b(raw: &[u8]) -> String {
    format!("<b 0x{}>", hex_encode(raw))
}

/// Сборка пакета в сетевом порядке байт.
#[derive(Default)]
struct Wire(Vec<u8>);

impl Wire {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: usize) {
        self.0.extend_from_slice(&(v as u16).to_be_bytes());
    }
    fn u24(&mut self, v: usize) {
        self.0.extend_from_slice(&(v as u32).to_be_bytes()[1..]);
    }
    fn raw(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    /// RFC 9000 §16; значений от 2^30 в пакете нет.
    fn varint(&mut self, v: usize) {
        match v {
            0..0x40 => self.u8(v as u8),
            0x40..0x4000 => self.u16(v | 0x4000),
            _ => self.raw(&(v as u32 | 0x8000_0000).to_be_bytes()),
        }
    }
    fn u16_list(&mut self, items: &[u16]) {
        for v in items {
            self.raw(&v.to_be_bytes());
        }
    }
    /// Расширение TLS: `u16(type) u16(len) data`.
    fn ext(&mut self, typ: u16, data: &[u8]) {
        self.raw(&typ.to_be_bytes());
        self.u16(data.len());
        self.raw(data);
    }
}

const TLS_GROUPS: [u16; 3] = [0x001D, 0x0017, 0x0018];
const TLS_SIGNATURE_ALGORITHMS: [u16; 9] = [
    0x0403, 0x0804, 0x0401, 0x0503, 0x0805, 0x0501, 0x0806, 0x0601, 0x0807,
];

fn sni_data(host: &str) -> Vec<u8> {
    let mut w = Wire::default();
    w.u16(3 + host.len());
    w.u8(0);
    w.u16(host.len());
    w.raw(host.as_bytes());
    w.0
}

fn signature_algorithms_data() -> Vec<u8> {
    let mut w = Wire::default();
    w.u16(2 * TLS_SIGNATURE_ALGORITHMS.len());
    w.u16_list(&TLS_SIGNATURE_ALGORITHMS);
    w.0
}

const DNS_QUERY_TYPES: [u16; 3] = [1, 28, 65]; // A, AAAA, HTTPS

/// Запрос DNS: номер случаен в каждом рукопожатии (`<r 2>`), остальное постоянно.
fn dns(host: &str, qtype: u16) -> String {
    let mut w = Wire::default();
    // Обычный запрос с RD, один вопрос, одна дополнительная запись.
    w.u16_list(&[0x0100, 1, 0, 0, 1]);
    for label in host.split('.') {
        w.u8(label.len() as u8);
        w.raw(label.as_bytes());
    }
    w.u8(0);
    w.u16_list(&[qtype, 1]); // класс IN
    // OPT: корневое имя, тип 41, 1232 байта UDP, без флагов и данных.
    w.u8(0);
    w.u16_list(&[41, 1232, 0, 0, 0]);
    format!("<r 2>{}", tok_b(&w.0))
}

const DTLS_CIPHER_SUITES: [u16; 6] = [0xC02B, 0xC02F, 0xCCA9, 0xC02C, 0x009C, 0x009D];

/// DTLS 1.2 ClientHello, как у WebRTC. `random` (`<t><r 28>`) и `session_id` (`<r 32>`) случайны в
/// каждом рукопожатии; длины считаются по настоящему размеру, поэтому пакет разбирается.
fn dtls(host: &str) -> String {
    // Всё после `session_id`.
    let mut tail = Wire::default();
    tail.u8(0); // пустой cookie
    tail.u16(2 * DTLS_CIPHER_SUITES.len());
    tail.u16_list(&DTLS_CIPHER_SUITES);
    tail.raw(&[1, 0]); // без сжатия

    let mut groups = Wire::default();
    groups.u16(2 * TLS_GROUPS.len());
    groups.u16_list(&TLS_GROUPS);
    let mut exts = Wire::default();
    exts.ext(0x0000, &sni_data(host));
    exts.ext(0x000A, &groups.0);
    exts.ext(0x000B, &[0x01, 0x00]); // ec_point_formats: uncompressed
    exts.ext(0x000D, &signature_algorithms_data());
    exts.ext(0x000E, &[0x00, 0x02, 0x00, 0x01, 0x00]); // use_srtp: AES128_CM_HMAC_SHA1_80
    exts.ext(0x0017, &[]); // extended_master_secret
    tail.u16(exts.0.len());
    tail.raw(&exts.0);

    // client_version, random, длина session_id, session_id.
    let body_len = 2 + 32 + 1 + 32 + tail.0.len();
    let mut head = Wire::default();
    head.u8(0x16); // handshake
    head.u16(0xFEFD); // DTLS 1.2
    head.raw(&[0; 8]); // эпоха и номер записи
    head.u16(12 + body_len);
    head.u8(0x01); // client_hello
    head.u24(body_len);
    head.raw(&[0; 5]); // message_seq и fragment_offset
    head.u24(body_len);
    head.u16(0xFEFD); // client_version
    format!("{}<t><r 28>{}<r 32>{}", tok_b(&head.0), tok_b(&[32]), tok_b(&tail.0))
}

/// RFC 9000 §14.1: меньше Initial не бывает.
const QUIC_INITIAL_SIZE: usize = 1200;
const AEAD_TAG_LEN: usize = 16;
/// RFC 9001 §5.2.
const QUIC_V1_SALT: [u8; 20] = [
    0x38, 0x76, 0x2c, 0xf7, 0xf5, 0x59, 0x34, 0xb3, 0x4d, 0x17, 0x9a, 0xe6, 0xa4, 0xc8, 0x0c, 0xad,
    0xcc, 0xbb, 0x7f, 0x0a,
];
const GREASE: [u16; 16] = [
    0x0A0A, 0x1A1A, 0x2A2A, 0x3A3A, 0x4A4A, 0x5A5A, 0x6A6A, 0x7A7A, 0x8A8A, 0x9A9A, 0xAAAA, 0xBABA,
    0xCACA, 0xDADA, 0xEAEA, 0xFAFA,
];
const QUIC_CIPHER_SUITES: [u16; 3] = [0x1301, 0x1302, 0x1303];

/// Всё случайное в пакете QUIC Initial.
struct QuicSeed {
    dcid: [u8; 8],
    scid: [u8; 8],
    pn: [u8; 4],
    random: [u8; 32],
    key_share: [u8; 32],
    grease: [u16; 2],
}

impl QuicSeed {
    fn random() -> Result<Self, FreeVpnError> {
        let [a, b] = os_random::<2>()?.map(usize::from);
        let first = a % GREASE.len();
        // Второй GREASE обязан отличаться от первого.
        let second = (first + 1 + b % (GREASE.len() - 1)) % GREASE.len();
        Ok(Self {
            dcid: os_random()?,
            scid: os_random()?,
            pn: os_random()?,
            random: os_random()?,
            key_share: os_random()?,
            grease: [GREASE[first], GREASE[second]],
        })
    }
}

/// Зашифрованный QUIC v1 Initial ровно в [`QUIC_INITIAL_SIZE`] байт. Ключи Initial выводятся из
/// DCID, поэтому любой наблюдатель его расшифрует: внутри обязан лежать настоящий ClientHello.
fn quic_initial(host: &str, seed: &QuicSeed) -> Vec<u8> {
    let hello = quic_client_hello(host, seed);
    let mut frame = Wire::default();
    frame.u8(0x06); // CRYPTO
    frame.varint(0);
    frame.varint(hello.len());
    frame.raw(&hello);

    let mut header = Wire::default();
    header.u8(0xC0 | (seed.pn.len() as u8 - 1));
    header.raw(&1u32.to_be_bytes()); // QUIC v1
    header.u8(seed.dcid.len() as u8);
    header.raw(&seed.dcid);
    header.u8(seed.scid.len() as u8);
    header.raw(&seed.scid);
    header.varint(0); // токена нет
    // Поле длины при таком размере пакета — всегда два байта.
    let protected = QUIC_INITIAL_SIZE - header.0.len() - 2;
    header.varint(protected);
    let pn_off = header.0.len();
    header.raw(&seed.pn);

    // Остаток — нули, кадры PADDING.
    let mut payload = frame.0;
    payload.resize(protected - seed.pn.len() - AEAD_TAG_LEN, 0);

    let keys = InitialKeys::client(&seed.dcid);
    let mut nonce = keys.iv;
    for (n, p) in nonce[8..].iter_mut().zip(seed.pn) {
        *n ^= p;
    }
    let tag = Aes128Gcm::new(&keys.key.into())
        .encrypt_inout_detached(&nonce.into(), &header.0, payload.as_mut_slice().into())
        .expect("пакет в 1200 байт меньше предела AES-GCM");
    payload.extend_from_slice(&tag);

    // Номер занимает все 4 байта — образец начинается с первого байта шифротекста (§5.4.2).
    let mut mask: [u8; 16] = payload[..16].try_into().expect("16 байт");
    Aes128::new(&keys.hp.into()).encrypt_block((&mut mask).into());
    header.0[0] ^= mask[0] & 0x0F;
    for (b, m) in header.0[pn_off..].iter_mut().zip(&mask[1..]) {
        *b ^= m;
    }
    header.raw(&payload);
    header.0
}

/// Ключи клиентского Initial (RFC 9001 §5.2).
struct InitialKeys {
    key: [u8; 16],
    iv: [u8; 12],
    hp: [u8; 16],
}

impl InitialKeys {
    fn client(dcid: &[u8]) -> Self {
        let initial = Hkdf::<Sha256>::new(Some(&QUIC_V1_SALT), dcid);
        let secret: [u8; 32] = expand_label(&initial, "client in");
        let client = Hkdf::<Sha256>::from_prk(&secret).expect("32 байта — длина SHA-256");
        Self {
            key: expand_label(&client, "quic key"),
            iv: expand_label(&client, "quic iv"),
            hp: expand_label(&client, "quic hp"),
        }
    }
}

/// HKDF-Expand-Label из TLS 1.3 с пустым контекстом.
fn expand_label<const N: usize>(prk: &Hkdf<Sha256>, label: &str) -> [u8; N] {
    let mut info = Wire::default();
    info.u16(N);
    info.u8(6 + label.len() as u8);
    info.raw(b"tls13 ");
    info.raw(label.as_bytes());
    info.u8(0);
    let mut out = [0u8; N];
    prk.expand(&info.0, &mut out).expect("ключ не длиннее 8160 байт");
    out
}

/// До такой длины браузеры дополняют ClientHello.
const TLS_PADDING_TARGET: usize = 512;

/// TLS 1.3 ClientHello для HTTP/3. `legacy_session_id` пуст: QUIC-клиенту режим совместимости
/// запрещён (RFC 9001 §8.4).
fn quic_client_hello(host: &str, seed: &QuicSeed) -> Vec<u8> {
    let [grease, grease2] = seed.grease;

    let mut groups = Wire::default();
    groups.u16(2 * (1 + TLS_GROUPS.len()));
    groups.u16_list(&[grease]);
    groups.u16_list(&TLS_GROUPS);

    let mut versions = Wire::default();
    versions.u8(4);
    versions.u16_list(&[grease, 0x0304]);

    let public = PublicKey::from(&StaticSecret::from(seed.key_share));
    let mut share = Wire::default();
    share.u16_list(&[grease, 1]);
    share.u8(0);
    share.u16_list(&[0x001D, 32]);
    share.raw(public.as_bytes());
    let mut key_share = Wire::default();
    key_share.u16(share.0.len());
    key_share.raw(&share.0);

    let mut exts = Wire::default();
    exts.ext(grease, &[]);
    exts.ext(0x0000, &sni_data(host));
    exts.ext(0x000A, &groups.0);
    exts.ext(0x0010, &[0x00, 0x03, 0x02, b'h', b'3']); // ALPN
    exts.ext(0x0005, &[0x01, 0x00, 0x00, 0x00, 0x00]); // status_request
    exts.ext(0x000D, &signature_algorithms_data());
    exts.ext(0x0012, &[]); // signed_certificate_timestamp
    exts.ext(0x002B, &versions.0);
    exts.ext(0x0033, &key_share.0);
    exts.ext(0x002D, &[0x01, 0x01]); // psk_key_exchange_modes
    exts.ext(0x0039, &quic_transport_params(&seed.scid));
    exts.ext(0x001B, &[0x02, 0x00, 0x02]); // compress_certificate: brotli
    exts.ext(grease2, &[]);
    // 77 — оценка начала ClientHello, 4 — заголовок самого расширения padding.
    let pad = TLS_PADDING_TARGET.saturating_sub(77 + exts.0.len() + 4);
    exts.ext(0x0015, &vec![0; pad]);

    let mut body = Wire::default();
    body.u16(0x0303);
    body.raw(&seed.random);
    body.u8(0);
    body.u16(2 * (1 + QUIC_CIPHER_SUITES.len()));
    body.u16_list(&[grease]);
    body.u16_list(&QUIC_CIPHER_SUITES);
    body.raw(&[1, 0]); // без сжатия
    body.u16(exts.0.len());
    body.raw(&exts.0);

    let mut hello = Wire::default();
    hello.u8(0x01);
    hello.u24(body.0.len());
    hello.raw(&body.0);
    hello.0
}

fn quic_transport_params(scid: &[u8]) -> Vec<u8> {
    const VALUES: [(usize, usize); 11] = [
        (0x01, 30_000),     // max_idle_timeout
        (0x03, 1472),       // max_udp_payload_size
        (0x04, 15_728_640), // initial_max_data
        (0x05, 6_291_456),  // initial_max_stream_data_bidi_local
        (0x06, 6_291_456),  // initial_max_stream_data_bidi_remote
        (0x07, 6_291_456),  // initial_max_stream_data_uni
        (0x08, 100),        // initial_max_streams_bidi
        (0x09, 100),        // initial_max_streams_uni
        (0x0a, 3),          // ack_delay_exponent
        (0x0b, 25),         // max_ack_delay
        (0x0e, 8),          // active_connection_id_limit
    ];
    let mut w = Wire::default();
    for (id, value) in VALUES {
        if id == 0x0e {
            w.varint(0x0c); // disable_active_migration — без значения
            w.varint(0);
        }
        let mut v = Wire::default();
        v.varint(value);
        w.varint(id);
        w.varint(v.0.len());
        w.raw(&v.0);
    }
    w.varint(0x0f); // initial_source_connection_id
    w.varint(scid.len());
    w.raw(scid);
    w.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::warp::{MAX_SIGNATURE_CHARS, cps_to_raw, validate_awg_params};

    /// Разбор: каждый шаг обязан уложиться в остаток.
    struct Rd<'a>(&'a [u8]);

    impl<'a> Rd<'a> {
        fn take(&mut self, n: usize) -> &'a [u8] {
            let (head, rest) = self.0.split_at(n);
            self.0 = rest;
            head
        }
        fn num(&mut self, n: usize) -> usize {
            self.take(n).iter().fold(0, |a, b| a << 8 | usize::from(*b))
        }
        fn varint(&mut self) -> usize {
            let len = 1usize << (self.0[0] >> 6);
            self.num(len) & ((1usize << (8 * len - 2)) - 1)
        }
        fn sized(&mut self, n: usize) -> Rd<'a> {
            let len = self.num(n);
            Rd(self.take(len))
        }
        /// Расширения TLS до конца среза.
        fn exts(&mut self) -> Vec<(u16, &'a [u8])> {
            let mut out = Vec::new();
            while !self.0.is_empty() {
                let typ = self.num(2) as u16;
                out.push((typ, self.sized(2).0));
            }
            out
        }
    }

    fn sni_of(exts: &[(u16, &[u8])]) -> String {
        let mut sni = Rd(exts.iter().find(|(t, _)| *t == 0).expect("SNI").1).sized(2);
        assert_eq!(sni.num(1), 0);
        let host = sni.sized(2).0.to_vec();
        assert!(sni.0.is_empty());
        String::from_utf8(host).unwrap()
    }

    /// Снимает защиту Initial так, как это делает наблюдатель: зная только сам пакет.
    fn open_initial(pkt: &[u8]) -> Vec<u8> {
        let mut r = Rd(pkt);
        assert_eq!(r.num(1) & 0xF0, 0xC0, "длинный заголовок, Initial");
        assert_eq!(r.num(4), 1, "QUIC v1");
        let dcid = r.sized(1).0;
        let scid = r.sized(1).0;
        assert_eq!((dcid.len(), scid.len()), (8, 8));
        assert_eq!(r.varint(), 0, "токен");
        let len = r.varint();
        assert_eq!(len, r.0.len(), "длина обязана дойти до конца пакета");
        let pn_off = pkt.len() - len;

        let keys = InitialKeys::client(dcid);
        let mut mask: [u8; 16] = pkt[pn_off + 4..pn_off + 20].try_into().unwrap();
        Aes128::new(&keys.hp.into()).encrypt_block((&mut mask).into());
        let mut header = pkt[..pn_off + 4].to_vec();
        header[0] ^= mask[0] & 0x0F;
        assert_eq!(header[0], 0xC3, "зарезервированные биты — нули, номер — 4 байта");
        let mut nonce = keys.iv;
        for i in 0..4 {
            header[pn_off + i] ^= mask[1 + i];
            nonce[8 + i] ^= header[pn_off + i];
        }
        let (body, tag) = pkt[pn_off + 4..].split_at(len - 4 - 16);
        let mut body = body.to_vec();
        Aes128Gcm::new(&keys.key.into())
            .decrypt_inout_detached(
                &nonce.into(),
                &header,
                body.as_mut_slice().into(),
                tag.try_into().unwrap(),
            )
            .expect("пакет обязан расшифровываться ключами из DCID");
        body
    }

    /// Имя из ClientHello внутри расшифрованного Initial.
    fn quic_sni(pkt: &[u8]) -> String {
        let payload = open_initial(pkt);
        let mut r = Rd(&payload);
        assert_eq!((r.num(1), r.varint()), (0x06, 0), "CRYPTO со смещением 0");
        let len = r.varint();
        let mut hello = Rd(r.take(len));
        assert!(r.0.iter().all(|b| *b == 0), "остаток — PADDING");
        assert_eq!(hello.num(1), 1);
        let mut body = hello.sized(3);
        assert!(hello.0.is_empty());
        assert_eq!(body.num(2), 0x0303);
        body.take(32);
        assert_eq!(body.num(1), 0, "session_id");
        let suites = body.sized(2).0;
        assert_eq!(suites[2..], [0x13, 0x01, 0x13, 0x02, 0x13, 0x03]);
        assert_eq!(body.sized(1).0, [0]);
        let exts = body.sized(2).exts();
        assert!(body.0.is_empty());
        let find = |t: u16| exts.iter().find(|(x, _)| *x == t).expect("расширение").1;
        assert_eq!(find(0x0010), [0, 3, 2, b'h', b'3']);
        assert!(!find(0x0039).is_empty(), "без параметров транспорта это не QUIC");
        assert_ne!(exts[0].0, exts[exts.len() - 2].0, "GREASE различаются");
        assert_eq!(exts.len(), 14);
        sni_of(&exts)
    }

    fn raw_of(spec: &str) -> Vec<u8> {
        cps_to_raw(spec, 0x5566_7788, |b| b.fill(0xEE)).unwrap()
    }

    // RFC 9001 A.1.
    #[test]
    fn initial_keys_match_rfc9001_vector() {
        let k = InitialKeys::client(&[0x83, 0x94, 0xc8, 0xf0, 0x3e, 0x51, 0x57, 0x08]);
        assert_eq!(hex_encode(&k.key), "1f369613dd76d5467730efcbe3b1a22d");
        assert_eq!(hex_encode(&k.iv), "fa044b2f42a3fd3b46fb255c");
        assert_eq!(hex_encode(&k.hp), "9f50449e04a0e810283a1e9933adedd2");
    }

    /// Байт в байт с генератором 2.x (`internal/signature`) на тех же случайных числах.
    #[test]
    fn quic_initial_matches_go_reference() {
        use sha2::Digest;
        let run = |base: u8| std::array::from_fn(|i| base + i as u8);
        let pkt = quic_initial(
            "gosuslugi.ru",
            &QuicSeed {
                dcid: std::array::from_fn(|i| 0x10 + i as u8),
                scid: std::array::from_fn(|i| 0x20 + i as u8),
                pn: std::array::from_fn(|i| 0x30 + i as u8),
                random: run(0x40),
                key_share: [7; 32],
                grease: [GREASE[1], GREASE[14]],
            },
        );
        assert_eq!(quic_sni(&pkt), "gosuslugi.ru");
        assert_eq!(
            hex_encode(&Sha256::digest(&pkt)),
            "a2d6d98c5a35a52f9151d212785235e153cf69f78eb2241330af094eb92e551c"
        );
    }

    /// Строки сняты с генератора 2.x.
    #[test]
    fn dns_and_dtls_match_go_reference() {
        assert_eq!(dns("online.sberbank.ru", 65), 
            "<r 2><b 0x01000001000000000001066f6e6c696e65087362657262616e6b027275000041000100002904d0000000000000>"
        );
        assert_eq!(dns("online.sberbank.ru", 1), 
            "<r 2><b 0x01000001000000000001066f6e6c696e65087362657262616e6b027275000001000100002904d0000000000000>"
        );
        assert_eq!(dtls("gosuslugi.ru"), 
            "<b 0x16fefd000000000000000000ae010000a200000000000000a2fefd><t><r 28><b 0x20><r 32><b 0x00000cc02bc02fcca9c02c009c009d0100004c00000011000f00000c676f7375736c7567692e7275000a00080006001d00170018000b00020100000d00140012040308040401050308050501080606010807000e0005000200010000170000>"
        );
    }

    #[test]
    fn every_whitelisted_name_yields_a_valid_packet() {
        for host in RU_WHITELIST {
            let quic = quic_initial(host, &QuicSeed::random().unwrap());
            assert_eq!(quic.len(), QUIC_INITIAL_SIZE, "{host}");
            assert_eq!(quic_sni(&quic), host);

            let query = raw_of(&dns(host, 28));
            let mut r = Rd(&query);
            assert_eq!(r.num(2), 0xEEEE, "номер запроса случаен");
            assert_eq!([0; 5].map(|_| r.num(2)), [0x0100, 1, 0, 0, 1]);
            let mut labels = Vec::new();
            loop {
                let label = r.sized(1).0;
                if label.is_empty() {
                    break;
                }
                labels.push(String::from_utf8(label.to_vec()).unwrap());
            }
            assert_eq!(labels.join("."), host);
            assert_eq!((r.num(2), r.num(2)), (28, 1));
            assert_eq!((r.num(1), r.num(2), r.num(2), r.num(4), r.num(2)), (0, 41, 1232, 0, 0));
            assert!(r.0.is_empty());

            let hello = raw_of(&dtls(host));
            let mut r = Rd(&hello);
            assert_eq!((r.num(1), r.num(2), r.num(8)), (0x16, 0xFEFD, 0));
            let mut rec = r.sized(2);
            assert!(r.0.is_empty());
            assert_eq!(rec.num(1), 1);
            let len = rec.num(3);
            assert_eq!((rec.num(2), rec.num(3), rec.num(3)), (0, 0, len));
            assert_eq!(rec.0.len(), len);
            assert_eq!(rec.num(2), 0xFEFD);
            assert_eq!(rec.num(4), 0x5566_7788, "время в random");
            assert_eq!(rec.take(28), [0xEE; 28]);
            assert_eq!(rec.sized(1).0, [0xEE; 32], "session_id");
            assert!(rec.sized(1).0.is_empty(), "cookie");
            assert_eq!(rec.sized(2).0.len(), 12);
            assert_eq!(rec.sized(1).0, [0]);
            assert_eq!(sni_of(&rec.sized(2).exts()), host);
            assert!(rec.0.is_empty());
        }
    }

    #[test]
    fn ensure_fills_only_an_empty_generated_signature() {
        for profile in GENERATED_PROFILES {
            let empty = AwgParams {
                signature_profile: profile.to_owned(),
                ..AwgParams::default()
            };
            let a = ensure_signature(empty.clone()).unwrap();
            let sizes = [&a.i1, &a.i2, &a.i3, &a.i4, &a.i5].map(|s| s.len());
            assert!(sizes[0] > 0 && sizes[1..] == [0; 4], "{profile}: {sizes:?}");
            assert!(sizes[0] <= MAX_SIGNATURE_CHARS);
            assert_eq!(validate_awg_params(a.clone()).unwrap(), a, "{profile}");
            assert_eq!(ensure_signature(a.clone()).unwrap(), a, "{profile}: готовая не меняется");
        }
        for profile in ["none", "custom"] {
            let awg = AwgParams {
                signature_profile: profile.to_owned(),
                ..AwgParams::default()
            };
            assert_eq!(ensure_signature(awg.clone()).unwrap(), awg);
        }
        let quic = || {
            ensure_signature(AwgParams {
                signature_profile: "quic_initial".to_owned(),
                ..AwgParams::default()
            })
            .unwrap()
            .i1
        };
        assert_ne!(quic(), quic(), "две сигнатуры подряд обязаны различаться");
    }
}
