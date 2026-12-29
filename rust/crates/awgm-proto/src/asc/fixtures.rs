//! Значения маскировки для тестов ядра и модулей.

use crate::tunnel::AwgParams;

pub const HPK: &str = "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=";
// I1 контейнера docker-amneziawg: QUIC Initial с <r 1178> — больше лимита тега NDMS.
pub const CONTAINER_I1: &str = "<b 0xc3><b 0x00000001><b 0x08><r 8><b 0x00><b 0x00><b 0x449e><r 4><r 1178>";
pub const CONTAINER_I1_SPLIT: &str =
    "<b 0xc3><b 0x00000001><b 0x08><r 8><b 0x00><b 0x00><b 0x449e><r 4><r 1000><r 178>";

/// Конфиг 3.1 из Go `nwg/import_awg3_test.go` (`awg3Tunnel`) с S3/S4 и I1–I5.
pub fn awg31() -> AwgParams {
    AwgParams {
        jc: 4,
        jmin: 40,
        jmax: 70,
        s1: 80,
        s2: 90,
        s3: 20,
        s4: 21,
        h1: "1000000-1100000".into(),
        h2: "1200000-1300000".into(),
        h3: "1400000-1500000".into(),
        h4: "1600000-1700000".into(),
        i1: "<b 0x01>".into(),
        i2: "<b 0x02>".into(),
        i3: "<b 0x03>".into(),
        i4: "<b 0x04>".into(),
        i5: "<b 0x05>".into(),
        header_protection_key: HPK.into(),
        content_padding_addition: "16".into(),
        rekey_after_time: "100-120".into(),
        rekey_timeout: "5-7".into(),
        reject_after_time: "180-200".into(),
        keepalive_timeout: "10-12".into(),
        max_handshake_attempts: "5".into(),
        random_trailers: true,
        disable_cookies: true,
        ..AwgParams::default()
    }
}
