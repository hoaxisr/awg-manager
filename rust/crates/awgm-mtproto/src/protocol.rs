//! Протокол Telegram MTProto: Fake-TLS (ClientHello/ServerHello + X25519 + антиповтор)
//! и `obfuscated2` (прямой и локальный raw/web) поверх [`crate::aes_ctr::Aes256Ctr`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{KeyInit, Mac, SimpleHmac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use zeroize::{Zeroize, Zeroizing};

use crate::aes_ctr::Aes256Ctr;
use crate::egress::{Outbound, ProxyStream};
use crate::guard::{ClientLease, ClientSpec, ConnKind, ServerClientGuard, normalize_client_id};
use crate::util::{
    IdleTracker, TargetAddr, cancel_or_timeout, decode_hex, link_cancellation, wait_idle_expired,
    write_all_vectored,
};

type HmacSha256 = SimpleHmac<Sha256>;

pub const CONN_TYPE_SECURE: [u8; 4] = [0xdd, 0xdd, 0xdd, 0xdd];
pub const CONN_TYPE_INTERMEDIATE: [u8; 4] = [0xee, 0xee, 0xee, 0xee];
pub const CONN_TYPE_ABRIDGED: [u8; 4] = [0xef, 0xef, 0xef, 0xef];

const TLS_RECORD_HEADER_LEN: usize = 5;
const TLS_TYPE_CHANGE_CIPHER_SPEC: u8 = 0x14;
const TLS_TYPE_ALERT: u8 = 0x15;
const TLS_TYPE_HANDSHAKE: u8 = 0x16;
const TLS_TYPE_APPLICATION_DATA: u8 = 0x17;
const TLS_MAX_RECORD_PAYLOAD: usize = 16 * 1024;
const TLS_MIN_CLIENT_HELLO_PAYLOAD: usize = 39;
const MAX_CONSECUTIVE_NON_DATA_TLS_RECORDS: usize = 16;
const FAKE_TLS_TIMESTAMP_TOLERANCE_SECS: u64 = 300;

#[cfg(target_pointer_width = "32")]
const REPLAY_CACHE_CAPACITY: usize = 1024;
#[cfg(not(target_pointer_width = "32"))]
const REPLAY_CACHE_CAPACITY: usize = 4096;

#[cfg(target_pointer_width = "32")]
const MAX_CONCURRENT_CONNS: usize = 128;
#[cfg(not(target_pointer_width = "32"))]
const MAX_CONCURRENT_CONNS: usize = 1024;

#[cfg(target_pointer_width = "32")]
const MAX_PREAUTH_HANDSHAKES: usize = 32;
#[cfg(not(target_pointer_width = "32"))]
const MAX_PREAUTH_HANDSHAKES: usize = 128;

#[cfg(target_pointer_width = "32")]
const MAX_CONCURRENT_FALLBACKS: usize = 16;
#[cfg(not(target_pointer_width = "32"))]
const MAX_CONCURRENT_FALLBACKS: usize = 32;

const RELAY_BUF_SIZE: usize = 16 * 1024;
/// Ограничение буферов loopback TCP-сокета (`#1443`, `internal/proxyutil/loopback.go`).
const LOOPBACK_TCP_BUF_BYTES: libc::c_int = 128 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const DC_DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const RELAY_WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const HALF_CLOSE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const TCP_RELAY_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const FALLBACK_MAX_DURATION: Duration = Duration::from_secs(30);

fn is_transient_accept_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
    )
}

/// Производственные адреса дата-центров Telegram (приоритет IPv4, запас IPv6;
/// совпадает с `AYastrebov/mtg/v2/essentials/addresses.go`, включая CDN DC 203).
pub fn default_telegram_dc_addrs(dc: u16) -> &'static [&'static str] {
    match dc {
        1 => &["149.154.175.50:443", "[2001:b28:f23d:f001::a]:443"],
        2 => &[
            "149.154.167.51:443",
            "95.161.76.100:443",
            "[2001:67c:4e8:f002::a]:443",
        ],
        3 => &["149.154.175.100:443", "[2001:b28:f23d:f003::a]:443"],
        4 => &["149.154.167.91:443", "[2001:67c:4e8:f004::a]:443"],
        5 => &[
            "149.154.171.5:443",
            "91.108.56.130:443",
            "[2001:b28:f23f:f005::a]:443",
        ],
        203 => &["91.105.192.100:443", "[2a0a:f280:203:a:5000::100]:443"],
        _ => &[
            "149.154.167.51:443",
            "95.161.76.100:443",
            "[2001:67c:4e8:f002::a]:443",
        ],
    }
}

/// Авторизованный пользователь MTProto-прокси (ключ затирается при `Drop` и скрыт в `Debug`).
#[derive(Clone, Eq)]
pub struct TelegramUserSpec {
    pub id: String,
    pub secret_key: [u8; 16],
    pub allow_mtproto: bool,
    pub allow_web: bool,
    pub max_ips: u32,
}

impl fmt::Debug for TelegramUserSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramUserSpec")
            .field("id", &self.id)
            .field("secret_key", &"[REDACTED]")
            .field("allow_mtproto", &self.allow_mtproto)
            .field("allow_web", &self.allow_web)
            .field("max_ips", &self.max_ips)
            .finish()
    }
}

impl PartialEq for TelegramUserSpec {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && bool::from(self.secret_key.ct_eq(&other.secret_key))
            && self.allow_mtproto == other.allow_mtproto
            && self.allow_web == other.allow_web
            && self.max_ips == other.max_ips
    }
}

impl Drop for TelegramUserSpec {
    fn drop(&mut self) {
        self.secret_key.zeroize();
    }
}

impl TelegramUserSpec {
    /// Разбирает hex-секрет: `32` hex, `dd`+`32` hex или `ee`+`32` hex+домен.
    pub fn parse_secret_key(raw_hex: &str) -> Result<[u8; 16], &'static str> {
        let s = raw_hex.trim();
        let bytes = Zeroizing::new(decode_hex(s).ok_or("invalid_secret")?);
        let key_slice = match bytes.len() {
            16 => &bytes[0..16],
            17 if bytes[0] == 0xdd => &bytes[1..17],
            n if n >= 17 && bytes[0] == 0xee => &bytes[1..17],
            _ => return Err("invalid_secret"),
        };
        let mut key = [0u8; 16];
        key.copy_from_slice(key_slice);
        Ok(key)
    }
}

#[derive(Debug, Clone)]
pub struct TelegramProxyConfig {
    pub tls_domain: String,
    pub dc_overrides: HashMap<u16, Vec<String>>,
    pub users: Vec<TelegramUserSpec>,
}

/// Разобранное 64-байтное клиентское рукопожатие `obfuscated2`.
pub struct ParsedObfuscated2 {
    pub user_id: String,
    pub secret_key: Zeroizing<[u8; 16]>,
    pub conn_type: [u8; 4],
    pub dc_bytes: [u8; 2],
    pub dc: u16,
    pub recv_cipher: Aes256Ctr,
    pub send_cipher: Aes256Ctr,
}

/// Проверяет 64-байтный кадр `obfuscated2` по кандидатам `(user_id, secret_key)`.
pub fn parse_obfuscated2_frame<'a, I>(frame: &[u8; 64], candidates: I) -> Option<ParsedObfuscated2>
where
    I: IntoIterator<Item = (&'a str, &'a [u8; 16])>,
{
    for (user_id, secret_key) in candidates {
        let mut h = Sha256::new();
        h.update(&frame[8..40]);
        h.update(secret_key);
        let mut recv_key: [u8; 32] = h.finalize().into();
        let recv_cipher_res = Aes256Ctr::new_from_slices(&recv_key, &frame[40..56]);
        recv_key.zeroize();
        let mut recv_cipher = recv_cipher_res.ok()?;

        let mut dec = Zeroizing::new(*frame);
        recv_cipher.apply_keystream(&mut *dec);

        let conn_type: [u8; 4] = [dec[56], dec[57], dec[58], dec[59]];
        let is_secure = bool::from(conn_type.ct_eq(&CONN_TYPE_SECURE));
        let is_interm = bool::from(conn_type.ct_eq(&CONN_TYPE_INTERMEDIATE));
        let is_abridg = bool::from(conn_type.ct_eq(&CONN_TYPE_ABRIDGED));
        if !is_secure && !is_interm && !is_abridg {
            continue;
        }

        let mut rev = Zeroizing::new([0u8; 48]);
        rev.copy_from_slice(&frame[8..56]);
        rev.reverse();

        let mut sh = Sha256::new();
        sh.update(&rev[0..32]);
        sh.update(secret_key);
        let mut send_key: [u8; 32] = sh.finalize().into();
        let send_cipher_res = Aes256Ctr::new_from_slices(&send_key, &rev[32..48]);
        send_key.zeroize();
        let send_cipher = send_cipher_res.ok()?;

        let dc_bytes = [dec[60], dec[61]];
        let dc_raw = i16::from_le_bytes(dc_bytes);
        let dc = match dc_raw.unsigned_abs() {
            0 => 2,
            d => d,
        };

        return Some(ParsedObfuscated2 {
            user_id: user_id.to_owned(),
            secret_key: Zeroizing::new(*secret_key),
            conn_type,
            dc_bytes,
            dc,
            recv_cipher,
            send_cipher,
        });
    }
    None
}

/// Строит исходящий 64-байтный заголовок `obfuscated2` к Telegram DC без запрещённых префиксов (`B39`).
pub fn build_dc_obfuscated2_handshake(
    conn_type: [u8; 4],
    dc_bytes: [u8; 2],
) -> Result<([u8; 64], Aes256Ctr, Aes256Ctr), String> {
    let mut hs = [0u8; 64];
    loop {
        getrandom::getrandom(&mut hs).map_err(|e| format!("getrandom: {e}"))?;
        if hs[0] == 0xef {
            continue;
        }
        let first4 = u32::from_le_bytes([hs[0], hs[1], hs[2], hs[3]]);
        if matches!(
            first4,
            0x4441_4548
                | 0x5453_4f50
                | 0x2054_4547
                | 0x4954_504f
                | 0x0201_0316
                | 0xdddd_dddd
                | 0xeeee_eeee
        ) {
            continue;
        }
        if (hs[4] | hs[5] | hs[6] | hs[7]) == 0 {
            continue;
        }
        hs[56..60].copy_from_slice(&conn_type);
        hs[60..62].copy_from_slice(&dc_bytes);
        break;
    }

    let mut orig_prefix = Zeroizing::new([0u8; 56]);
    orig_prefix.copy_from_slice(&hs[0..56]);

    let mut send_cipher = Aes256Ctr::new_from_slices(&orig_prefix[8..40], &orig_prefix[40..56])
        .map_err(|e| format!("шифр отправки DC: {e}"))?;

    let mut rev = Zeroizing::new([0u8; 48]);
    rev.copy_from_slice(&orig_prefix[8..56]);
    rev.reverse();
    let recv_cipher = Aes256Ctr::new_from_slices(&rev[0..32], &rev[32..48])
        .map_err(|e| format!("шифр приёма DC: {e}"))?;

    send_cipher.apply_keystream(&mut hs);
    hs[0..56].copy_from_slice(&*orig_prefix);
    Ok((hs, send_cipher, recv_cipher))
}

#[derive(Clone)]
pub struct ParsedFakeTlsHello {
    pub user_id: String,
    pub secret_key: [u8; 16],
    pub client_random: [u8; 32],
    pub replay_key: [u8; 28],
    pub session_id: Vec<u8>,
}

impl fmt::Debug for ParsedFakeTlsHello {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedFakeTlsHello")
            .field("user_id", &self.user_id)
            .field("secret_key", &"[REDACTED]")
            .field("client_random", &self.client_random)
            .field("replay_key", &self.replay_key)
            .field("session_id", &self.session_id)
            .finish()
    }
}

impl Drop for ParsedFakeTlsHello {
    fn drop(&mut self) {
        self.secret_key.zeroize();
    }
}

/// Проверяет сырую TLS-запись `ClientHello` (с 5-байтным заголовком) по списку пользователей.
pub fn validate_fake_tls_client_hello(
    record: &[u8],
    users: &[TelegramUserSpec],
    now_unix: u64,
) -> Option<ParsedFakeTlsHello> {
    if record.len() < 44 {
        return None;
    }
    if record[0] != TLS_TYPE_HANDSHAKE || record[1] != 0x03 {
        return None;
    }
    let rec_len = u16::from_be_bytes([record[3], record[4]]) as usize;
    if record.len() != TLS_RECORD_HEADER_LEN + rec_len {
        return None;
    }
    if record[5] != 0x01 {
        return None;
    }
    let hs_len = ((record[6] as usize) << 16) | ((record[7] as usize) << 8) | (record[8] as usize);
    if hs_len + 4 > rec_len {
        return None;
    }
    let mut client_random = [0u8; 32];
    client_random.copy_from_slice(&record[11..43]);

    let sid_len = record[43] as usize;
    if sid_len > 32 || 44 + sid_len > record.len() {
        return None;
    }
    let session_id = record[44..44 + sid_len].to_vec();

    for u in users {
        if !u.allow_mtproto {
            continue;
        }
        let Ok(mut mac) = HmacSha256::new_from_slice(&u.secret_key) else {
            continue;
        };
        mac.update(&record[..11]);
        mac.update(&[0u8; 32]);
        mac.update(&record[43..]);
        let digest = mac.finalize().into_bytes();

        if !bool::from(digest[0..28].ct_eq(&client_random[0..28])) {
            continue;
        }
        let ts_bytes = [
            digest[28] ^ client_random[28],
            digest[29] ^ client_random[29],
            digest[30] ^ client_random[30],
            digest[31] ^ client_random[31],
        ];
        let ts = u32::from_le_bytes(ts_bytes);
        if now_unix.abs_diff(u64::from(ts)) > FAKE_TLS_TIMESTAMP_TOLERANCE_SECS {
            continue;
        }
        let mut replay_key = [0u8; 28];
        replay_key.copy_from_slice(&client_random[0..28]);
        return Some(ParsedFakeTlsHello {
            user_id: u.id.clone(),
            secret_key: u.secret_key,
            client_random,
            replay_key,
            session_id,
        });
    }
    None
}

type Fe = [i64; 16];

fn car25519(o: &mut Fe) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += 38 * (c - 1);
        }
        o[i] -= c << 16;
    }
}

fn sel25519(p: &mut Fe, q: &mut Fe, b: i64) {
    let c = !(b - 1);
    for (pi, qi) in p.iter_mut().zip(q.iter_mut()) {
        let t = c & (*pi ^ *qi);
        *pi ^= t;
        *qi ^= t;
    }
}

fn fe_add(a: &Fe, b: &Fe) -> Fe {
    let mut o = [0i64; 16];
    for ((oi, &ai), &bi) in o.iter_mut().zip(a.iter()).zip(b.iter()) {
        *oi = ai + bi;
    }
    o
}

fn fe_sub(a: &Fe, b: &Fe) -> Fe {
    let mut o = [0i64; 16];
    for ((oi, &ai), &bi) in o.iter_mut().zip(a.iter()).zip(b.iter()) {
        *oi = ai - bi;
    }
    o
}

fn fe_mul(a: &Fe, b: &Fe) -> Fe {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    let mut o = [0i64; 16];
    o.copy_from_slice(&t[..16]);
    car25519(&mut o);
    car25519(&mut o);
    o
}

fn fe_sq(a: &Fe) -> Fe {
    fe_mul(a, a)
}

fn fe_inv(i: &Fe) -> Fe {
    let mut c = *i;
    for a in (0..=253).rev() {
        c = fe_sq(&c);
        if a != 2 && a != 4 {
            c = fe_mul(&c, i);
        }
    }
    c
}

fn pack25519(n: &Fe) -> [u8; 32] {
    let mut t = *n;
    car25519(&mut t);
    car25519(&mut t);
    car25519(&mut t);
    let mut m = [0i64; 16];
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = (m[15] >> 16) & 1;
        m[14] &= 0xffff;
        sel25519(&mut t, &mut m, 1 - b);
    }
    let mut o = [0u8; 32];
    for i in 0..16 {
        o[2 * i] = (t[i] & 0xff) as u8;
        o[2 * i + 1] = ((t[i] >> 8) & 0xff) as u8;
    }
    o
}

/// Умножение базовой точки Curve25519 по RFC 7748 для поля `key_share` Fake-TLS.
fn x25519_basepoint(mut z: [u8; 32]) -> [u8; 32] {
    z[0] &= 248;
    z[31] &= 127;
    z[31] |= 64;

    let mut x = [0i64; 16];
    x[0] = 9;
    let mut a = [0i64; 16];
    a[0] = 1;
    let mut b = x;
    let mut c = [0i64; 16];
    let mut d = [0i64; 16];
    d[0] = 1;
    let mut c121665 = [0i64; 16];
    c121665[0] = 0xdb41;
    c121665[1] = 1;

    for i in (0..=254).rev() {
        let r = i64::from((z[i >> 3] >> (i & 7)) & 1);
        sel25519(&mut a, &mut b, r);
        sel25519(&mut c, &mut d, r);
        let e = fe_add(&a, &c);
        let a_sub = fe_sub(&a, &c);
        let c_add = fe_add(&b, &d);
        let b_sub = fe_sub(&b, &d);
        let d_sq = fe_sq(&e);
        let f = fe_sq(&a_sub);
        let a_mul = fe_mul(&c_add, &a_sub);
        let c_mul = fe_mul(&b_sub, &e);
        let e_sum = fe_add(&a_mul, &c_mul);
        let a_diff = fe_sub(&a_mul, &c_mul);
        let b_sq = fe_sq(&a_diff);
        let c_diff = fe_sub(&d_sq, &f);
        let a_121665 = fe_mul(&c_diff, &c121665);
        let a_121665_plus = fe_add(&a_121665, &d_sq);
        c = fe_mul(&c_diff, &a_121665_plus);
        a = fe_mul(&d_sq, &f);
        d = fe_mul(&b_sq, &x);
        b = fe_sq(&e_sum);
        sel25519(&mut a, &mut b, r);
        sel25519(&mut c, &mut d, r);
    }
    let inv_c = fe_inv(&c);
    let res = fe_mul(&a, &inv_c);
    pack25519(&res)
}

/// Строит серверный ответ TLS 1.3 Fake-TLS (`ServerHello` + `ChangeCipherSpec` + `ApplicationData`).
pub fn build_fake_tls_server_response(hello: &ParsedFakeTlsHello) -> Result<Vec<u8>, String> {
    if hello.session_id.len() > 32 {
        return Err("некорректная длина session_id Fake-TLS".to_owned());
    }
    let mut scalar = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut *scalar).map_err(|e| format!("getrandom key_share: {e}"))?;
    let key_share_pub = x25519_basepoint(*scalar);

    let mut pad_len_byte = [0u8; 1];
    getrandom::getrandom(&mut pad_len_byte).map_err(|e| format!("getrandom pad_len: {e}"))?;
    let fake_cert_len = 512 + (pad_len_byte[0] as usize) * 2;
    let mut fake_cert = vec![0u8; fake_cert_len];
    getrandom::getrandom(&mut fake_cert).map_err(|e| format!("getrandom fake_cert: {e}"))?;

    let mut exts = Vec::with_capacity(46);
    exts.extend_from_slice(&[0x00, 0x2b, 0x00, 0x02, 0x03, 0x04]);
    exts.extend_from_slice(&[0x00, 0x33, 0x00, 0x24, 0x00, 0x1d, 0x00, 0x20]);
    exts.extend_from_slice(&key_share_pub);

    let mut sh_body = Vec::with_capacity(64 + hello.session_id.len() + exts.len());
    sh_body.extend_from_slice(&[0x03, 0x03]);
    let random_offset_in_body = sh_body.len();
    sh_body.extend_from_slice(&[0u8; 32]);
    sh_body.push(hello.session_id.len() as u8);
    sh_body.extend_from_slice(&hello.session_id);
    sh_body.extend_from_slice(&[0x13, 0x01]);
    sh_body.push(0x00);
    sh_body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
    sh_body.extend_from_slice(&exts);

    let hs_len = sh_body.len();
    let rec_len = 4 + hs_len;

    let mut resp = Vec::with_capacity(5 + rec_len + 6 + 5 + fake_cert.len());
    resp.extend_from_slice(&[TLS_TYPE_HANDSHAKE, 0x03, 0x03]);
    resp.extend_from_slice(&(rec_len as u16).to_be_bytes());
    resp.push(0x02);
    resp.push(((hs_len >> 16) & 0xff) as u8);
    resp.push(((hs_len >> 8) & 0xff) as u8);
    resp.push((hs_len & 0xff) as u8);
    let random_offset_in_resp = resp.len() + random_offset_in_body;
    resp.extend_from_slice(&sh_body);

    resp.extend_from_slice(&[TLS_TYPE_CHANGE_CIPHER_SPEC, 0x03, 0x03, 0x00, 0x01, 0x01]);

    resp.extend_from_slice(&[TLS_TYPE_APPLICATION_DATA, 0x03, 0x03]);
    resp.extend_from_slice(&(fake_cert.len() as u16).to_be_bytes());
    resp.extend_from_slice(&fake_cert);

    let mut mac = HmacSha256::new_from_slice(&hello.secret_key)
        .map_err(|_| "ошибка инициализации HMAC Fake-TLS".to_owned())?;
    mac.update(&hello.client_random);
    mac.update(&resp);
    let server_random = mac.finalize().into_bytes();
    resp[random_offset_in_resp..random_offset_in_resp + 32].copy_from_slice(&server_random);

    Ok(resp)
}

struct ReplayCache {
    cap: usize,
    order: VecDeque<[u8; 28]>,
    seen: HashSet<[u8; 28]>,
}

impl ReplayCache {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            order: VecDeque::with_capacity(cap.max(1)),
            seen: HashSet::with_capacity(cap.max(1)),
        }
    }

    fn insert_if_new(&mut self, key: [u8; 28]) -> bool {
        if self.seen.contains(&key) {
            return false;
        }
        if self.order.len() >= self.cap
            && let Some(oldest) = self.order.pop_front()
        {
            self.seen.remove(&oldest);
        }
        self.order.push_back(key);
        self.seen.insert(key);
        true
    }
}

enum InitialTlsRead {
    ClientHelloRecord(Vec<u8>),
    Probe(Vec<u8>),
    EmptyEof,
}

async fn read_initial_client_hello_or_probe<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> io::Result<InitialTlsRead> {
    let mut hdr = [0u8; TLS_RECORD_HEADER_LEN];
    let mut filled = 0usize;
    while filled < TLS_RECORD_HEADER_LEN {
        let n = stream.read(&mut hdr[filled..]).await?;
        if n == 0 {
            if filled == 0 {
                return Ok(InitialTlsRead::EmptyEof);
            }
            return Ok(InitialTlsRead::Probe(hdr[..filled].to_vec()));
        }
        filled += n;
        if hdr[0] != TLS_TYPE_HANDSHAKE || (filled >= 2 && hdr[1] != 0x03) {
            return Ok(InitialTlsRead::Probe(hdr[..filled].to_vec()));
        }
    }

    let payload_len = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
    if !(TLS_MIN_CLIENT_HELLO_PAYLOAD..=TLS_MAX_RECORD_PAYLOAD).contains(&payload_len) {
        return Ok(InitialTlsRead::Probe(hdr.to_vec()));
    }

    let target_len = TLS_RECORD_HEADER_LEN + payload_len;
    let mut out = Vec::with_capacity(TLS_RECORD_HEADER_LEN + payload_len.min(512));
    out.extend_from_slice(&hdr);
    let mut tmp = vec![0u8; 1024];
    while out.len() < target_len {
        let want = (target_len - out.len()).min(tmp.len());
        let n = stream.read(&mut tmp[..want]).await?;
        if n == 0 {
            return Ok(InitialTlsRead::Probe(out));
        }
        out.extend_from_slice(&tmp[..n]);
    }
    Ok(InitialTlsRead::ClientHelloRecord(out))
}

struct FakeTlsReader<R> {
    inner: R,
    record_rem: usize,
    consecutive_non_data: usize,
}

impl<R: AsyncRead + Unpin> FakeTlsReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            record_rem: 0,
            consecutive_non_data: 0,
        }
    }

    async fn read_app_data(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.record_rem > 0 {
                if dst.is_empty() {
                    return Ok(0);
                }
                let want = self.record_rem.min(dst.len());
                let n = self.inner.read(&mut dst[..want]).await?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "обрыв Fake-TLS записи",
                    ));
                }
                self.record_rem -= n;
                return Ok(n);
            }

            let mut hdr = [0u8; TLS_RECORD_HEADER_LEN];
            match self.inner.read(&mut hdr[..1]).await? {
                0 => return Ok(0),
                _ => {
                    self.inner.read_exact(&mut hdr[1..]).await?;
                }
            }

            let rec_type = hdr[0];
            let rec_len = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
            if rec_len > TLS_MAX_RECORD_PAYLOAD {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "слишком длинная TLS-запись",
                ));
            }
            match rec_type {
                TLS_TYPE_CHANGE_CIPHER_SPEC => {
                    self.consecutive_non_data += 1;
                    if self.consecutive_non_data > MAX_CONSECUTIVE_NON_DATA_TLS_RECORDS {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "слишком много служебных TLS-записей",
                        ));
                    }
                    let mut rem = rec_len;
                    let mut discard = [0u8; 256];
                    while rem > 0 {
                        let step = rem.min(discard.len());
                        self.inner.read_exact(&mut discard[..step]).await?;
                        rem -= step;
                    }
                }
                TLS_TYPE_APPLICATION_DATA => {
                    if rec_len == 0 {
                        self.consecutive_non_data += 1;
                        if self.consecutive_non_data > MAX_CONSECUTIVE_NON_DATA_TLS_RECORDS {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "слишком много пустых TLS-записей",
                            ));
                        }
                        continue;
                    }
                    self.consecutive_non_data = 0;
                    self.record_rem = rec_len;
                    if dst.is_empty() {
                        return Ok(0);
                    }
                }
                TLS_TYPE_ALERT => return Ok(0),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("неожиданный тип TLS-записи 0x{rec_type:02x}"),
                    ));
                }
            }
        }
    }

    async fn read_exact_app_data(&mut self, mut dst: &mut [u8]) -> io::Result<()> {
        while !dst.is_empty() {
            let n = self.read_app_data(dst).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF внутри Fake-TLS потока",
                ));
            }
            dst = &mut dst[n..];
        }
        Ok(())
    }
}

struct FakeTlsWriter<W> {
    inner: W,
}

impl<W: AsyncWrite + Unpin> FakeTlsWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner }
    }

    async fn write_app_data(&mut self, data: &[u8]) -> io::Result<()> {
        for chunk in data.chunks(TLS_MAX_RECORD_PAYLOAD) {
            let mut hdr = [TLS_TYPE_APPLICATION_DATA, 0x03, 0x03, 0, 0];
            let len_be = (chunk.len() as u16).to_be_bytes();
            hdr[3] = len_be[0];
            hdr[4] = len_be[1];
            write_all_vectored(&mut self.inner, &[&hdr, chunk]).await?;
        }
        self.inner.flush().await
    }

    async fn shutdown(&mut self) -> io::Result<()> {
        self.inner.shutdown().await
    }
}

/// Сервер Telegram MTProto (прямой Fake-TLS и локальный raw `obfuscated2`).
pub struct TelegramProxyServer {
    outbound: Arc<dyn Outbound>,
    guard: Arc<ServerClientGuard>,
    config: RwLock<TelegramProxyConfig>,
    replay_cache: Mutex<ReplayCache>,
    conn_sem: Arc<Semaphore>,
    preauth_sem: Arc<Semaphore>,
    fallback_sem: Arc<Semaphore>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl TelegramProxyServer {
    pub fn new(
        outbound: Arc<dyn Outbound>,
        guard: Arc<ServerClientGuard>,
        config: TelegramProxyConfig,
    ) -> Arc<Self> {
        Self::with_clock(
            outbound,
            guard,
            config,
            Arc::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            }),
        )
    }

    pub fn with_clock(
        outbound: Arc<dyn Outbound>,
        guard: Arc<ServerClientGuard>,
        config: TelegramProxyConfig,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Arc<Self> {
        let specs = active_guard_specs(&config.users);
        guard.sync_clients(&specs);

        Arc::new(Self {
            outbound,
            guard,
            config: RwLock::new(config),
            replay_cache: Mutex::new(ReplayCache::new(REPLAY_CACHE_CAPACITY)),
            conn_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS)),
            preauth_sem: Arc::new(Semaphore::new(MAX_PREAUTH_HANDSHAKES)),
            fallback_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_FALLBACKS)),
            clock,
        })
    }

    fn is_user_authorized(&self, user_id: &str, secret_key: &[u8; 16], kind: ConnKind) -> bool {
        let cid = normalize_client_id(user_id);
        let r = self
            .config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        r.users.iter().any(|u| {
            normalize_client_id(&u.id) == cid
                && bool::from(u.secret_key.ct_eq(secret_key))
                && match kind {
                    ConnKind::Direct => u.allow_mtproto,
                    ConnKind::Web => u.allow_web,
                }
        })
    }

/// Ограничивает `SO_RCVBUF`/`SO_SNDBUF` на loopback-соединениях (`#1443`).
fn tune_loopback_stream(stream: &TcpStream, peer: SocketAddr) {
    if !peer.ip().is_loopback() {
        return;
    }
    #[cfg(unix)]
    {
        let fd = stream.as_raw_fd();
        let val = LOOPBACK_TCP_BUF_BYTES;
        let len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: `fd` — валидный открытый TCP-сокет, `val` живёт на время вызова setsockopt.
        unsafe {
            let _ = libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                std::ptr::from_ref(&val).cast::<libc::c_void>(),
                len,
            );
            let _ = libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                std::ptr::from_ref(&val).cast::<libc::c_void>(),
                len,
            );
        }
    }
    #[cfg(not(unix))]
    let _ = stream;
}

/// Явно завершает слушатель через `shutdown(SHUT_RDWR)`, чтобы порт освобождался сразу (`#1489`).
fn shutdown_listener(listener: &TcpListener) {
    #[cfg(unix)]
    {
        let fd = listener.as_raw_fd();
        // SAFETY: `fd` — валидный дескриптор слушателя, принадлежащего этой задаче.
        let _ = unsafe { libc::shutdown(fd, libc::SHUT_RDWR) };
    }
    #[cfg(not(unix))]
    let _ = listener;
}

    /// Обслуживает прямые соединения Fake-TLS до отмены `shutdown`.
    pub async fn serve_direct_listener(
        self: &Arc<Self>,
        listener: TcpListener,
        shutdown: CancellationToken,
    ) -> Result<(), String> {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    Self::shutdown_listener(&listener);
                    return Ok(());
                }
                res = listener.accept() => {
                    match res {
                        Ok((stream, peer)) => {
                            let Ok(permit) = self.conn_sem.clone().try_acquire_owned() else {
                                drop(stream);
                                continue;
                            };
                            let _ = stream.set_nodelay(true);
                            Self::tune_loopback_stream(&stream, peer);
                            let srv = Arc::clone(self);
                            let peer_ip = peer.ip().to_string();
                            let conn_shutdown = shutdown.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                let _ = srv.handle_direct_fake_tls(stream, &peer_ip, conn_shutdown).await;
                            });
                        }
                        Err(err) if is_transient_accept_error(&err) => continue,
                        Err(err) => {
                            Self::shutdown_listener(&listener);
                            return Err(err.to_string());
                        }
                    }
                }
            }
        }
    }

    /// Обслуживает локальные сырые `obfuscated2`-соединения до отмены `shutdown`.
    pub async fn serve_raw_web_listener(
        self: &Arc<Self>,
        listener: TcpListener,
        shutdown: CancellationToken,
    ) -> Result<(), String> {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    Self::shutdown_listener(&listener);
                    return Ok(());
                }
                res = listener.accept() => {
                    match res {
                        Ok((stream, peer)) => {
                            let Ok(permit) = self.conn_sem.clone().try_acquire_owned() else {
                                drop(stream);
                                continue;
                            };
                            let _ = stream.set_nodelay(true);
                            Self::tune_loopback_stream(&stream, peer);
                            let srv = Arc::clone(self);
                            let peer_ip = peer.ip().to_string();
                            let conn_shutdown = shutdown.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                let _ = srv.handle_raw_web_stream(stream, &peer_ip, conn_shutdown).await;
                            });
                        }
                        Err(err) if is_transient_accept_error(&err) => continue,
                        Err(err) => {
                            Self::shutdown_listener(&listener);
                            return Err(err.to_string());
                        }
                    }
                }
            }
        }
    }

    fn check_and_record_replay(&self, replay_key: [u8; 28]) -> bool {
        let mut cache = self
            .replay_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.insert_if_new(replay_key)
    }

    async fn dial_dc(
        &self,
        dc: u16,
        conn_type: [u8; 4],
        dc_bytes: [u8; 2],
    ) -> Result<(ProxyStream, Aes256Ctr, Aes256Ctr), String> {
        let addrs: Vec<String> = {
            let cfg = self
                .config
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(list) = cfg.dc_overrides.get(&dc)
                && !list.is_empty()
            {
                list.clone()
            } else {
                default_telegram_dc_addrs(dc)
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect()
            }
        };

        let mut last_err = None;
        let mut dc_stream: Option<ProxyStream> = None;
        for addr_str in &addrs {
            let target = TargetAddr::parse_host_port(addr_str).map_err(|e| e.to_string())?;
            match timeout(DC_DIAL_TIMEOUT, self.outbound.dial_tcp(&target)).await {
                Ok(Ok(s)) => {
                    dc_stream = Some(s);
                    break;
                }
                Ok(Err(e)) => last_err = Some(e),
                Err(_) => last_err = Some(format!("таймаут подключения к DC {dc}")),
            }
        }
        let mut stream =
            dc_stream.ok_or_else(|| last_err.unwrap_or_else(|| "нет адресов DC".to_owned()))?;

        let (hs, send_cipher, recv_cipher) = build_dc_obfuscated2_handshake(conn_type, dc_bytes)?;
        timeout(HANDSHAKE_TIMEOUT, stream.write_all(&hs))
            .await
            .map_err(|_| "таймаут отправки рукопожатия DC".to_owned())?
            .map_err(|e| e.to_string())?;
        timeout(HANDSHAKE_TIMEOUT, stream.flush())
            .await
            .map_err(|_| "таймаут flush рукопожатия DC".to_owned())?
            .map_err(|e| e.to_string())?;

        Ok((stream, send_cipher, recv_cipher))
    }

    async fn proxy_fallback_cover(
        &self,
        mut client: TcpStream,
        initial_bytes: Vec<u8>,
        shutdown: CancellationToken,
    ) -> Result<(), String> {
        let Ok(_permit) = self.fallback_sem.clone().try_acquire_owned() else {
            return Ok(());
        };
        let cover_host = {
            let cfg = self
                .config
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cfg.tls_domain.clone()
        };
        if cover_host.is_empty() {
            return Ok(());
        }
        let target = TargetAddr::from_host_port(&cover_host, 443);
        drop(cover_host);
        let mut upstream = tokio::select! {
            _ = shutdown.cancelled() => return Ok(()),
            res = timeout(DC_DIAL_TIMEOUT, self.outbound.dial_tcp(&target)) => {
                res.map_err(|_| "таймаут домена прикрытия".to_owned())??
            }
        };
        drop(target);
        tokio::select! {
            _ = shutdown.cancelled() => return Ok(()),
            res = timeout(HANDSHAKE_TIMEOUT, async {
                upstream.write_all(&initial_bytes).await?;
                upstream.flush().await
            }) => {
                res.map_err(|_| "таймаут записи в домен прикрытия".to_owned())?
                    .map_err(|e| e.to_string())?;
            }
        }
        drop(initial_bytes);
        tokio::select! {
            _ = shutdown.cancelled() => {}
            _ = timeout(FALLBACK_MAX_DURATION, tokio::io::copy_bidirectional(&mut client, &mut upstream)) => {}
        }
        Ok(())
    }

    /// Обрабатывает одно прямое соединение Fake-TLS.
    pub async fn handle_direct_fake_tls(
        &self,
        mut client: TcpStream,
        peer_ip: &str,
        shutdown: CancellationToken,
    ) -> Result<(), String> {
        let Ok(preauth_permit) = self.preauth_sem.clone().try_acquire_owned() else {
            return Ok(());
        };

        let raw_record = match tokio::select! {
            _ = shutdown.cancelled() => return Ok(()),
            res = timeout(HANDSHAKE_TIMEOUT, read_initial_client_hello_or_probe(&mut client)) => res,
        } {
            Ok(Ok(InitialTlsRead::ClientHelloRecord(r))) => r,
            Ok(Ok(InitialTlsRead::Probe(bytes))) => {
                drop(preauth_permit);
                return self.proxy_fallback_cover(client, bytes, shutdown).await;
            }
            Ok(Ok(InitialTlsRead::EmptyEof)) | Ok(Err(_)) | Err(_) => return Ok(()),
        };

        let hello = {
            let now_unix = (self.clock)();
            let users_snapshot = {
                let cfg = self
                    .config
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                cfg.users.clone()
            };
            validate_fake_tls_client_hello(&raw_record, &users_snapshot, now_unix)
        };

        let Some(hello) = hello else {
            drop(preauth_permit);
            return self
                .proxy_fallback_cover(client, raw_record, shutdown)
                .await;
        };

        if !self.check_and_record_replay(hello.replay_key) {
            drop(hello);
            drop(preauth_permit);
            return self
                .proxy_fallback_cover(client, raw_record, shutdown)
                .await;
        }
        drop(raw_record);

        {
            let server_resp = build_fake_tls_server_response(&hello)?;
            tokio::select! {
                _ = shutdown.cancelled() => return Ok(()),
                res = timeout(HANDSHAKE_TIMEOUT, async {
                    client.write_all(&server_resp).await?;
                    client.flush().await
                }) => {
                    res.map_err(|_| "таймаут ответа Fake-TLS".to_owned())?
                        .map_err(|e| e.to_string())?;
                }
            }
        }

        let (c_rd, c_wr) = client.into_split();
        let mut tls_rd = FakeTlsReader::new(c_rd);
        let tls_wr = FakeTlsWriter::new(c_wr);

        let mut obf_frame = [0u8; 64];
        tokio::select! {
            _ = shutdown.cancelled() => return Ok(()),
            res = timeout(HANDSHAKE_TIMEOUT, tls_rd.read_exact_app_data(&mut obf_frame)) => {
                res.map_err(|_| "таймаут чтения obfuscated2".to_owned())?
                    .map_err(|e| e.to_string())?;
            }
        }

        let ParsedObfuscated2 {
            dc,
            conn_type,
            dc_bytes,
            recv_cipher,
            send_cipher,
            ..
        } = parse_obfuscated2_frame(
            &obf_frame,
            std::iter::once((hello.user_id.as_str(), &hello.secret_key)),
        )
        .ok_or_else(|| "некорректный кадр obfuscated2 после Fake-TLS".to_owned())?;

        if !self.is_user_authorized(&hello.user_id, &hello.secret_key, ConnKind::Direct) {
            return Ok(());
        }

        let Ok(lease) = self
            .guard
            .acquire(&hello.user_id, peer_ip, ConnKind::Direct)
        else {
            return Ok(());
        };

        if !self.is_user_authorized(&hello.user_id, &hello.secret_key, ConnKind::Direct) {
            return Ok(());
        }
        drop(hello);
        drop(preauth_permit);

        let (stop, _stop_guard) = link_cancellation(lease.cancel_token(), shutdown);

        let (dc_stream, dc_send, dc_recv) = tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            res = self.dial_dc(dc, conn_type, dc_bytes) => res?,
        };

        if stop.is_cancelled() {
            return Ok(());
        }

        let ciphers = RelayCiphers {
            client_recv: recv_cipher,
            client_send: send_cipher,
            dc_send,
            dc_recv,
        };
        let timeouts = RelayTimeouts {
            half_close_idle: HALF_CLOSE_IDLE_TIMEOUT,
            idle: TCP_RELAY_IDLE_TIMEOUT,
        };
        relay_fake_tls_obfuscated2(tls_rd, tls_wr, dc_stream, ciphers, &lease, stop, timeouts).await;
        Ok(())
    }

    /// Обрабатывает один локальный сырой поток `obfuscated2` (`allow_web`).
    pub async fn handle_raw_web_stream<S>(
        &self,
        mut client: S,
        peer_ip: &str,
        shutdown: CancellationToken,
    ) -> Result<(), String>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let Ok(preauth_permit) = self.preauth_sem.clone().try_acquire_owned() else {
            return Ok(());
        };

        let mut obf_frame = [0u8; 64];
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Ok(()),
            res = timeout(HANDSHAKE_TIMEOUT, client.read_exact(&mut obf_frame)) => {
                res.map_err(|_| "таймаут чтения raw obfuscated2".to_owned())?
                    .map_err(|e| e.to_string())?;
            }
        }

        let ParsedObfuscated2 {
            user_id,
            secret_key,
            dc,
            conn_type,
            dc_bytes,
            recv_cipher,
            send_cipher,
        } = {
            let users_snapshot = {
                let cfg = self
                    .config
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                cfg.users.clone()
            };
            parse_obfuscated2_frame(
                &obf_frame,
                users_snapshot
                    .iter()
                    .filter(|u| u.allow_web)
                    .map(|u| (u.id.as_str(), &u.secret_key)),
            )
        }
        .ok_or_else(|| "несовпавший кадр raw obfuscated2".to_owned())?;

        if !self.is_user_authorized(&user_id, &secret_key, ConnKind::Web) {
            return Ok(());
        }

        let Ok(lease) = self.guard.acquire(&user_id, peer_ip, ConnKind::Web) else {
            return Ok(());
        };

        if !self.is_user_authorized(&user_id, &secret_key, ConnKind::Web) {
            return Ok(());
        }
        drop(secret_key);
        drop(user_id);
        drop(preauth_permit);

        let (stop, _stop_guard) = link_cancellation(lease.cancel_token(), shutdown);

        let (dc_stream, dc_send, dc_recv) = tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            res = self.dial_dc(dc, conn_type, dc_bytes) => res?,
        };

        if stop.is_cancelled() {
            return Ok(());
        }

        let ciphers = RelayCiphers {
            client_recv: recv_cipher,
            client_send: send_cipher,
            dc_send,
            dc_recv,
        };
        let timeouts = RelayTimeouts {
            half_close_idle: HALF_CLOSE_IDLE_TIMEOUT,
            idle: TCP_RELAY_IDLE_TIMEOUT,
        };
        relay_raw_obfuscated2(client, dc_stream, ciphers, &lease, stop, timeouts).await;
        Ok(())
    }
}

fn active_guard_specs(users: &[TelegramUserSpec]) -> Vec<ClientSpec> {
    let mut by_id: HashMap<String, u32> = HashMap::with_capacity(users.len());
    for u in users {
        if !u.allow_mtproto && !u.allow_web {
            continue;
        }
        let id = normalize_client_id(&u.id);
        if id.is_empty() {
            continue;
        }
        by_id
            .entry(id)
            .and_modify(|cur| {
                *cur = match (*cur, u.max_ips) {
                    (0, x) | (x, 0) => x,
                    (x, y) => x.min(y),
                };
            })
            .or_insert(u.max_ips);
    }
    by_id
        .into_iter()
        .map(|(id, max_ips)| ClientSpec { id, max_ips })
        .collect()
}

struct RelayCiphers {
    client_recv: Aes256Ctr,
    client_send: Aes256Ctr,
    dc_send: Aes256Ctr,
    dc_recv: Aes256Ctr,
}

struct RelayTimeouts {
    half_close_idle: Duration,
    idle: Duration,
}

async fn relay_fake_tls_obfuscated2<R, W>(
    mut tls_rd: FakeTlsReader<R>,
    mut tls_wr: FakeTlsWriter<W>,
    dc: ProxyStream,
    mut ciphers: RelayCiphers,
    lease: &ClientLease,
    stop: CancellationToken,
    timeouts: RelayTimeouts,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (mut dc_rd, mut dc_wr) = tokio::io::split(dc);
    let client_eof = CancellationToken::new();
    let idle = IdleTracker::new();
    let stop_c2d = stop.clone();
    let stop_d2c = stop.clone();
    let stop_idle = stop.clone();

    let idle_watcher = async {
        wait_idle_expired(&idle, timeouts.idle, &stop_idle).await;
        if !stop_idle.is_cancelled() {
            stop_idle.cancel();
        }
    };

    let c2d = async {
        let mut buf = vec![0u8; RELAY_BUF_SIZE];
        loop {
            let n = tokio::select! {
                biased;
                _ = stop_c2d.cancelled() => break,
                res = tls_rd.read_app_data(&mut buf) => match res {
                    Ok(0) => {
                        client_eof.cancel();
                        let _ = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_c2d, dc_wr.shutdown()).await;
                        break;
                    }
                    Ok(n) => n,
                    Err(_) => {
                        stop_c2d.cancel();
                        break;
                    }
                }
            };
            Aes256Ctr::apply_dual_keystream(
                &mut ciphers.client_recv,
                &mut ciphers.dc_send,
                &mut buf[..n],
            );
            let write_res = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_c2d, async {
                dc_wr.write_all(&buf[..n]).await?;
                dc_wr.flush().await
            })
            .await;
            if !matches!(write_res, Some(Ok(()))) {
                stop_c2d.cancel();
                break;
            }
            idle.touch();
            lease.touch();
        }
    };

    let d2c = async {
        let mut buf = vec![0u8; RELAY_BUF_SIZE];
        loop {
            let n = if client_eof.is_cancelled() {
                tokio::select! {
                    biased;
                    _ = stop_d2c.cancelled() => break,
                    res = timeout(timeouts.half_close_idle, dc_rd.read(&mut buf)) => match res {
                        Ok(Ok(0)) | Err(_) => {
                            let _ = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_d2c, tls_wr.shutdown()).await;
                            stop_d2c.cancel();
                            break;
                        }
                        Ok(Ok(n)) => n,
                        Ok(Err(_)) => {
                            stop_d2c.cancel();
                            break;
                        }
                    }
                }
            } else {
                tokio::select! {
                    biased;
                    _ = stop_d2c.cancelled() => break,
                    _ = client_eof.cancelled() => continue,
                    res = dc_rd.read(&mut buf) => match res {
                        Ok(0) => {
                            let _ = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_d2c, tls_wr.shutdown()).await;
                            stop_d2c.cancel();
                            break;
                        }
                        Ok(n) => n,
                        Err(_) => {
                            stop_d2c.cancel();
                            break;
                        }
                    }
                }
            };
            Aes256Ctr::apply_dual_keystream(
                &mut ciphers.dc_recv,
                &mut ciphers.client_send,
                &mut buf[..n],
            );
            let write_res = cancel_or_timeout(
                RELAY_WRITE_TIMEOUT,
                &stop_d2c,
                tls_wr.write_app_data(&buf[..n]),
            )
            .await;
            if !matches!(write_res, Some(Ok(()))) {
                stop_d2c.cancel();
                break;
            }
            idle.touch();
            lease.touch();
        }
    };

    tokio::join!(c2d, d2c, idle_watcher);
    stop.cancel();
}

async fn relay_raw_obfuscated2<S>(
    client: S,
    dc: ProxyStream,
    mut ciphers: RelayCiphers,
    lease: &ClientLease,
    stop: CancellationToken,
    timeouts: RelayTimeouts,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (mut c_rd, mut c_wr) = tokio::io::split(client);
    let (mut dc_rd, mut dc_wr) = tokio::io::split(dc);
    let client_eof = CancellationToken::new();
    let idle = IdleTracker::new();
    let stop_c2d = stop.clone();
    let stop_d2c = stop.clone();
    let stop_idle = stop.clone();

    let idle_watcher = async {
        wait_idle_expired(&idle, timeouts.idle, &stop_idle).await;
        if !stop_idle.is_cancelled() {
            stop_idle.cancel();
        }
    };

    let c2d = async {
        let mut buf = vec![0u8; RELAY_BUF_SIZE];
        loop {
            let n = tokio::select! {
                biased;
                _ = stop_c2d.cancelled() => break,
                res = c_rd.read(&mut buf) => match res {
                    Ok(0) => {
                        client_eof.cancel();
                        let _ = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_c2d, dc_wr.shutdown()).await;
                        break;
                    }
                    Ok(n) => n,
                    Err(_) => {
                        stop_c2d.cancel();
                        break;
                    }
                }
            };
            Aes256Ctr::apply_dual_keystream(
                &mut ciphers.client_recv,
                &mut ciphers.dc_send,
                &mut buf[..n],
            );
            let write_res = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_c2d, async {
                dc_wr.write_all(&buf[..n]).await?;
                dc_wr.flush().await
            })
            .await;
            if !matches!(write_res, Some(Ok(()))) {
                stop_c2d.cancel();
                break;
            }
            idle.touch();
            lease.touch();
        }
    };

    let d2c = async {
        let mut buf = vec![0u8; RELAY_BUF_SIZE];
        loop {
            let n = if client_eof.is_cancelled() {
                tokio::select! {
                    biased;
                    _ = stop_d2c.cancelled() => break,
                    res = timeout(timeouts.half_close_idle, dc_rd.read(&mut buf)) => match res {
                        Ok(Ok(0)) | Err(_) => {
                            let _ = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_d2c, c_wr.shutdown()).await;
                            stop_d2c.cancel();
                            break;
                        }
                        Ok(Ok(n)) => n,
                        Ok(Err(_)) => {
                            stop_d2c.cancel();
                            break;
                        }
                    }
                }
            } else {
                tokio::select! {
                    biased;
                    _ = stop_d2c.cancelled() => break,
                    _ = client_eof.cancelled() => continue,
                    res = dc_rd.read(&mut buf) => match res {
                        Ok(0) => {
                            let _ = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_d2c, c_wr.shutdown()).await;
                            stop_d2c.cancel();
                            break;
                        }
                        Ok(n) => n,
                        Err(_) => {
                            stop_d2c.cancel();
                            break;
                        }
                    }
                }
            };
            Aes256Ctr::apply_dual_keystream(
                &mut ciphers.dc_recv,
                &mut ciphers.client_send,
                &mut buf[..n],
            );
            let write_res = cancel_or_timeout(RELAY_WRITE_TIMEOUT, &stop_d2c, async {
                c_wr.write_all(&buf[..n]).await?;
                c_wr.flush().await
            })
            .await;
            if !matches!(write_res, Some(Ok(()))) {
                stop_d2c.cancel();
                break;
            }
            idle.touch();
            lease.touch();
        }
    };

    tokio::join!(c2d, d2c, idle_watcher);
    stop.cancel();
}

#[cfg(test)]
mod tests {
    use hmac::{KeyInit, Mac, SimpleHmac};
    use sha2::Sha256;

    use super::{
        CONN_TYPE_SECURE, ReplayCache, TelegramUserSpec, build_dc_obfuscated2_handshake,
        build_fake_tls_server_response, validate_fake_tls_client_hello,
    };

    fn make_fake_tls_client_hello(secret: &[u8; 16], ts: u32, salt: u8) -> Vec<u8> {
        let mut body = vec![0x03, 0x03];
        body.extend_from_slice(&[0u8; 32]);
        body.push(4);
        body.extend_from_slice(&[salt, 0x02, 0x03, 0x04]);
        body.extend_from_slice(&[0x00, 0x02, 0x13, 0x01, 0x01, 0x00]);

        let hs_len = body.len();
        let rec_len = 4 + hs_len;
        let mut rec = Vec::with_capacity(5 + rec_len);
        rec.extend_from_slice(&[0x16, 0x03, 0x01]);
        rec.extend_from_slice(&(rec_len as u16).to_be_bytes());
        rec.push(0x01);
        rec.push(((hs_len >> 16) & 0xff) as u8);
        rec.push(((hs_len >> 8) & 0xff) as u8);
        rec.push((hs_len & 0xff) as u8);
        rec.extend_from_slice(&body);

        let mut mac = SimpleHmac::<Sha256>::new_from_slice(secret).unwrap();
        mac.update(&rec);
        let mut digest: [u8; 32] = mac.finalize().into_bytes().into();
        let ts_le = ts.to_le_bytes();
        for (d, &t) in digest[28..32].iter_mut().zip(&ts_le) {
            *d ^= t;
        }
        rec[11..43].copy_from_slice(&digest);
        rec
    }

    #[test]
    fn fake_tls_validates_timestamp_window_and_builds_verified_server_hello() {
        let secret = TelegramUserSpec::parse_secret_key("00112233445566778899aabbccddeeff").unwrap();
        let users = vec![TelegramUserSpec {
            id: "u1".to_owned(),
            secret_key: secret,
            allow_mtproto: true,
            allow_web: false,
            max_ips: 0,
        }];
        let now = 1_750_000_000u64;
        let good = make_fake_tls_client_hello(&secret, now as u32, 0xaa);
        let parsed = validate_fake_tls_client_hello(&good, &users, now).expect("valid hello");
        assert_eq!(parsed.user_id, "u1");

        let stale = make_fake_tls_client_hello(&secret, (now - 600) as u32, 0xbb);
        assert!(validate_fake_tls_client_hello(&stale, &users, now).is_none());

        let resp = build_fake_tls_server_response(&parsed).expect("server hello");
        assert_eq!(resp[0], 0x16);
        assert!(resp.len() > 512);
    }

    #[test]
    fn replay_cache_rejects_duplicate_and_evicts_oldest_when_full() {
        let mut cache = ReplayCache::new(2);
        assert!(cache.insert_if_new([1u8; 28]));
        assert!(!cache.insert_if_new([1u8; 28]));
        assert!(cache.insert_if_new([2u8; 28]));
        assert!(cache.insert_if_new([3u8; 28]));
        assert!(cache.insert_if_new([1u8; 28]));
    }

    #[test]
    fn dc_handshake_avoids_forbidden_prefixes() {
        for _ in 0..64 {
            let (hs, _, _) = build_dc_obfuscated2_handshake(CONN_TYPE_SECURE, 2i16.to_le_bytes())
                .expect("handshake");
            assert_ne!(hs[0], 0xef);
            assert_ne!(hs[4] | hs[5] | hs[6] | hs[7], 0);
        }
    }
}
