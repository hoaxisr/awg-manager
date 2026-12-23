//! Парные офлайн регрессионные тесты паритета Go/Rust для импорта/экспорта WARP,
//! нормализации полей и отклонения некорректных входов (wave7).
//!
//! Зеркальный файл на стороне Go: `internal/warpscout/wave7_parity_test.go`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use sha2::{Digest, Sha256};

use awgm_mod_freevpn::error::FreeVpnError;
use awgm_mod_freevpn::warp::{
    AwgParams, ConfOptions, DEFAULT_MTU, DEFAULT_TUNNEL_IPV4, MAX_IMPORT_BYTES, Protocol,
    TokenOrigin, WARP_PEER_PUBLIC_KEY, WarpAccount, build_conf, build_conf_with_options,
    normalize_content_padding, normalize_tunnel_ipv4, parse_account_import, public_key_of,
};

const WAVE7_SYNTH_TOKEN_A: &str = "tok-synth-alpha-1111";
const WAVE7_SYNTH_TOKEN_B: &str = "tok-synth-beta-2222";
const WAVE7_SYNTH_LICENSE_A: &str = "lic-synth-alpha-3333";
const WAVE7_SYNTH_LICENSE_B: &str = "lic-synth-beta-4444";
const WAVE7_ENDPOINT: &str = "162.159.192.10:2408";
const WAVE7_NOW_UNIX: i64 = 1_700_000_000;
const WAVE7_NESTED_MTU: u16 = 1220;

fn wave7_repeated_key_b64(b: u8) -> String {
    B64_STD.encode([b; 32])
}

fn wave7_bytes_b64(raw: &[u8]) -> String {
    B64_STD.encode(raw)
}

fn wave7_expected_imported_id(pub_key: &str) -> String {
    let sum = Sha256::digest(pub_key.as_bytes());
    let p = &sum[..4];
    format!("imported-{:02x}{:02x}{:02x}{:02x}", p[0], p[1], p[2], p[3])
}

fn wave7_must_pub_key(priv_key: &str) -> String {
    public_key_of(priv_key).expect("public_key_of for synthetic key")
}

/// Удаляет значение `PrivateKey` из диагностического вывода при падении теста.
fn wave7_redact_conf(conf: &str) -> String {
    conf.split('\n')
        .map(|line| {
            if line.starts_with("PrivateKey = ") {
                "PrivateKey = <redacted>"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn wave7_assert_conf_eq(label: &str, got: &str, want: &str) {
    assert!(
        got == want,
        "{label}: exported .conf mismatch\n--- got (redacted) ---\n{}\n--- want (redacted) ---\n{}",
        wave7_redact_conf(got),
        wave7_redact_conf(want),
    );
}

fn wave7_assert_no_secret_leak(label: &str, text: &str, secrets: &[&str]) {
    for (idx, secret) in secrets.iter().enumerate() {
        assert!(
            secret.is_empty() || !text.contains(secret),
            "{label}: diagnostic/output leaked synthetic secret #{}",
            idx + 1,
        );
    }
}

fn wave7_zero_awg() -> AwgParams {
    AwgParams {
        signature_profile: String::new(),
        signature_host_preset: String::new(),
        signature_domain: String::new(),
        generated_domain: String::new(),
        jc: 0,
        jmin: 0,
        jmax: 0,
        i1: String::new(),
        i2: String::new(),
        i3: String::new(),
        i4: String::new(),
        i5: String::new(),
        timing_jitter: false,
        content_padding: String::new(),
        random_trailers: false,
        disable_cookies: false,
    }
}

#[test]
fn wave7_parity_import_json_formats_and_precedence() {
    let priv11 = wave7_repeated_key_b64(0x11);
    let priv22 = wave7_repeated_key_b64(0x22);
    let priv33 = wave7_repeated_key_b64(0x33);
    let peer44 = wave7_repeated_key_b64(0x44);
    let pub11 = wave7_must_pub_key(&priv11);
    let pub22 = wave7_must_pub_key(&priv22);
    let pub33 = wave7_must_pub_key(&priv33);

    let client22 = wave7_bytes_b64(&[0x22; 3]);
    let client33 = wave7_bytes_b64(&[0x33; 3]);
    let client55 = wave7_bytes_b64(&[0x55; 3]);
    let client_bound = wave7_bytes_b64(&[0x00, 0x7f, 0xff]);
    let client_res_bound = wave7_bytes_b64(&[0, 128, 255]);

    // 1. BOM + data envelope override precedence.
    let raw_env = format!(
        "\u{feff}  \n{{\
        \"data\":{{\
            \"id\":\"data-id-1\",\
            \"token\":\"{WAVE7_SYNTH_TOKEN_A}\",\
            \"private_key\":\"{priv11}\",\
            \"address_v4\":\"172.16.0.10/32\",\
            \"address_v6\":\"2606:4700:0110:0000::00AB/128\",\
            \"client_id\":\"{client22}\",\
            \"license\":\"{WAVE7_SYNTH_LICENSE_A}\",\
            \"account_type\":\"free\",\
            \"warp_plus\":false\
        }},\
        \"id\":\"top-id-2\",\
        \"token\":\"{WAVE7_SYNTH_TOKEN_B}\",\
        \"private_key\":\"{priv22}\",\
        \"address_v4\":\"172.16.0.20/24\",\
        \"license_key\":\"{WAVE7_SYNTH_LICENSE_B}\",\
        \"account_type\":\"unlimited\",\
        \"config\":{{\
            \"client_id\":\"{client33}\",\
            \"peers\":[{{\"public_key\":\"{peer44}\"}}],\
            \"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.99\",\"v6\":\"2606:4700:110::99/128\"}}}}\
        }}\
        }}"
    );
    let acct = parse_account_import(&raw_env, WAVE7_NOW_UNIX).expect("data envelope import");
    assert_eq!(acct.id, "top-id-2");
    assert!(acct.has_token);
    assert!(acct.imported);
    assert!(acct.token == WAVE7_SYNTH_TOKEN_B, "top-level token must override data.token");
    assert!(acct.private_key == priv22, "top-level private_key must override data.private_key");
    assert!(acct.license == WAVE7_SYNTH_LICENSE_B, "top-level license_key must override data.license");
    assert_eq!(acct.public_key, pub22);
    assert_eq!(acct.peer_public_key, peer44);
    assert_eq!(acct.address_v4, "172.16.0.20/24");
    assert_eq!(acct.address_v6, "2606:4700:110::ab/128");
    assert_eq!(acct.client_id, client22);
    assert_eq!(acct.reserved(), [0x22, 0x22, 0x22]);
    assert_eq!(acct.account_type, "unlimited");
    assert!(acct.warp_plus);
    assert_eq!(acct.created_at_unix, WAVE7_NOW_UNIX);

    // 2. camelCase aliases (secretKey, deviceId, accessToken) and bare IPv6 canonicalization.
    let raw_alias = format!(
        "{{\
        \"deviceId\":\"dev.alias_01-a\",\
        \"accessToken\":\"{WAVE7_SYNTH_TOKEN_A}\",\
        \"secretKey\":\"{priv33}\",\
        \"peerPublicKey\":\"{peer44}\",\
        \"addressV4\":\"10.66.66.2/32\",\
        \"addressV6\":\"fd00:0000:0000:0001::0002\",\
        \"clientId\":\"{client55}\",\
        \"licenseKey\":\"{WAVE7_SYNTH_LICENSE_A}\",\
        \"accountType\":\"team\",\
        \"warpPlus\":false\
        }}"
    );
    let acct_alias = parse_account_import(&raw_alias, WAVE7_NOW_UNIX).expect("camelCase aliases");
    assert_eq!(acct_alias.id, "dev.alias_01-a");
    assert!(acct_alias.has_token);
    assert!(acct_alias.token == WAVE7_SYNTH_TOKEN_A, "alias accessToken mismatch");
    assert_eq!(acct_alias.public_key, pub33);
    assert_eq!(acct_alias.peer_public_key, peer44);
    assert_eq!(acct_alias.address_v4, "10.66.66.2");
    assert_eq!(acct_alias.address_v6, "fd00:0:0:1::2");
    assert_eq!(acct_alias.client_id, client55);
    assert_eq!(acct_alias.reserved(), [0x55, 0x55, 0x55]);
    assert_eq!(acct_alias.account_type, "team");
    assert!(acct_alias.warp_plus);
    assert!(acct_alias.license == WAVE7_SYNTH_LICENSE_A, "alias licenseKey mismatch");

    // 3. id without token keeps id; client_id overrides invalid reserved.
    let raw_id_only = format!(
        "{{\"id\":\"id-only-1\",\"private_key\":\"{priv11}\",\"client_id\":\"{client_bound}\",\"reserved\":[999]}}"
    );
    let acct_id_only = parse_account_import(&raw_id_only, WAVE7_NOW_UNIX).expect("id-only import");
    assert_eq!(acct_id_only.id, "id-only-1");
    assert!(!acct_id_only.has_token);
    assert!(acct_id_only.token.is_empty());
    assert_eq!(acct_id_only.account_type, "imported");
    assert_eq!(acct_id_only.client_id, client_bound);
    assert_eq!(acct_id_only.reserved(), [0x00, 0x7f, 0xff]);

    // 4. token without id drops token and derives imported-<sha256[:4]>.
    let raw_tok_only = format!(
        "{{\"token\":\"{WAVE7_SYNTH_TOKEN_A}\",\"private_key\":\"{priv11}\",\"reserved\":[]}}"
    );
    let acct_tok_only =
        parse_account_import(&raw_tok_only, WAVE7_NOW_UNIX).expect("token-only import");
    assert_eq!(acct_tok_only.id, wave7_expected_imported_id(&pub11));
    assert!(!acct_tok_only.has_token);
    assert!(acct_tok_only.token.is_empty());
    assert_eq!(acct_tok_only.account_type, "imported");
    assert!(acct_tok_only.client_id.is_empty());
    assert_eq!(acct_tok_only.reserved(), [0, 0, 0]);

    // 5. premium_data promotes free tier; uppercase FREE stays non-plus; non-int reserved ignored.
    let raw_promoted = format!(
        "{{\"private_key\":\"{priv11}\",\"account\":{{\"account_type\":\"free\",\"warp_plus\":false,\"premium_data\":5000}},\"reserved\":[0,128,255]}}"
    );
    let acct_promoted =
        parse_account_import(&raw_promoted, WAVE7_NOW_UNIX).expect("premium_data import");
    assert_eq!(acct_promoted.account_type, "free");
    assert!(acct_promoted.warp_plus);
    assert_eq!(acct_promoted.client_id, client_res_bound);
    assert_eq!(acct_promoted.reserved(), [0, 128, 255]);

    let raw_upper_free = format!(
        "{{\"private_key\":\"{priv11}\",\"account_type\":\"FREE\",\"warp_plus\":true,\"reserved\":[\"x\",\"y\",\"z\"]}}"
    );
    let acct_upper =
        parse_account_import(&raw_upper_free, WAVE7_NOW_UNIX).expect("uppercase FREE import");
    assert_eq!(acct_upper.account_type, "FREE");
    assert!(!acct_upper.warp_plus);
    assert!(acct_upper.client_id.is_empty());
    assert_eq!(acct_upper.reserved(), [0, 0, 0]);
}

#[test]
fn wave7_parity_import_toml_formats_and_normalization() {
    let priv55 = wave7_repeated_key_b64(0x55);
    let peer66 = wave7_repeated_key_b64(0x66);
    let priv77 = wave7_repeated_key_b64(0x77);
    let pub55 = wave7_must_pub_key(&priv55);
    let pub77 = wave7_must_pub_key(&priv77);
    let client_seq = wave7_bytes_b64(&[0x11, 0x22, 0x33]);

    // 1. Full TOML with BOM, section header, mixed quotes and inline comment.
    let raw_full = format!(
        "\u{feff}# wgcf style fixture\n\
        [account]\n\
        id = \"toml-dev.01\"\n\
        token = \"{WAVE7_SYNTH_TOKEN_A}\"\n\
        private_key = {priv55} # inline comment\n\
        peer_public_key = '{peer66}'\n\
        address_v4 = \" 10.99.0.5/24 \"\n\
        address_v6 = '2606:4700:0110::0005/128'\n\
        client_id = \"{client_seq}\"\n\
        license = \"{WAVE7_SYNTH_LICENSE_A}\"\n\
        account_type = 'limited'\n"
    );
    let acct = parse_account_import(&raw_full, WAVE7_NOW_UNIX).expect("full toml import");
    assert_eq!(acct.id, "toml-dev.01");
    assert!(acct.has_token);
    assert!(acct.imported);
    assert!(acct.token == WAVE7_SYNTH_TOKEN_A, "toml token mismatch");
    assert!(acct.private_key == priv55, "toml private_key mismatch");
    assert_eq!(acct.public_key, pub55);
    assert_eq!(acct.peer_public_key, peer66);
    assert_eq!(acct.address_v4, "10.99.0.5/24");
    assert_eq!(acct.address_v6, "2606:4700:110::5/128");
    assert_eq!(acct.client_id, client_seq);
    assert_eq!(acct.reserved(), [0x11, 0x22, 0x33]);
    assert_eq!(acct.account_type, "limited");
    assert!(acct.warp_plus);
    assert!(acct.license == WAVE7_SYNTH_LICENSE_A, "toml license mismatch");

    // 2. Minimal uppercase CRLF tokenless TOML defaults.
    let raw_min = format!("PRIVATE_KEY = '{priv77}'\r\n");
    let acct_min = parse_account_import(&raw_min, WAVE7_NOW_UNIX).expect("minimal toml import");
    assert_eq!(acct_min.id, wave7_expected_imported_id(&pub77));
    assert!(!acct_min.has_token);
    assert!(acct_min.token.is_empty());
    assert_eq!(acct_min.peer_public_key, WARP_PEER_PUBLIC_KEY);
    assert_eq!(acct_min.address_v4, DEFAULT_TUNNEL_IPV4);
    assert!(acct_min.address_v6.is_empty());
    assert!(acct_min.client_id.is_empty());
    assert_eq!(acct_min.account_type, "imported");
    assert!(!acct_min.warp_plus);
}

#[test]
fn wave7_parity_import_wg_conf_formats_and_precedence() {
    let priv11 = wave7_repeated_key_b64(0x11);
    let priv22 = wave7_repeated_key_b64(0x22);
    let peer33 = wave7_repeated_key_b64(0x33);
    let priv44 = wave7_repeated_key_b64(0x44);
    let pub11 = wave7_must_pub_key(&priv11);
    let pub22 = wave7_must_pub_key(&priv22);

    let client11 = wave7_bytes_b64(&[0x11; 3]);
    let client_aa = wave7_bytes_b64(&[0xaa; 3]);
    let client_bb = wave7_bytes_b64(&[0xbb; 3]);
    let client_7_14_21 = wave7_bytes_b64(&[7, 14, 21]);
    let client_12_34_56 = wave7_bytes_b64(&[12, 34, 56]);

    // 1. Headerless conf with IPv6-first Address and bracketed Reserved.
    let raw_headerless = format!(
        "\u{feff}PrivateKey = {priv11} ; inline semicolon comment\r\n\
        Address = 2606:4700:110:0::77/128, 172.16.0.77/32\r\n\
        Reserved = [7, 14, 21]\r\n"
    );
    let acct1 = parse_account_import(&raw_headerless, WAVE7_NOW_UNIX).expect("headerless conf");
    assert_eq!(acct1.id, wave7_expected_imported_id(&pub11));
    assert!(!acct1.has_token);
    assert!(acct1.imported);
    assert_eq!(acct1.address_v4, "172.16.0.77");
    assert_eq!(acct1.address_v6, "2606:4700:110::77/128");
    assert_eq!(acct1.client_id, client_7_14_21);
    assert_eq!(acct1.reserved(), [7, 14, 21]);
    assert_eq!(acct1.peer_public_key, WARP_PEER_PUBLIC_KEY);

    // 2. Semicolon comment ClientID takes precedence over Reserved.
    let raw_semi = format!(
        "; ClientID = {client11}\n\
        PrivateKey = {priv11}\n\
        Reserved = [7, 14, 21]\n"
    );
    let acct2 = parse_account_import(&raw_semi, WAVE7_NOW_UNIX).expect("semicolon client_id");
    assert_eq!(acct2.client_id, client11);
    assert_eq!(acct2.reserved(), [0x11, 0x11, 0x11]);

    // 3. Section overrides, first Address wins, unknown [Other] section ignored.
    let raw_sections = format!(
        "# Reserved = 1, 2, 3\n\
        # Client_ID = {client_aa}\n\
        [INTERFACE]\n\
        PrivateKey = {priv22}\n\
        Address = 172.16.0.41/24\n\
        Address = 172.16.0.42/32\n\
        Address = 2606:4700:110::41\n\
        Address = 2606:4700:110::42/128\n\
        Reserved = 40, 50, 60\n\
        client_id = {client_bb}\n\
        [Other]\n\
        PrivateKey = invalid-must-ignore\n\
        PublicKey = invalid-must-ignore\n\
        [PEER]\n\
        PublicKey = {peer33} # peer comment\n\
        Reserved = 90, 91, 92\n"
    );
    let acct3 = parse_account_import(&raw_sections, WAVE7_NOW_UNIX).expect("section precedence");
    assert_eq!(acct3.public_key, pub22);
    assert_eq!(acct3.peer_public_key, peer33);
    assert_eq!(acct3.address_v4, "172.16.0.41/24");
    assert_eq!(acct3.address_v6, "2606:4700:110::41");
    assert_eq!(acct3.client_id, client_bb);
    assert_eq!(acct3.reserved(), [0xbb, 0xbb, 0xbb]);

    // 4. [Peer] Reserved fallback when [Interface] omits both Reserved and ClientID.
    let raw_peer_res = format!(
        "[Interface]\n\
        PrivateKey = {priv44}\n\
        [Peer]\n\
        Reserved = 12, 34, 56\n"
    );
    let acct4 = parse_account_import(&raw_peer_res, WAVE7_NOW_UNIX).expect("peer reserved");
    assert_eq!(acct4.client_id, client_12_34_56);
    assert_eq!(acct4.reserved(), [12, 34, 56]);
}

#[test]
fn wave7_parity_import_rejections_and_secret_free_diagnostics() {
    let priv11 = wave7_repeated_key_b64(0x11);
    let key31 = wave7_bytes_b64(&[0x11; 31]);
    let key33 = wave7_bytes_b64(&[0x11; 33]);
    let client2 = wave7_bytes_b64(&[0x11, 0x22]);
    let client4 = wave7_bytes_b64(&[0x11, 0x22, 0x33, 0x44]);

    // Граница размера: ровно 64 KiB принимается, 64 KiB + 1 отклоняется.
    let exact_prefix = format!("{{\"private_key\":\"{priv11}\"");
    let exact_suffix = "}";
    let pad_len = MAX_IMPORT_BYTES - exact_prefix.len() - exact_suffix.len();
    let exact_64kib = format!("{exact_prefix}{}{exact_suffix}", " ".repeat(pad_len));
    assert_eq!(exact_64kib.len(), MAX_IMPORT_BYTES);
    parse_account_import(&exact_64kib, WAVE7_NOW_UNIX).expect("exact 64 KiB JSON accepted");

    let over_64kib = format!("{exact_prefix}{}{exact_suffix}", " ".repeat(pad_len + 1));
    let over_err = parse_account_import(&over_64kib, WAVE7_NOW_UNIX).expect_err("64 KiB + 1");
    assert!(matches!(over_err, FreeVpnError::InvalidInput(_)));
    assert_eq!(over_err.http_status(), 400);

    // Граница длины id: 64 символа принимается, 65 отклоняется.
    let valid_id64 = format!("a{}", "9".repeat(63));
    let valid_id_raw = format!("{{\"private_key\":\"{priv11}\",\"id\":\"{valid_id64}\"}}");
    let valid_id_acct =
        parse_account_import(&valid_id_raw, WAVE7_NOW_UNIX).expect("64-char id accepted");
    assert_eq!(valid_id_acct.id, valid_id64);

    let id65 = format!("a{}", "9".repeat(64));
    let reject_cases = [
        ("bom only", "\u{feff}   \r\n\t ".to_owned()),
        ("truncated json", format!("{{\"private_key\":\"{priv11}\",")),
        (
            "json missing private key",
            format!(
                "{{\"id\":\"dev-1\",\"token\":\"{WAVE7_SYNTH_TOKEN_A}\",\"address_v4\":\"172.16.0.5\"}}"
            ),
        ),
        (
            "json 31-byte private key",
            format!("{{\"private_key\":\"{key31}\"}}"),
        ),
        (
            "json 33-byte private key",
            format!("{{\"private_key\":\"{key33}\"}}"),
        ),
        (
            "json ipv4 unspecified",
            format!(
                "{{\"private_key\":\"{priv11}\",\"token\":\"{WAVE7_SYNTH_TOKEN_A}\",\"license\":\"{WAVE7_SYNTH_LICENSE_A}\",\"address_v4\":\"0.0.0.0\"}}"
            ),
        ),
        (
            "json ipv4 loopback",
            format!(
                "{{\"private_key\":\"{priv11}\",\"token\":\"{WAVE7_SYNTH_TOKEN_A}\",\"license\":\"{WAVE7_SYNTH_LICENSE_A}\",\"address_v4\":\"127.0.0.1/32\"}}"
            ),
        ),
        (
            "json ipv4 link-local",
            format!("{{\"private_key\":\"{priv11}\",\"address_v4\":\"169.254.1.1\"}}"),
        ),
        (
            "json ipv4 multicast",
            format!("{{\"private_key\":\"{priv11}\",\"address_v4\":\"224.0.0.1\"}}"),
        ),
        (
            "json ipv4 broadcast",
            format!("{{\"private_key\":\"{priv11}\",\"address_v4\":\"255.255.255.255\"}}"),
        ),
        (
            "json ipv4 prefix zero",
            format!("{{\"private_key\":\"{priv11}\",\"address_v4\":\"10.0.0.1/0\"}}"),
        ),
        (
            "json ipv4 prefix 33",
            format!("{{\"private_key\":\"{priv11}\",\"address_v4\":\"10.0.0.1/33\"}}"),
        ),
        (
            "json ipv6 in address_v4",
            format!("{{\"private_key\":\"{priv11}\",\"address_v4\":\"2606:4700::1\"}}"),
        ),
        (
            "json ipv4 newline injection",
            format!("{{\"private_key\":\"{priv11}\",\"address_v4\":\"172.16.0.2\\nPostUp = x\"}}"),
        ),
        (
            "json ipv6 prefix 129",
            format!("{{\"private_key\":\"{priv11}\",\"address_v6\":\"2606:4700:110::1/129\"}}"),
        ),
        (
            "json ipv6 non-numeric prefix",
            format!("{{\"private_key\":\"{priv11}\",\"address_v6\":\"2606:4700:110::1/abc\"}}"),
        ),
        (
            "json ipv6 zone with prefix",
            format!("{{\"private_key\":\"{priv11}\",\"address_v6\":\"fe80::1%eth0/64\"}}"),
        ),
        (
            "json reserved too short",
            format!("{{\"private_key\":\"{priv11}\",\"reserved\":[1,2]}}"),
        ),
        (
            "json reserved too long",
            format!("{{\"private_key\":\"{priv11}\",\"reserved\":[1,2,3,4]}}"),
        ),
        (
            "json reserved negative",
            format!("{{\"private_key\":\"{priv11}\",\"reserved\":[-1,0,1]}}"),
        ),
        (
            "json reserved 256",
            format!("{{\"private_key\":\"{priv11}\",\"reserved\":[0,256,1]}}"),
        ),
        (
            "json id leading dot",
            format!("{{\"private_key\":\"{priv11}\",\"id\":\".abc\"}}"),
        ),
        (
            "json id leading hyphen",
            format!("{{\"private_key\":\"{priv11}\",\"id\":\"-abc\"}}"),
        ),
        (
            "json id leading underscore",
            format!("{{\"private_key\":\"{priv11}\",\"id\":\"_abc\"}}"),
        ),
        (
            "json id space",
            format!("{{\"private_key\":\"{priv11}\",\"id\":\"dev 1\"}}"),
        ),
        (
            "json id slash",
            format!("{{\"private_key\":\"{priv11}\",\"id\":\"dev/1\"}}"),
        ),
        (
            "json id backslash",
            format!("{{\"private_key\":\"{priv11}\",\"id\":\"dev\\\\1\"}}"),
        ),
        (
            "json id 65 chars",
            format!("{{\"private_key\":\"{priv11}\",\"id\":\"{id65}\"}}"),
        ),
        (
            "toml bad private key length",
            format!("private_key = '{key31}'\n"),
        ),
        (
            "toml bad peer key",
            format!("private_key = '{priv11}'\npeer_public_key = '{key33}'\n"),
        ),
        (
            "toml bad ipv4",
            format!(
                "private_key = '{priv11}'\naccess_token = '{WAVE7_SYNTH_TOKEN_A}'\nlicense_key = '{WAVE7_SYNTH_LICENSE_A}'\naddress_v4 = '127.0.0.2'\n"
            ),
        ),
        (
            "toml bad client_id 2 bytes",
            format!("private_key = '{priv11}'\nclient_id = '{client2}'\n"),
        ),
        (
            "toml quoted id with trailing comment",
            format!("device_id = 'dev-1' # comment\nprivate_key = '{priv11}'\n"),
        ),
        (
            "conf interface without private key",
            "[Interface]\nAddress = 172.16.0.2/32\n".to_owned(),
        ),
        (
            "conf peer only without private key",
            format!("[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"),
        ),
        (
            "conf bad ipv4 loopback",
            format!("[Interface]\nPrivateKey = {priv11}\nAddress = 127.0.0.1/32\n"),
        ),
        (
            "conf bad ipv6 zone",
            format!("[Interface]\nPrivateKey = {priv11}\nAddress = fe80::1%eth0\n"),
        ),
        (
            "conf bad peer key length",
            format!("[Interface]\nPrivateKey = {priv11}\n[Peer]\nPublicKey = {key31}\n"),
        ),
        (
            "conf reserved 2 bytes",
            format!("[Interface]\nPrivateKey = {priv11}\nReserved = 1, 2\n"),
        ),
        (
            "conf reserved 256",
            format!("[Interface]\nPrivateKey = {priv11}\nReserved = 0, 256, 1\n"),
        ),
        (
            "conf bad client_id 4 bytes",
            format!("[Interface]\nPrivateKey = {priv11}\nClientID = {client4}\n"),
        ),
    ];

    let secrets = [priv11.as_str(), WAVE7_SYNTH_TOKEN_A, WAVE7_SYNTH_LICENSE_A];
    for (name, raw) in reject_cases {
        let Err(err) = parse_account_import(&raw, WAVE7_NOW_UNIX) else {
            panic!("expected rejection for case {name}");
        };
        assert!(
            matches!(err, FreeVpnError::InvalidInput(_)),
            "case {name}: expected InvalidInput, got code={}",
            err.code(),
        );
        assert_eq!(err.http_status(), 400, "case {name}: expected HTTP 400");
        assert_eq!(err.code(), "freevpn.invalid_input", "case {name}");
        wave7_assert_no_secret_leak(name, &err.to_string(), &secrets);
        wave7_assert_no_secret_leak(name, &err.to_body().message, &secrets);
    }

    // Публичная карточка и Debug-вывод WarpAccount не раскрывают секреты.
    let valid_raw = format!(
        "{{\"id\":\"dev-pub-1\",\"token\":\"{WAVE7_SYNTH_TOKEN_A}\",\"private_key\":\"{priv11}\",\"license\":\"{WAVE7_SYNTH_LICENSE_A}\"}}"
    );
    let acct = parse_account_import(&valid_raw, WAVE7_NOW_UNIX).expect("valid account");
    let pub_json = serde_json::to_string(&acct.to_public()).expect("serialize PublicWarpAccount");
    wave7_assert_no_secret_leak("PublicWarpAccount JSON", &pub_json, &secrets);
    let dbg = format!("{acct:?}");
    wave7_assert_no_secret_leak("WarpAccount Debug", &dbg, &secrets);
    assert!(dbg.contains("<redacted>"));
}

#[test]
fn wave7_parity_build_conf_export_parity() {
    let priv11 = wave7_repeated_key_b64(0x11);
    let peer44 = wave7_repeated_key_b64(0x44);
    let pub11 = wave7_must_pub_key(&priv11);
    let client_123 = wave7_bytes_b64(&[1, 2, 3]);

    let imported = parse_account_import(
        &format!(
            "{{\"id\":\"exp-dev-1\",\"token\":\"{WAVE7_SYNTH_TOKEN_A}\",\"private_key\":\"{priv11}\",\"peer_public_key\":\"{peer44}\",\"address_v4\":\"172.16.0.15/24\",\"address_v6\":\"2606:4700:110::15/128\",\"client_id\":\"{client_123}\"}}"
        ),
        WAVE7_NOW_UNIX,
    )
    .expect("export fixture import");

    let awg_full = AwgParams {
        jc: 3,
        jmin: 30,
        jmax: 60,
        i1: "<b 0x1122>".to_owned(),
        i2: "   ".to_owned(),
        i3: "<b 0x3344><c>".to_owned(),
        i4: String::new(),
        i5: "<b 0x5566>".to_owned(),
        content_padding: " 16 - 64 ".to_owned(),
        timing_jitter: true,
        random_trailers: true,
        disable_cookies: true,
        ..wave7_zero_awg()
    };

    // 1. Default build_conf (AWG with sparse I1..I5, AWG 3.0 + AWG 3.1).
    let got_full = build_conf(&imported, &awg_full, Protocol::Awg, WAVE7_ENDPOINT);
    let want_full = format!(
        "[Interface]\n\
        PrivateKey = {priv11}\n\
        Address = 172.16.0.15/24\n\
        DNS = 1.1.1.1, 1.0.0.1\n\
        MTU = 1280\n\
        Jc = 3\n\
        Jmin = 30\n\
        Jmax = 60\n\
        S1 = 0\n\
        S2 = 0\n\
        H1 = 1\n\
        H2 = 2\n\
        H3 = 3\n\
        H4 = 4\n\
        I1 = <b 0x1122>\n\
        I3 = <b 0x3344><c>\n\
        I5 = <b 0x5566>\n\
        ContentPaddingAddition = 16-64\n\
        RekeyAfterTime = 100-120\n\
        RekeyTimeout = 3-7\n\
        RejectAfterTime = 150-180\n\
        KeepaliveTimeout = 5-15\n\
        MaxHandshakeAttempts = 15-20\n\
        RandomTrailers = on\n\
        DisableCookies = on\n\
        \n\
        [Peer]\n\
        PublicKey = {peer44}\n\
        AllowedIPs = 0.0.0.0/0\n\
        Endpoint = {WAVE7_ENDPOINT}\n\
        PersistentKeepalive = 25-35\n"
    );
    wave7_assert_conf_eq("build_conf full AWG", &got_full, &want_full);
    assert!(!got_full.contains("2606:4700:110::15"));

    // 2. Fallback defaults: empty AddressV4, empty PeerPublicKey, jc=0, mtu=0, invalid ContentPadding.
    let minimal_acct = WarpAccount {
        id: String::new(),
        token: String::new(),
        private_key: priv11.clone(),
        public_key: String::new(),
        peer_public_key: String::new(),
        address_v4: String::new(),
        address_v6: String::new(),
        client_id: String::new(),
        account_type: String::new(),
        warp_plus: false,
        license_unverified: false,
        has_token: false,
        imported: false,
        license: String::new(),
        created_at_unix: 0,
        token_origin: TokenOrigin::Unknown,
        api_route: None,
    };
    let awg_zero_jc = AwgParams {
        jc: 0,
        jmin: 40,
        jmax: 70,
        content_padding: "999-10".to_owned(),
        ..wave7_zero_awg()
    };
    let got_fallback = build_conf_with_options(
        &minimal_acct,
        &awg_zero_jc,
        Protocol::Awg,
        WAVE7_ENDPOINT,
        ConfOptions {
            mtu: 0,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        },
    );
    let want_fallback = format!(
        "[Interface]\n\
        PrivateKey = {priv11}\n\
        Address = {DEFAULT_TUNNEL_IPV4}/32\n\
        DNS = 1.1.1.1, 1.0.0.1\n\
        MTU = 1280\n\
        S1 = 0\n\
        S2 = 0\n\
        H1 = 1\n\
        H2 = 2\n\
        H3 = 3\n\
        H4 = 4\n\
        \n\
        [Peer]\n\
        PublicKey = {WARP_PEER_PUBLIC_KEY}\n\
        AllowedIPs = 0.0.0.0/0\n\
        Endpoint = {WAVE7_ENDPOINT}\n\
        PersistentKeepalive = 25\n"
    );
    wave7_assert_conf_eq(
        "build_conf_with_options fallback defaults",
        &got_fallback,
        &want_fallback,
    );

    // 3. ConfOptions gating matrix and Protocol::Wg strip.
    let awg_scalar = AwgParams {
        content_padding: "32".to_owned(),
        ..awg_full.clone()
    };
    let got_awg3_only = build_conf_with_options(
        &imported,
        &awg_scalar,
        Protocol::Awg,
        WAVE7_ENDPOINT,
        ConfOptions {
            mtu: DEFAULT_MTU,
            include_awg3: true,
            include_awg31: false,
            range_keepalive: false,
        },
    );
    let want_awg3_only = format!(
        "[Interface]\n\
        PrivateKey = {priv11}\n\
        Address = 172.16.0.15/24\n\
        DNS = 1.1.1.1, 1.0.0.1\n\
        MTU = 1280\n\
        Jc = 3\n\
        Jmin = 30\n\
        Jmax = 60\n\
        S1 = 0\n\
        S2 = 0\n\
        H1 = 1\n\
        H2 = 2\n\
        H3 = 3\n\
        H4 = 4\n\
        I1 = <b 0x1122>\n\
        I3 = <b 0x3344><c>\n\
        I5 = <b 0x5566>\n\
        ContentPaddingAddition = 32\n\
        RekeyAfterTime = 100-120\n\
        RekeyTimeout = 3-7\n\
        RejectAfterTime = 150-180\n\
        KeepaliveTimeout = 5-15\n\
        MaxHandshakeAttempts = 15-20\n\
        \n\
        [Peer]\n\
        PublicKey = {peer44}\n\
        AllowedIPs = 0.0.0.0/0\n\
        Endpoint = {WAVE7_ENDPOINT}\n\
        PersistentKeepalive = 25\n"
    );
    wave7_assert_conf_eq(
        "AWG3 without AWG31 and scalar keepalive",
        &got_awg3_only,
        &want_awg3_only,
    );

    let got_awg31_only = build_conf_with_options(
        &imported,
        &awg_scalar,
        Protocol::Awg,
        WAVE7_ENDPOINT,
        ConfOptions {
            mtu: DEFAULT_MTU,
            include_awg3: false,
            include_awg31: true,
            range_keepalive: true,
        },
    );
    let want_awg31_only = format!(
        "[Interface]\n\
        PrivateKey = {priv11}\n\
        Address = 172.16.0.15/24\n\
        DNS = 1.1.1.1, 1.0.0.1\n\
        MTU = 1280\n\
        Jc = 3\n\
        Jmin = 30\n\
        Jmax = 60\n\
        S1 = 0\n\
        S2 = 0\n\
        H1 = 1\n\
        H2 = 2\n\
        H3 = 3\n\
        H4 = 4\n\
        I1 = <b 0x1122>\n\
        I3 = <b 0x3344><c>\n\
        I5 = <b 0x5566>\n\
        RandomTrailers = on\n\
        DisableCookies = on\n\
        \n\
        [Peer]\n\
        PublicKey = {peer44}\n\
        AllowedIPs = 0.0.0.0/0\n\
        Endpoint = {WAVE7_ENDPOINT}\n\
        PersistentKeepalive = 25\n"
    );
    wave7_assert_conf_eq("AWG31 without AWG3", &got_awg31_only, &want_awg31_only);

    let got_wg = build_conf_with_options(
        &imported,
        &awg_full,
        Protocol::Wg,
        WAVE7_ENDPOINT,
        ConfOptions {
            mtu: WAVE7_NESTED_MTU,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        },
    );
    let want_wg = format!(
        "[Interface]\n\
        PrivateKey = {priv11}\n\
        Address = 172.16.0.15/24\n\
        DNS = 1.1.1.1, 1.0.0.1\n\
        MTU = 1220\n\
        \n\
        [Peer]\n\
        PublicKey = {peer44}\n\
        AllowedIPs = 0.0.0.0/0\n\
        Endpoint = {WAVE7_ENDPOINT}\n\
        PersistentKeepalive = 25\n"
    );
    wave7_assert_conf_eq("Protocol::Wg strips all AWG fields", &got_wg, &want_wg);

    // 4. Round-trip: export conf -> re-import conf.
    let reimported =
        parse_account_import(&got_full, WAVE7_NOW_UNIX).expect("re-import exported conf");
    assert!(reimported.private_key == priv11, "round-trip private_key mismatch");
    assert_eq!(reimported.public_key, pub11);
    assert_eq!(reimported.peer_public_key, peer44);
    assert_eq!(reimported.address_v4, "172.16.0.15/24");
    assert!(reimported.address_v6.is_empty());
    assert_eq!(reimported.id, wave7_expected_imported_id(&pub11));
    assert!(!reimported.has_token);
    assert!(reimported.token.is_empty());
    assert!(reimported.client_id.is_empty());
    assert_eq!(reimported.account_type, "imported");
    assert!(!reimported.warp_plus);
}

#[test]
fn wave7_parity_field_normalization_helpers() {
    for (input, want) in [
        (" 172.16.0.1/1 ", "172.16.0.1/1"),
        ("172.16.0.1/31", "172.16.0.1/31"),
        ("172.16.0.1/32", "172.16.0.1"),
        ("100.64.0.2/32", "100.64.0.2"),
    ] {
        let got = normalize_tunnel_ipv4(input).expect("valid tunnel ipv4");
        assert_eq!(got, want, "normalize_tunnel_ipv4({input:?})");
    }
    for bad in [
        "169.254.0.1",
        "169.254.255.254/16",
        "224.0.0.251",
        "239.255.255.250",
        "0.0.0.0/32",
        "127.255.255.254/8",
        "255.255.255.255/32",
        "172.16.0.1/33",
        "172.16.0.1/-1",
        "172.16.0.1/abc",
    ] {
        let err = normalize_tunnel_ipv4(bad).expect_err("invalid tunnel ipv4");
        assert!(matches!(err, FreeVpnError::InvalidInput(_)), "bad={bad:?}");
    }

    for (input, want) in [
        ("", ""),
        ("   ", ""),
        ("0", "0"),
        ("65535", "65535"),
        ("00042", "42"),
        ("0-0", "0-0"),
        ("65535-65535", "65535-65535"),
        (" 0010 - 0020 ", "10-20"),
    ] {
        let got = normalize_content_padding(input).expect("valid content padding");
        assert_eq!(got, want, "normalize_content_padding({input:?})");
    }
    for bad in [
        "000001",
        "65536",
        "0-65536",
        "-5",
        "10-",
        "-10",
        "10-20-30",
        "10..20",
        "abc",
    ] {
        let err = normalize_content_padding(bad).expect_err("invalid content padding");
        assert!(matches!(err, FreeVpnError::InvalidInput(_)), "bad={bad:?}");
    }
}

/// Проверяет оставшееся намеренное расхождение D1 и выровненные с Go кейсы D2–D4.
#[test]
fn wave7_parity_documented_divergences() {
    let priv11 = wave7_repeated_key_b64(0x11);

    // D1: Rust намеренно отклоняет управляющие символы в token и license (Go принимает).
    let raw_ctrl_token = format!(
        "{{\"id\":\"dev-div-1\",\"token\":\"tok-a\\ntok-b\",\"private_key\":\"{priv11}\"}}"
    );
    let err_tok =
        parse_account_import(&raw_ctrl_token, WAVE7_NOW_UNIX).expect_err("control char in token");
    assert!(matches!(err_tok, FreeVpnError::InvalidInput(_)));
    assert_eq!(err_tok.http_status(), 400);
    wave7_assert_no_secret_leak("D1 token error", &err_tok.to_string(), &[priv11.as_str(), "tok-a"]);

    let raw_ctrl_lic = format!(
        "{{\"id\":\"dev-div-1\",\"token\":\"{WAVE7_SYNTH_TOKEN_A}\",\"private_key\":\"{priv11}\",\"license\":\"lic-a\\r\\nlic-b\"}}"
    );
    let err_lic =
        parse_account_import(&raw_ctrl_lic, WAVE7_NOW_UNIX).expect_err("control char in license");
    assert!(matches!(err_lic, FreeVpnError::InvalidInput(_)));
    assert_eq!(err_lic.http_status(), 400);
    wave7_assert_no_secret_leak(
        "D1 license error",
        &err_lic.to_string(),
        &[priv11.as_str(), WAVE7_SYNTH_TOKEN_A, "lic-a"],
    );

    // D2 (выровнено с Go): незакрытая скобка в Reserved (.conf) парсится как [10, 20, 30].
    let raw_unclosed = format!("[Interface]\nPrivateKey = {priv11}\nReserved = [10, 20, 30\n");
    let acct_unclosed =
        parse_account_import(&raw_unclosed, WAVE7_NOW_UNIX).expect("unclosed bracket conf");
    assert_eq!(acct_unclosed.client_id, wave7_bytes_b64(&[10, 20, 30]));
    assert_eq!(acct_unclosed.reserved(), [10, 20, 30]);

    // D3 (выровнено с Go): ведущие нули в длине префикса CIDR отклоняются.
    let err_v4_lz = normalize_tunnel_ipv4("172.16.0.5/032").expect_err("leading zero ipv4 /032");
    assert!(matches!(err_v4_lz, FreeVpnError::InvalidInput(_)));
    assert_eq!(err_v4_lz.http_status(), 400);

    let raw_v6_lz = format!("{{\"private_key\":\"{priv11}\",\"address_v6\":\"2606:4700:110::5/064\"}}");
    let err_v6_lz =
        parse_account_import(&raw_v6_lz, WAVE7_NOW_UNIX).expect_err("leading zero ipv6 /064");
    assert!(matches!(err_v6_lz, FreeVpnError::InvalidInput(_)));
    assert_eq!(err_v6_lz.http_status(), 400);

    // D4 (выровнено с Go): quota: null внутри вложенного account сохраняет остальные поля account.
    let raw_null_quota = format!(
        "{{\"private_key\":\"{priv11}\",\"account\":{{\"account_type\":\"limited\",\"quota\":null,\"license\":\"{WAVE7_SYNTH_LICENSE_A}\"}}}}"
    );
    let acct_null_quota =
        parse_account_import(&raw_null_quota, WAVE7_NOW_UNIX).expect("null quota json");
    assert_eq!(acct_null_quota.account_type, "limited");
    assert!(acct_null_quota.warp_plus);
    assert!(
        acct_null_quota.license == WAVE7_SYNTH_LICENSE_A,
        "null quota must preserve account.license"
    );
}
