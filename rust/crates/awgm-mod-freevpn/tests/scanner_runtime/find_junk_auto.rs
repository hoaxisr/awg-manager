//! `find-junk` с подбором вида (B89).

use super::*;

const KINDS: [&str; 3] = ["quic_initial", "dns", "dtls"];

/// Вид и мусор попытки.
fn tried(status: &FindJunkStatus) -> Vec<(&str, (u16, u16, u16))> {
    status
        .attempts
        .iter()
        .map(|a| (a.profile.as_str(), (a.awg.jc, a.awg.jmin, a.awg.jmax)))
        .collect()
}

// Виды идут по кругу, каждый — с сигнатурой, и движок получает её вместе с мусором попытки.
#[tokio::test]
async fn find_junk_auto_cycles_profiles() {
    let (status, stdin) = find_junk_run("fv-fj-auto", "auto", 3, 11).await;
    assert_eq!(status.i1_profile, "auto");
    assert_eq!(status.attempts.iter().map(|a| a.profile.as_str()).collect::<Vec<_>>(), KINDS);
    for (attempt, sent) in status.attempts.iter().zip(&stdin) {
        assert!(!attempt.awg.i1.is_empty(), "{}", attempt.profile);
        assert!(!sent["awg"]["i"][0].as_str().unwrap().is_empty(), "{}", attempt.profile);
        assert_eq!(sent["awg"]["jc"], attempt.awg.jc);
    }
    let signatures: std::collections::BTreeSet<_> =
        stdin.iter().map(|p| p["awg"]["i"][0].to_string()).collect();
    assert_eq!(signatures.len(), 3, "у каждого вида своя сигнатура");
}

// Испробованным считается вид вместе с мусором: тот же мусор с другим видом идёт как есть.
#[tokio::test]
async fn find_junk_auto_does_not_repeat() {
    let junk = |salt: u64| -> Vec<_> { (1..=30).map(|n| find_junk_of(attempt_salt(salt, n))).collect() };
    // Повтор мусора у попыток одного вида (номера равны по модулю 3) либо разных.
    let collides = |salt: u64, same_kind: bool| {
        let junk = junk(salt);
        (0..30).any(|i| (0..i).any(|j| junk[i] == junk[j] && (i % 3 == j % 3) == same_kind))
    };

    let salt = (0..50_000).find(|s| collides(*s, true)).expect("соль с повтором у одного вида");
    let (status, _) = find_junk_run("fv-fj-auto-same", "auto", 30, salt).await;
    let all = tried(&status);
    assert_eq!(all.len(), 30);
    for (i, t) in all.iter().enumerate() {
        assert!(!all[..i].contains(t), "попытка {} повторяет прежнюю: {t:?}", i + 1);
    }

    let salt = (0..50_000)
        .find(|s| collides(*s, false) && !collides(*s, true))
        .expect("соль с повтором у разных видов");
    let (status, _) = find_junk_run("fv-fj-auto-other", "auto", 30, salt).await;
    let sent: Vec<_> = tried(&status).into_iter().map(|(_, junk)| junk).collect();
    assert_eq!(sent, junk(salt));
}

#[tokio::test]
async fn find_junk_status_tells_sample() {
    let (status, stdin) = find_junk_run("fv-fj-sample", "none", 1, 5).await;
    assert_eq!(status.sample as usize, stdin[0]["endpoints"].as_array().unwrap().len());
    assert_eq!(status.sample as usize, DEFAULT_PREFIXES.len());
}

// Свободного ключа нет и Cloudflare регистрацию не дал: ручной скан пошёл бы ключом туннеля,
// подбор — отказ, движок не запускается.
#[tokio::test]
async fn find_junk_never_takes_a_tunnel_key() {
    let primary = sample_account("fj-busy", [79u8; 32]);
    let key = primary.public_key.clone();
    let (d, fake, st) = make_runtime_state(
        "fv-fj-busy",
        with_tunnel("t-fjbusy", primary),
        Some("#!/bin/sh\ntouch \"$(dirname \"$0\")/ran\"\n"),
        KILL_GRACE,
    )
    .await;
    fake.rule("GET", "/tunnels", 200, json!([own_tunnel("t-fjbusy", &key)]));

    let err = st
        .scanner()
        .start_find_junk(st.clone(), FindJunkRequest::default(), 1, 4000)
        .await
        .unwrap_err();

    assert_eq!(err.code(), "freevpn.key_in_use");
    let status = st.scanner().find_junk_status();
    assert_eq!((status.running, status.stage), (false, ScanStage::Failed));
    st.scanner().shutdown().await;
    assert!(!d.join("mod/bin/ran").exists());
}
