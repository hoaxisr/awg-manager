//! Офлайн сквозные тесты протокола `awgm-mtproto` на loopback без внешней сети:
//! Fake-TLS + `obfuscated2` до локального фейкового DC, защита от повтора (replay),
//! локальный raw `obfuscated2`, счётчик `connectedCount`, немедленный разрыв активной
//! сессии при `shutdown()` (`B40`/`B41`) и failover исходящего SOCKS5 (`B35`).

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use awgm_mtproto::aes_ctr::Aes256Ctr;
use awgm_mtproto::config::{SecretString, ValidatedConfig};
use awgm_mtproto::egress::{EgressOutbound, Outbound, UpstreamKind, UpstreamSpec};
use awgm_mtproto::protocol::{
    CONN_TYPE_INTERMEDIATE, CONN_TYPE_SECURE, TelegramProxyConfig, TelegramUserSpec,
};
use awgm_mtproto::runtime::MtprotoRuntime;
use hmac::{KeyInit, Mac, SimpleHmac};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::timeout;

const TEST_SECRET_HEX: &str = "00112233445566778899aabbccddeeff";
const STEP: Duration = Duration::from_secs(5);

fn build_client_obfuscated2(
    secret: &[u8; 16],
    conn_type: [u8; 4],
    dc: i16,
) -> ([u8; 64], Aes256Ctr, Aes256Ctr) {
    let mut frame = [0u8; 64];
    for (i, b) in frame.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(17).wrapping_add(3);
    }
    frame[56..60].copy_from_slice(&conn_type);
    frame[60..62].copy_from_slice(&dc.to_le_bytes());

    let mut h_send = Sha256::new();
    h_send.update(&frame[8..40]);
    h_send.update(secret);
    let send_key: [u8; 32] = h_send.finalize().into();
    let mut client_send = Aes256Ctr::new_from_slices(&send_key, &frame[40..56]).unwrap();

    let mut rev = [0u8; 48];
    rev.copy_from_slice(&frame[8..56]);
    rev.reverse();
    let mut h_recv = Sha256::new();
    h_recv.update(&rev[0..32]);
    h_recv.update(secret);
    let recv_key: [u8; 32] = h_recv.finalize().into();
    let client_recv = Aes256Ctr::new_from_slices(&recv_key, &rev[32..48]).unwrap();

    let mut encrypted = frame;
    client_send.apply_keystream(&mut encrypted);
    encrypted[0..56].copy_from_slice(&frame[0..56]);
    (encrypted, client_send, client_recv)
}

fn build_fake_tls_hello(secret: &[u8; 16], salt: u8) -> (Vec<u8>, [u8; 32]) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as u32;
    let mut body = vec![0x03, 0x03];
    body.extend_from_slice(&[0u8; 32]);
    body.push(4);
    body.extend_from_slice(&[salt, 0x11, 0x22, 0x33]);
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
    for (d, &t) in digest[28..32].iter_mut().zip(&now.to_le_bytes()) {
        *d ^= t;
    }
    rec[11..43].copy_from_slice(&digest);
    (rec, digest)
}

/// Локальный фейковый Telegram DC: разбирает исходящее `obfuscated2` и возвращает
/// расшифрованную полезную нагрузку с инвертированными битами (`^ 0x5a`).
async fn spawn_mock_dc() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut hs = [0u8; 64];
                if stream.read_exact(&mut hs).await.is_err() {
                    return;
                }
                let mut recv = Aes256Ctr::new_from_slices(&hs[8..40], &hs[40..56]).unwrap();
                let mut rev = [0u8; 48];
                rev.copy_from_slice(&hs[8..56]);
                rev.reverse();
                let mut send = Aes256Ctr::new_from_slices(&rev[0..32], &rev[32..48]).unwrap();
                let mut dec = hs;
                recv.apply_keystream(&mut dec);

                let mut buf = [0u8; 1024];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    recv.apply_keystream(&mut buf[..n]);
                    for b in &mut buf[..n] {
                        *b ^= 0x5a;
                    }
                    send.apply_keystream(&mut buf[..n]);
                    if stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (addr, handle)
}

async fn read_tls_record(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 5];
    stream.read_exact(&mut hdr).await.unwrap();
    let len = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await.unwrap();
    (hdr[0], body)
}

async fn write_tls_app_data(stream: &mut TcpStream, data: &[u8]) {
    let mut hdr = [0x17u8, 0x03, 0x03, 0, 0];
    hdr[3..5].copy_from_slice(&(data.len() as u16).to_be_bytes());
    stream.write_all(&hdr).await.unwrap();
    stream.write_all(data).await.unwrap();
    stream.flush().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn fake_tls_direct_roundtrip_anti_replay_and_live_count() {
    let (dc_addr, dc_task) = spawn_mock_dc().await;
    let secret = TelegramUserSpec::parse_secret_key(TEST_SECRET_HEX).unwrap();
    let mut dc_overrides = HashMap::new();
    dc_overrides.insert(2, vec![dc_addr.to_string()]);

    let direct_lis = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let direct_addr = direct_lis.local_addr().unwrap();
    let config = ValidatedConfig {
        proxy_config: TelegramProxyConfig {
            // Пустой cover-домен: отклонённый replay закрывается мгновенно без внешней сети.
            tls_domain: String::new(),
            dc_overrides,
            users: vec![TelegramUserSpec {
                id: "u1".to_owned(),
                secret_key: secret,
                allow_mtproto: true,
                allow_web: false,
                max_ips: 0,
            }],
        },
        upstreams: Vec::new(),
        direct_listen: Some(direct_addr),
        raw_listen: None,
    };

    let outbound: Arc<dyn Outbound> = Arc::new(EgressOutbound::new(&config.upstreams));
    let runtime = MtprotoRuntime::start_with_outbound(
        &config,
        outbound,
        Some((direct_addr, direct_lis)),
        None,
    );

    let (hello, client_random) = build_fake_tls_hello(&secret, 0x42);
    let mut client = TcpStream::connect(direct_addr).await.unwrap();
    client.write_all(&hello).await.unwrap();

    // Читаем ServerHello + ChangeCipherSpec + ApplicationData и проверяем HMAC server_random.
    let (t1, b1) = timeout(STEP, read_tls_record(&mut client)).await.unwrap();
    let (t2, b2) = timeout(STEP, read_tls_record(&mut client)).await.unwrap();
    let (t3, b3) = timeout(STEP, read_tls_record(&mut client)).await.unwrap();
    assert_eq!((t1, t2, t3), (0x16, 0x14, 0x17));

    let mut full = Vec::new();
    for (ty, body) in [(t1, &b1), (t2, &b2), (t3, &b3)] {
        full.extend_from_slice(&[ty, 0x03, 0x03]);
        full.extend_from_slice(&(body.len() as u16).to_be_bytes());
        full.extend_from_slice(body);
    }
    let got_random = full[11..43].to_vec();
    full[11..43].fill(0);
    let mut mac = SimpleHmac::<Sha256>::new_from_slice(&secret).unwrap();
    mac.update(&client_random);
    mac.update(&full);
    let expected_random = mac.finalize().into_bytes();
    assert_eq!(got_random.as_slice(), expected_random.as_slice());

    // Отправляем obfuscated2 и полезную нагрузку внутри TLS ApplicationData.
    let (obf, mut c_send, mut c_recv) = build_client_obfuscated2(&secret, CONN_TYPE_SECURE, 2);
    write_tls_app_data(&mut client, &obf).await;

    let payload = b"hello-fake-tls-mtproto";
    let mut enc_payload = payload.to_vec();
    c_send.apply_keystream(&mut enc_payload);
    write_tls_app_data(&mut client, &enc_payload).await;

    let (rt, mut reply) = timeout(STEP, read_tls_record(&mut client)).await.unwrap();
    assert_eq!(rt, 0x17);
    c_recv.apply_keystream(&mut reply);
    let expected: Vec<u8> = payload.iter().map(|b| b ^ 0x5a).collect();
    assert_eq!(reply, expected);
    assert_eq!(runtime.guard().active_connections_total(), 1);

    // Повтор того же ClientHello обязан быть отклонён антиповтором (EOF без ServerHello).
    let mut replay_client = TcpStream::connect(direct_addr).await.unwrap();
    replay_client.write_all(&hello).await.unwrap();
    let mut replay_out = Vec::new();
    timeout(STEP, replay_client.read_to_end(&mut replay_out))
        .await
        .unwrap()
        .unwrap();
    assert!(replay_out.is_empty());

    drop(client);
    timeout(STEP, runtime.shutdown()).await.unwrap().unwrap();
    dc_task.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn raw_obfuscated2_roundtrip_and_shutdown_revokes_active_client() {
    let (dc_addr, dc_task) = spawn_mock_dc().await;
    let secret = TelegramUserSpec::parse_secret_key(TEST_SECRET_HEX).unwrap();
    let mut dc_overrides = HashMap::new();
    dc_overrides.insert(2, vec![dc_addr.to_string()]);

    let raw_lis = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let raw_addr = raw_lis.local_addr().unwrap();
    let config = ValidatedConfig {
        proxy_config: TelegramProxyConfig {
            tls_domain: String::new(),
            dc_overrides,
            users: vec![TelegramUserSpec {
                id: "u1".to_owned(),
                secret_key: secret,
                allow_mtproto: false,
                allow_web: true,
                max_ips: 0,
            }],
        },
        upstreams: Vec::new(),
        direct_listen: None,
        raw_listen: Some(raw_addr),
    };

    let outbound: Arc<dyn Outbound> = Arc::new(EgressOutbound::new(&config.upstreams));
    let runtime = MtprotoRuntime::start_with_outbound(
        &config,
        outbound,
        None,
        Some((raw_addr, raw_lis)),
    );

    let mut client = TcpStream::connect(raw_addr).await.unwrap();
    let (obf, mut c_send, mut c_recv) =
        build_client_obfuscated2(&secret, CONN_TYPE_INTERMEDIATE, 2);
    client.write_all(&obf).await.unwrap();

    let payload = b"raw-web-mtproto-payload";
    let mut enc = payload.to_vec();
    c_send.apply_keystream(&mut enc);
    client.write_all(&enc).await.unwrap();

    let mut reply = vec![0u8; payload.len()];
    timeout(STEP, client.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    c_recv.apply_keystream(&mut reply);
    let expected: Vec<u8> = payload.iter().map(|b| b ^ 0x5a).collect();
    assert_eq!(reply, expected);
    assert_eq!(runtime.guard().active_connections_total(), 1);

    // B40: остановка немедленно обрывает активное соединение клиента и обнуляет счётчик.
    let guard = Arc::clone(runtime.guard());
    timeout(STEP, runtime.shutdown()).await.unwrap().unwrap();
    assert_eq!(guard.active_connections_total(), 0);

    let mut eof_buf = [0u8; 8];
    let n = timeout(STEP, client.read(&mut eof_buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 0);
    dc_task.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn socks5_failover_with_rfc1929_auth_reaches_mock_dc() {
    let (dc_addr, dc_task) = spawn_mock_dc().await;

    // Заведомо недоступный порт для первичного SOCKS5 (закрываем слушатель сразу).
    let dead_port = {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        l.local_addr().unwrap().port()
    };

    // Живой локальный SOCKS5 с RFC 1929 аутентификацией `alice:pass123`.
    let socks_lis = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let socks_addr = socks_lis.local_addr().unwrap();
    let (used_tx, used_rx) = oneshot::channel::<()>();
    let socks_task = tokio::spawn(async move {
        let (mut s, _) = socks_lis.accept().await.unwrap();
        let mut greet = [0u8; 4];
        s.read_exact(&mut greet).await.unwrap();
        assert_eq!(greet, [0x05, 0x02, 0x00, 0x02]);
        s.write_all(&[0x05, 0x02]).await.unwrap();

        let mut auth_hdr = [0u8; 2];
        s.read_exact(&mut auth_hdr).await.unwrap();
        assert_eq!(auth_hdr[0], 0x01);
        let mut user = vec![0u8; usize::from(auth_hdr[1])];
        s.read_exact(&mut user).await.unwrap();
        let mut plen = [0u8; 1];
        s.read_exact(&mut plen).await.unwrap();
        let mut pass = vec![0u8; usize::from(plen[0])];
        s.read_exact(&mut pass).await.unwrap();
        assert_eq!(user, b"alice");
        assert_eq!(pass, b"pass123");
        s.write_all(&[0x01, 0x00]).await.unwrap();

        let mut req = [0u8; 10];
        s.read_exact(&mut req).await.unwrap();
        assert_eq!(&req[0..4], &[0x05, 0x01, 0x00, 0x01]);
        let ip = Ipv4Addr::new(req[4], req[5], req[6], req[7]);
        let port = u16::from_be_bytes([req[8], req[9]]);
        let mut upstream = TcpStream::connect((ip, port)).await.unwrap();
        s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
            .await
            .unwrap();
        let _ = used_tx.send(());
        let _ = tokio::io::copy_bidirectional(&mut s, &mut upstream).await;
    });

    let upstreams = vec![
        UpstreamSpec {
            id: "dead".to_owned(),
            kind: UpstreamKind::Socks5,
            device: String::new(),
            address: format!("127.0.0.1:{dead_port}"),
            username: String::new(),
            password: None,
            weight: 100,
            enabled: true,
        },
        UpstreamSpec {
            id: "live".to_owned(),
            kind: UpstreamKind::Socks5,
            device: String::new(),
            address: socks_addr.to_string(),
            username: "alice".to_owned(),
            password: Some(SecretString::new("pass123")),
            weight: 1,
            enabled: true,
        },
    ];

    let secret = TelegramUserSpec::parse_secret_key(TEST_SECRET_HEX).unwrap();
    let mut dc_overrides = HashMap::new();
    dc_overrides.insert(2, vec![dc_addr.to_string()]);
    let raw_lis = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let raw_addr = raw_lis.local_addr().unwrap();
    let config = ValidatedConfig {
        proxy_config: TelegramProxyConfig {
            tls_domain: String::new(),
            dc_overrides,
            users: vec![TelegramUserSpec {
                id: "u1".to_owned(),
                secret_key: secret,
                allow_mtproto: false,
                allow_web: true,
                max_ips: 0,
            }],
        },
        upstreams,
        direct_listen: None,
        raw_listen: Some(raw_addr),
    };

    let outbound: Arc<dyn Outbound> = Arc::new(EgressOutbound::new(&config.upstreams));
    let runtime = MtprotoRuntime::start_with_outbound(
        &config,
        outbound,
        None,
        Some((raw_addr, raw_lis)),
    );

    let mut client = TcpStream::connect(raw_addr).await.unwrap();
    let (obf, mut c_send, mut c_recv) =
        build_client_obfuscated2(&secret, CONN_TYPE_INTERMEDIATE, 2);
    client.write_all(&obf).await.unwrap();
    let payload = b"via-socks5-failover";
    let mut enc = payload.to_vec();
    c_send.apply_keystream(&mut enc);
    client.write_all(&enc).await.unwrap();

    let mut reply = vec![0u8; payload.len()];
    timeout(STEP, client.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    c_recv.apply_keystream(&mut reply);
    let expected: Vec<u8> = payload.iter().map(|b| b ^ 0x5a).collect();
    assert_eq!(reply, expected);
    timeout(STEP, used_rx).await.unwrap().unwrap();

    timeout(STEP, runtime.shutdown()).await.unwrap().unwrap();
    socks_task.abort();
    dc_task.abort();
}
