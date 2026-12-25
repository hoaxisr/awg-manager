//! Токены сессий/бутстрапа, их фильтр и производные capability профилей.
//!
//! Формат и криптография совместимы с Go `tproxy/session/token.go` и
//! `tproxy/config/config.go`.

use std::collections::HashSet;
use std::fmt;

use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit};
use base64::Engine;
use base64::alphabet;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use hmac::{Mac, SimpleHmac};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::address::parse_loopback_socket_addr;
use crate::config::{CarrierMode, ProfileLimits, ValidatedTproxyConfig};
use crate::relay_types::{Fault, Profile};
use crate::secret::decode_tproxy_profile_secret;

const TOKEN_CONTEXT: &[u8] = b"tproxy-server-token-v1\0";
const TOKEN_FILTER_CONTEXT: &[u8] = b"tproxy-server-token-filter-v1\0";
const CAPABILITY_CONTEXT_V1: &[u8] = b"tdesktop-web-proxy-bridge-v1\n";
const CAPABILITY_CONTEXT_V2: &[u8] = b"tdesktop-web-proxy-bridge-v2\n";

const TOKEN_RANDOM_BYTES: usize = 12;
const TOKEN_NONCE_BYTES: usize = 16;
const TOKEN_BYTES: usize = 32;

/// Назначение подписанного токена.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Токен однократного создания сессии.
    Bootstrap,
    /// Токен существующей сессии.
    Session,
}

impl Kind {
    const fn code(self) -> u8 {
        match self {
            Self::Bootstrap => 1,
            Self::Session => 2,
        }
    }
}

/// Ключ подписи токенов и AES-фильтр их nonce.
///
/// Реализация `Debug` скрывает ключ.
pub struct Tokens {
    key: [u8; 32],
    filter: Aes128,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("key", &"[REDACTED]")
            .field("filter", &"[REDACTED]")
            .finish()
    }
}

impl Tokens {
    /// Создаёт контекст токенов из 32-байтного ключа.
    pub fn new(key: [u8; 32]) -> Self {
        let mut mac =
            <SimpleHmac<Sha256> as KeyInit>::new_from_slice(&key).expect("HMAC accepts any key length");
        mac.update(TOKEN_FILTER_CONTEXT);
        let derived = mac.finalize().into_bytes();
        let filter =
            Aes128::new_from_slice(&derived[..16]).expect("AES-128 key is exactly 16 bytes");
        Self { key, filter }
    }

    /// Выпускает новый случайный токен заданного вида и его SHA-256.
    pub fn issue(&self, kind: Kind) -> Result<(String, [u8; 32]), Fault> {
        let mut random = [0u8; TOKEN_RANDOM_BYTES];
        getrandom::getrandom(&mut random).map_err(|_| Fault::Io)?;
        Ok(self.issue_with_random(kind, random))
    }

    fn issue_with_random(
        &self,
        kind: Kind,
        random: [u8; TOKEN_RANDOM_BYTES],
    ) -> (String, [u8; 32]) {
        let mut input = [0u8; TOKEN_BYTES];
        input[..TOKEN_RANDOM_BYTES].copy_from_slice(&random);
        let tag = self.filter_tag(&input[..TOKEN_RANDOM_BYTES]);
        input[TOKEN_RANDOM_BYTES..TOKEN_NONCE_BYTES].copy_from_slice(&tag);
        let mac = self.token_mac(kind, &input[..TOKEN_NONCE_BYTES]);
        input[TOKEN_NONCE_BYTES..].copy_from_slice(&mac);
        let token = URL_SAFE_NO_PAD.encode(input);
        let digest = Sha256::digest(input);
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&digest);
        (token, hash)
    }

    /// Классифицирует токен в его wire-форме.
    ///
    /// Декодирование base64 намеренно мягче, чем в `token_hash`: неканонические
    /// хвостовые биты и переводы строк распознаются локально, но не дают права
    /// на операцию.
    pub fn classify(&self, token: &str) -> Option<Kind> {
        let decoded = decode_token_base64(token)?;
        self.classify_raw(&decoded)
    }

    /// Классифицирует уже декодированные 32 байта токена.
    pub fn classify_raw(&self, decoded: &[u8]) -> Option<Kind> {
        if decoded.len() != TOKEN_BYTES {
            return None;
        }
        let tag = self.filter_tag(&decoded[..TOKEN_RANDOM_BYTES]);
        if !bool::from(decoded[TOKEN_RANDOM_BYTES..TOKEN_NONCE_BYTES].ct_eq(&tag[..])) {
            return None;
        }
        self.classify_signed(decoded)
    }

    /// Распознаёт подписанный токен, в том числе выпущенный до появления
    /// фильтрующего тега (без проверки тега).
    pub fn signed(&self, decoded: &[u8]) -> bool {
        decoded.len() == TOKEN_BYTES && self.classify_signed(decoded).is_some()
    }

    fn filter_tag(&self, nonce: &[u8]) -> [u8; 4] {
        let mut block = [0u8; 16];
        block[..TOKEN_RANDOM_BYTES].copy_from_slice(&nonce[..TOKEN_RANDOM_BYTES]);
        self.filter.encrypt_block((&mut block).into());
        let mut tag = [0u8; TOKEN_NONCE_BYTES - TOKEN_RANDOM_BYTES];
        tag.copy_from_slice(&block[..4]);
        tag
    }

    fn token_mac(&self, kind: Kind, nonce: &[u8]) -> [u8; 16] {
        let mut mac = <SimpleHmac<Sha256> as KeyInit>::new_from_slice(&self.key)
            .expect("HMAC accepts any key length");
        mac.update(TOKEN_CONTEXT);
        mac.update(&[kind.code()]);
        mac.update(nonce);
        let digest = mac.finalize().into_bytes();
        let mut result = [0u8; 16];
        result.copy_from_slice(&digest[..16]);
        result
    }

    fn classify_signed(&self, decoded: &[u8]) -> Option<Kind> {
        let bootstrap = self.token_mac(Kind::Bootstrap, &decoded[..TOKEN_NONCE_BYTES]);
        let session = self.token_mac(Kind::Session, &decoded[..TOKEN_NONCE_BYTES]);
        let tail = &decoded[TOKEN_NONCE_BYTES..];
        let bootstrap_match = bool::from(tail.ct_eq(&bootstrap[..]));
        let session_match = bool::from(tail.ct_eq(&session[..]));
        if bootstrap_match {
            Some(Kind::Bootstrap)
        } else if session_match {
            Some(Kind::Session)
        } else {
            None
        }
    }
}

fn lenient_raw_url() -> GeneralPurpose {
    GeneralPurpose::new(
        &alphabet::URL_SAFE,
        GeneralPurposeConfig::new()
            .with_encode_padding(false)
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireNone),
    )
}

fn decode_token_base64(input: &str) -> Option<Vec<u8>> {
    let stripped: Vec<u8> = input
        .bytes()
        .filter(|byte| *byte != b'\r' && *byte != b'\n')
        .collect();
    lenient_raw_url().decode(stripped).ok()
}

/// Строго проверяет каноническую wire-форму токена и возвращает SHA-256
/// декодированных 32 байт.
pub fn token_hash(token: &str) -> Result<[u8; 32], Fault> {
    let decoded = decode_token_base64(token).ok_or(Fault::Authentication)?;
    if decoded.len() != TOKEN_BYTES || URL_SAFE_NO_PAD.encode(&decoded) != token {
        return Err(Fault::Authentication);
    }
    let digest = Sha256::digest(&decoded);
    let mut result = [0u8; 32];
    result.copy_from_slice(&digest);
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfilesDocument {
    profiles: Vec<ProfileEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileEntry {
    name: String,
    secret: String,
    backend: String,
    #[serde(default)]
    carrier_mode: Option<String>,
    #[serde(default)]
    limits: ProfileLimits,
}

/// Разбирает `profiles.json`, проверяет записи и выводит capability каждого
/// профиля по правилам Go `loadProfiles`/`DeriveCapability`.
pub fn profiles(
    cfg: &ValidatedTproxyConfig,
    raw_profiles_json: &[u8],
) -> Result<Vec<Profile>, Fault> {
    let text = std::str::from_utf8(raw_profiles_json).map_err(|_| Fault::Protocol)?;
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let document = ProfilesDocument::deserialize(&mut deserializer).map_err(|_| Fault::Protocol)?;
    deserializer.end().map_err(|_| Fault::Protocol)?;

    let max_profiles = cfg.limits.max_profiles as usize;
    if document.profiles.is_empty() {
        return Err(Fault::Protocol);
    }
    if document.profiles.len() > max_profiles {
        return Err(Fault::Limit);
    }

    let mut names = HashSet::with_capacity(document.profiles.len());
    let mut capabilities = HashSet::with_capacity(document.profiles.len());
    let mut result = Vec::with_capacity(document.profiles.len());

    for entry in document.profiles {
        if entry.name.is_empty() || entry.name.len() > 64 {
            return Err(Fault::Protocol);
        }
        if !names.insert(entry.name.clone()) {
            return Err(Fault::Protocol);
        }
        if entry.backend != entry.backend.trim() {
            return Err(Fault::Protocol);
        }
        parse_loopback_socket_addr(&entry.backend).map_err(|_| Fault::Protocol)?;
        let carrier_mode = parse_carrier_mode(entry.carrier_mode.as_deref())?;
        entry
            .limits
            .validate_against_global(&cfg.limits)
            .map_err(|_| Fault::Limit)?;
        let limits = entry.limits.with_defaults(&cfg.limits);
        let mut secret =
            decode_tproxy_profile_secret(&entry.secret).map_err(|_| Fault::Protocol)?;
        let capability = derive_capability(&cfg.public_hostname, &cfg.base_path, &secret);
        secret.fill(0);
        if !capabilities.insert(capability) {
            return Err(Fault::Protocol);
        }
        result.push(Profile {
            name: entry.name,
            backend: entry.backend,
            carrier_mode,
            capability,
            limits,
        });
    }

    Ok(result)
}

fn parse_carrier_mode(raw: Option<&str>) -> Result<CarrierMode, Fault> {
    match raw {
        None | Some("") | Some("https") => Ok(CarrierMode::Https),
        Some("https-lanes") => Ok(CarrierMode::HttpsLanes),
        Some("websocket") => Ok(CarrierMode::WebSocket),
        Some("websocket-lanes") => Ok(CarrierMode::WebSocketLanes),
        Some(_) => Err(Fault::Protocol),
    }
}

fn derive_capability(host: &str, base_path: &str, secret: &[u8]) -> [u8; 32] {
    let mut mac = <SimpleHmac<Sha256> as KeyInit>::new_from_slice(secret)
        .expect("HMAC accepts any key length");
    if base_path.is_empty() {
        mac.update(CAPABILITY_CONTEXT_V1);
        mac.update(host.as_bytes());
    } else {
        mac.update(CAPABILITY_CONTEXT_V2);
        mac.update(host.as_bytes());
        mac.update(b"\n");
        mac.update(base_path.as_bytes());
    }
    let digest = mac.finalize().into_bytes();
    let mut result = [0u8; 32];
    result.copy_from_slice(&digest);
    result
}

#[cfg(test)]
mod tests {
    use aes::Aes128;
    use aes::cipher::{BlockCipherEncrypt, KeyInit};
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use hmac::{Mac, SimpleHmac};
    use sha2::{Digest, Sha256};

    use super::{Kind, Tokens, profiles, token_hash};
    use crate::config::{CarrierMode, ValidatedTproxyConfig, validate_tproxy_config_json};
    use crate::relay_types::Fault;

    const SECRET: &str = "000102030405060708090a0b0c0d0e0f";
    const SECRET_DD: &str = "dd000102030405060708090a0b0c0d0e0f";

    fn test_config(base_path: &str, extra: &str) -> ValidatedTproxyConfig {
        let raw = format!(
            r#"{{"public_hostname":"proxy.example.com","base_path":"{base_path}","public_upstream":"http://127.0.0.1:3000","profiles_file":"profiles.json"{extra}}}"#
        );
        validate_tproxy_config_json(&raw, None).expect("test config must validate")
    }

    fn single_profile(secret: &str, extra: &str) -> Vec<u8> {
        format!(
            r#"{{"profiles":[{{"name":"default","secret":"{secret}","backend":"127.0.0.1:2398"{extra}}}]}}"#
        )
        .into_bytes()
    }

    fn go_filter_tag(key: [u8; 32], random: &[u8; 12]) -> [u8; 4] {
        let mut mac = <SimpleHmac<Sha256> as KeyInit>::new_from_slice(&key).expect("HMAC key");
        mac.update(b"tproxy-server-token-filter-v1\0");
        let digest = mac.finalize().into_bytes();
        let cipher = Aes128::new_from_slice(&digest[..16]).expect("AES key");
        let mut block = [0u8; 16];
        block[..12].copy_from_slice(random);
        cipher.encrypt_block((&mut block).into());
        let mut tag = [0u8; 4];
        tag.copy_from_slice(&block[..4]);
        tag
    }

    fn go_tagged_token(key: [u8; 32], kind_byte: u8, random: [u8; 12]) -> [u8; 32] {
        let mut decoded = [0u8; 32];
        decoded[..12].copy_from_slice(&random);
        let tag = go_filter_tag(key, &random);
        decoded[12..16].copy_from_slice(&tag);
        let mut mac = <SimpleHmac<Sha256> as KeyInit>::new_from_slice(&key).expect("HMAC key");
        mac.update(b"tproxy-server-token-v1\0");
        mac.update(&[kind_byte]);
        mac.update(&decoded[..16]);
        let digest = mac.finalize().into_bytes();
        decoded[16..].copy_from_slice(&digest[..16]);
        decoded
    }

    fn go_untagged_token(key: [u8; 32], kind_byte: u8, nonce: &[u8; 16]) -> [u8; 32] {
        let mut decoded = [0u8; 32];
        decoded[..16].copy_from_slice(nonce);
        let mut mac = <SimpleHmac<Sha256> as KeyInit>::new_from_slice(&key).expect("HMAC key");
        mac.update(b"tproxy-server-token-v1\0");
        mac.update(&[kind_byte]);
        mac.update(&decoded[..16]);
        let digest = mac.finalize().into_bytes();
        decoded[16..].copy_from_slice(&digest[..16]);
        decoded
    }

    fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
        let digest = Sha256::digest(bytes);
        let mut result = [0u8; 32];
        result.copy_from_slice(&digest);
        result
    }

    #[test]
    fn capability_matches_go_vectors() {
        let vectors = [
            ("", SECRET, "MHLEY5PmW1GWqJkSrlmJpvJUiLhBH_QKy6yKg8a0JPk"),
            ("", SECRET_DD, "IpJrt3e7sKtzPyoXy6w-Zj6GGEvsvclN66JzQEfPYLA"),
            (
                "dobry-cola-super-app",
                SECRET,
                "hHz99Xs93EN1j91G9gpNepXwGNNt5YdAFkEVk_LlqdQ",
            ),
            (
                "dobry-cola-super-app",
                SECRET_DD,
                "TGUkZaevsavLbHvlNWipnRoYxgzZ51ioWvbxgGT3wHo",
            ),
        ];
        for (base_path, secret, want) in vectors {
            let cfg = test_config(base_path, "");
            let parsed = profiles(&cfg, &single_profile(secret, "")).expect("profiles parse");
            assert_eq!(parsed.len(), 1);
            assert_eq!(parsed[0].name, "default");
            assert_eq!(parsed[0].backend, "127.0.0.1:2398");
            assert_eq!(parsed[0].carrier_mode, CarrierMode::Https);
            assert_eq!(URL_SAFE_NO_PAD.encode(parsed[0].capability), want);
        }
    }

    #[test]
    fn profile_carrier_modes_and_limit_defaults_match_go() {
        let cfg = test_config("", "");
        let cases = [
            ("", CarrierMode::Https),
            (r#","carrier_mode":"""#, CarrierMode::Https),
            (r#","carrier_mode":"https""#, CarrierMode::Https),
            (r#","carrier_mode":"https-lanes""#, CarrierMode::HttpsLanes),
            (r#","carrier_mode":"websocket""#, CarrierMode::WebSocket),
            (
                r#","carrier_mode":"websocket-lanes""#,
                CarrierMode::WebSocketLanes,
            ),
        ];
        for (extra, want) in cases {
            let parsed = profiles(&cfg, &single_profile(SECRET, extra)).expect("profile parse");
            assert_eq!(parsed[0].carrier_mode, want);
            assert_eq!(
                parsed[0].limits.max_sessions,
                cfg.limits.max_sessions_global
            );
            assert_eq!(parsed[0].limits.max_streams, cfg.limits.max_streams_global);
            assert_eq!(
                parsed[0].limits.max_streams_per_session,
                cfg.limits.max_streams_per_session
            );
        }

        let parsed = profiles(
            &cfg,
            &single_profile(SECRET, r#","limits":{"max_streams":32}"#),
        )
        .expect("profile limits");
        let limits = &parsed[0].limits;
        assert_eq!(limits.max_streams, 32);
        assert_eq!(limits.max_streams_per_session, 32);
        assert_eq!(limits.max_backend_dials_in_flight, 32);
        assert_eq!(limits.max_sessions, cfg.limits.max_sessions_global);
        assert_eq!(
            limits.new_streams_per_minute,
            cfg.limits.new_streams_per_minute
        );
    }

    #[test]
    fn profiles_reject_invalid_json_and_configuration() {
        let cfg = test_config("", "");
        for raw in [
            r#"not json"#.to_owned(),
            r#"{"profiles":[]}"#.to_owned(),
            r#"{"profiles":[],"extra":1}"#.to_owned(),
            format!(
                r#"{{"profiles":[{{"name":"a","secret":"{SECRET}","backend":"127.0.0.1:2398","extra":1}}]}}"#
            ),
            format!(
                r#"{{"profiles":[{{"name":"","secret":"{SECRET}","backend":"127.0.0.1:2398"}}]}}"#
            ),
            format!(
                r#"{{"profiles":[{{"name":"{}","secret":"{SECRET}","backend":"127.0.0.1:2398"}}]}}"#,
                "a".repeat(65)
            ),
            format!(
                r#"{{"profiles":[{{"name":"a","secret":"{SECRET}","backend":"127.0.0.1:2398"}},{{"name":"a","secret":"{SECRET_DD}","backend":"127.0.0.1:2398"}}]}}"#
            ),
            format!(
                r#"{{"profiles":[{{"name":"a","secret":"{SECRET}","backend":"example.com:443"}}]}}"#
            ),
            format!(
                r#"{{"profiles":[{{"name":"a","secret":"{SECRET}","backend":"127.0.0.1:2398 "}}]}}"#
            ),
            format!(
                r#"{{"profiles":[{{"name":"a","secret":"{SECRET}","backend":"127.0.0.1:2398","carrier_mode":"quic"}}]}}"#
            ),
            r#"{"profiles":[{"name":"a","secret":"zz","backend":"127.0.0.1:2398"}]}"#.to_owned(),
            format!(
                r#"{{"profiles":[{{"name":"a","secret":"{SECRET}","backend":"127.0.0.1:2398"}},{{"name":"b","secret":"{SECRET}","backend":"127.0.0.1:2398"}}]}}"#
            ),
            format!(
                r#"{{"profiles":[{{"name":"a","secret":"{SECRET}","backend":"127.0.0.1:2398","limits":{{"max_streams":999999}}}}]}}"#
            ),
        ] {
            assert_eq!(
                profiles(&cfg, raw.as_bytes()).unwrap_err(),
                if raw.contains("999999") {
                    Fault::Limit
                } else {
                    Fault::Protocol
                },
                "input must be rejected: {raw}"
            );
        }

        let mut trailing = single_profile(SECRET, "");
        trailing.extend_from_slice(b" trailing");
        assert_eq!(profiles(&cfg, &trailing).unwrap_err(), Fault::Protocol);
        assert_eq!(profiles(&cfg, &[0xff, 0xfe]).unwrap_err(), Fault::Protocol);

        let one = test_config("", r#","limits":{"max_profiles":1}"#);
        let two = format!(
            r#"{{"profiles":[{{"name":"a","secret":"{SECRET}","backend":"127.0.0.1:2398"}},{{"name":"b","secret":"{SECRET_DD}","backend":"127.0.0.1:2398"}}]}}"#
        );
        assert_eq!(profiles(&one, two.as_bytes()).unwrap_err(), Fault::Limit);
    }

    #[test]
    fn profile_debug_redacts_capability_and_secret() {
        let cfg = test_config("", "");
        let parsed = profiles(&cfg, &single_profile(SECRET, "")).expect("profile parse");
        let profile = &parsed[0];
        let debug = format!("{profile:?}");
        let capability = URL_SAFE_NO_PAD.encode(profile.capability);
        let capability_hex: String = profile
            .capability
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(&capability));
        assert!(!debug.contains(&capability_hex));
        assert!(!debug.contains(SECRET));
    }

    #[test]
    fn deterministic_token_matches_go_algorithm() {
        let key = [0x42u8; 32];
        let tokens = Tokens::new(key);
        let random = [0x11u8; 12];
        for (kind, kind_byte) in [(Kind::Bootstrap, 1u8), (Kind::Session, 2u8)] {
            let (token, hash) = tokens.issue_with_random(kind, random);
            let expected_decoded = go_tagged_token(key, kind_byte, random);
            assert_eq!(token.len(), 43);
            assert_eq!(URL_SAFE_NO_PAD.encode(expected_decoded), token);
            assert_eq!(hash, hash_bytes(&expected_decoded));
            assert_eq!(token_hash(&token).expect("canonical token hash"), hash);
            assert_eq!(tokens.classify(&token), Some(kind));
            assert_eq!(tokens.classify_raw(&expected_decoded), Some(kind));
            assert!(tokens.signed(&expected_decoded));
        }
    }

    #[test]
    fn issued_tokens_classify_and_reject_tampering() {
        let tokens = Tokens::new([7u8; 32]);
        let other = Tokens::new([8u8; 32]);
        for kind in [Kind::Bootstrap, Kind::Session] {
            let (token, hash) = tokens.issue(kind).expect("token issue");
            assert_eq!(token.len(), 43);
            let decoded = URL_SAFE_NO_PAD.decode(&token).expect("token decode");
            assert_eq!(decoded.len(), 32);
            assert_eq!(hash, hash_bytes(&decoded));
            assert_eq!(token_hash(&token).expect("canonical hash"), hash);
            assert_eq!(tokens.classify(&token), Some(kind));
            assert_eq!(tokens.classify_raw(&decoded), Some(kind));
            assert!(tokens.signed(&decoded));
            assert_eq!(other.classify(&token), None);
            assert!(!other.signed(&decoded));

            for index in 0..decoded.len() {
                let mut tampered = decoded.clone();
                tampered[index] ^= 1;
                assert_eq!(tokens.classify_raw(&tampered), None);
                assert!(!tokens.signed(&tampered));
                assert_eq!(tokens.classify(&URL_SAFE_NO_PAD.encode(&tampered)), None);
            }
        }
    }

    #[test]
    fn untagged_previous_release_tokens_fail_filter_but_stay_signed() {
        let key = [0x33u8; 32];
        let tokens = Tokens::new(key);
        let random = [0x5au8; 12];
        let mut nonce = [0u8; 16];
        nonce[..12].copy_from_slice(&random);
        let mut tag = go_filter_tag(key, &random);
        tag[0] ^= 0xff;
        nonce[12..].copy_from_slice(&tag);

        for kind_byte in [1u8, 2u8] {
            let decoded = go_untagged_token(key, kind_byte, &nonce);
            assert_eq!(tokens.classify_raw(&decoded), None);
            assert_eq!(tokens.classify(&URL_SAFE_NO_PAD.encode(decoded)), None);
            assert!(tokens.signed(&decoded));
        }

        let wrong_kind = go_untagged_token(key, 3, &nonce);
        assert!(!tokens.signed(&wrong_kind));
        assert_eq!(tokens.classify_raw(&[0u8; 31]), None);
        assert!(!tokens.signed(&[0u8; 31]));
    }

    #[test]
    fn classify_is_lenient_while_token_hash_requires_canonical_wire_form() {
        let tokens = Tokens::new([5u8; 32]);
        let (token, _) = tokens.issue(Kind::Session).expect("token issue");
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let last = *token.as_bytes().last().expect("token is nonempty");
        let index = ALPHABET
            .iter()
            .position(|byte| *byte == last)
            .expect("url-safe alphabet");
        assert_eq!(index & 3, 0);
        let mut noncanonical = token.clone().into_bytes();
        noncanonical[42] = ALPHABET[index | 1];
        let noncanonical = String::from_utf8(noncanonical).expect("ascii");
        assert_eq!(tokens.classify(&noncanonical), Some(Kind::Session));
        assert_eq!(
            token_hash(&noncanonical).unwrap_err(),
            Fault::Authentication
        );

        let wrapped = format!("{}\r\n{}", &token[..20], &token[20..]);
        assert_eq!(tokens.classify(&wrapped), Some(Kind::Session));
        assert_eq!(token_hash(&wrapped).unwrap_err(), Fault::Authentication);

        let zeros = [0u8; 32];
        let zero_token = URL_SAFE_NO_PAD.encode(zeros);
        assert_eq!(zero_token.len(), 43);
        assert_eq!(token_hash(&zero_token), Ok(hash_bytes(&zeros)));
        let mut zero_noncanonical = zero_token.into_bytes();
        zero_noncanonical[42] = b'B';
        let zero_noncanonical = String::from_utf8(zero_noncanonical).expect("ascii");
        assert_eq!(
            token_hash(&zero_noncanonical).unwrap_err(),
            Fault::Authentication
        );
        assert_eq!(
            token_hash("not a token").unwrap_err(),
            Fault::Authentication
        );
        assert_eq!(token_hash("").unwrap_err(), Fault::Authentication);
        assert_eq!(tokens.classify("not a token"), None);
        assert_eq!(tokens.classify(""), None);
    }

    #[test]
    fn tokens_debug_redacts_key_material() {
        let key = [b'A'; 32];
        let tokens = Tokens::new(key);
        let debug = format!("{tokens:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"));
        assert!(!debug.contains(&format!("{key:?}")));
    }
}
