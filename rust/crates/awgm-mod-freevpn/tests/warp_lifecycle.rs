//! Тесты рабочего асинхронного пути Cloudflare WARP (`warp_http` + `warp` + `fetch` + `data`).
//!
//! Проверяют пункты B1–B19, B26–B27, B37–B45 и обязательные исправления 4–7, 18–21
//! без дублирующей синхронной реализации.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Mutex;

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::data::ModuleData;
use awgm_mod_freevpn::error::FreeVpnError;
use awgm_mod_freevpn::fetch::{FetchClient, FetchError, FetchRequest, FetchRoute};
use awgm_mod_freevpn::warp::{
    self, API_BASE_ALT, API_BASE_PRIMARY, ApplyRequest, AwgParams, AwgParamsPatch, ConfOptions,
    ConfigPatch, ExportRequest, LicenseWarning, ObfuscationSource, Protocol, PublicTokenOrigin,
    RegisterRequest, TargetMode, TokenOrigin, TunnelAccount, TunnelDirectory, TunnelKeyRef,
    TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount,
};
use awgm_mod_freevpn::warp_http::{self, BoxFuture, TransportReply, WarpTransport};
use serde_json::json;
use tokio::sync::watch;

#[derive(Debug, Clone)]
struct RecordedCall {
    method: String,
    url: String,
    headers: BTreeMap<String, String>,
}

type ResponderFn = dyn Fn(&RecordedCall) -> Result<TransportReply, FetchError> + Send + Sync;

struct FakeWarpTransport {
    calls: Mutex<Vec<RecordedCall>>,
    responder: Box<ResponderFn>,
}

impl FakeWarpTransport {
    fn new<F>(responder: F) -> Self
    where
        F: Fn(&RecordedCall) -> Result<TransportReply, FetchError> + Send + Sync + 'static,
    {
        Self {
            calls: Mutex::new(Vec::new()),
            responder: Box::new(responder),
        }
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl WarpTransport for FakeWarpTransport {
    fn request<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        headers: &'a [(&'a str, &'a str)],
        _body: &'a str,
    ) -> BoxFuture<'a, Result<TransportReply, FetchError>> {
        let call = RecordedCall {
            method: method.to_owned(),
            url: url.to_owned(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), (*v).to_owned()))
                .collect(),
        };
        self.calls.lock().unwrap().push(call.clone());
        let res = (self.responder)(&call);
        Box::pin(async move { res })
    }
}

#[derive(Default)]
struct FakeDir {
    tunnels: Vec<TunnelRef>,
    used_ipv4: Vec<String>,
    fail_list: bool,
}

impl TunnelDirectory for FakeDir {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        if self.fail_list {
            return Err(FreeVpnError::TunnelsUnavailable("down".to_owned()));
        }
        Ok(self.tunnels.clone())
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
        if self.fail_list {
            return Err(FreeVpnError::TunnelsUnavailable("down".to_owned()));
        }
        Ok(self
            .tunnels
            .iter()
            .map(|t| TunnelKeyRef {
                mode: t.mode,
                id: t.id.clone(),
                name: t.name.clone(),
                local_public_key: t.local_public_key.clone(),
            })
            .collect())
    }

    fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
        self.tunnels
            .iter()
            .find(|t| t.mode == mode && t.id == id)
            .cloned()
            .ok_or_else(|| FreeVpnError::InvalidInput(format!("туннель {id} не найден")))
    }

    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
        Ok(self.used_ipv4.clone())
    }

    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
        Ok(Vec::new())
    }
}

fn reg_ok_json(id: &str, token: &str, warp_enabled: bool, account_type: &str, license: &str) -> String {
    json!({
        "id": id,
        "token": token,
        "warp_enabled": warp_enabled,
        "account": {
            "account_type": account_type,
            "warp_plus": true,
            "license": license
        },
        "config": {
            "client_id": "AQID",
            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
            "interface": {"addresses": {"v4": "172.16.0.2", "v6": "2606:4700:110::2"}}
        }
    })
    .to_string()
}

fn sample_official_account(id: &str, token: &str, seed: [u8; 32]) -> WarpAccount {
    let (priv_k, pub_k) = warp::keypair_from_secret_bytes(seed);
    WarpAccount {
        id: id.to_owned(),
        token: token.to_owned(),
        private_key: priv_k,
        public_key: pub_k,
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        address_v6: String::new(),
        client_id: "AQID".to_owned(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: 100,
        token_origin: TokenOrigin::Official,
        api_route: None,
    }
}

fn write_script(dir: &TmpDir, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

// B1, B2, B4: двухшаговая регистрация v0a4005 (POST /reg + PATCH warp_enabled),
// бесплатная лицензия не сохраняется; некорректный ответ откатывает регистрацию через DELETE.
#[tokio::test]
async fn warp_b1_b2_b4_register_flow_and_malformed_rollback() {
    let transport = FakeWarpTransport::new(|call| match (call.method.as_str(), call.url.as_str()) {
        ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => Ok((
            200,
            BTreeMap::new(),
            reg_ok_json("dev-1", "tok-1", false, "free", "FREE-AUTO-KEY"),
        )),
        ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/dev-1") => {
            assert_eq!(
                call.headers.get("authorization").map(String::as_str),
                Some("Bearer tok-1")
            );
            Ok((
                200,
                BTreeMap::new(),
                reg_ok_json("dev-1", "tok-1", true, "free", "FREE-AUTO-KEY"),
            ))
        }
        other => panic!("неожиданный вызов: {other:?}"),
    });

    let plan = warp_http::register_account_with(
        &transport,
        &ModuleData::default(),
        None,
        &RegisterRequest::default(),
        [1u8; 32],
        1000,
    )
    .await
    .unwrap();
    assert_eq!(plan.account.id, "dev-1");
    assert_eq!(plan.account.token_origin, TokenOrigin::Official);
    assert!(!plan.account.warp_plus);
    assert!(
        plan.account.license.is_empty(),
        "бесплатная лицензия не должна сохраняться"
    );
    assert!(plan.fresh_created);

    // Некорректный ключ пира в ответе — откат через DELETE /reg/{id}.
    let bad_transport = FakeWarpTransport::new(|call| match (call.method.as_str(), call.url.as_str()) {
        ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => Ok((
            200,
            BTreeMap::new(),
            json!({
                "id": "dev-bad",
                "token": "tok-bad",
                "warp_enabled": true,
                "config": {
                    "peers": [{"public_key": "not-valid-base64"}],
                    "interface": {"addresses": {"v4": "172.16.0.2"}}
                }
            })
            .to_string(),
        )),
        ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/dev-bad") => {
            Ok((204, BTreeMap::new(), String::new()))
        }
        other => panic!("неожиданный вызов: {other:?}"),
    });

    let err = warp_http::register_account_with(
        &bad_transport,
        &ModuleData::default(),
        None,
        &RegisterRequest::default(),
        [2u8; 32],
        1000,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.upstream_error");
    assert_eq!(bad_transport.calls().len(), 2);
    assert_eq!(bad_transport.calls()[1].method, "DELETE");
}

// Пункт 5 (новая регистрация и создание туннеля): переход на запасной хост API_BASE_ALT
// при сетевом отказе, 403, 429 и 5xx; при 400 и пользовательском relay перехода нет.
#[tokio::test]
async fn warp_item5_new_registration_and_create_fallback_to_alt_host() {
    for (label, primary_err) in [
        (
            "network",
            Err(FetchError::Network("connection reset by peer".to_owned())),
        ),
        ("403", Ok((403u16, BTreeMap::new(), "blocked".to_owned()))),
        ("429", Ok((429u16, BTreeMap::new(), "rate".to_owned()))),
        ("503", Ok((503u16, BTreeMap::new(), "unavailable".to_owned()))),
    ] {
        let transport = FakeWarpTransport::new(move |call| {
            if call.url == format!("{API_BASE_PRIMARY}/reg") {
                primary_err.clone()
            } else if call.url == format!("{API_BASE_ALT}/reg") {
                Ok((
                    200,
                    BTreeMap::new(),
                    reg_ok_json("alt-dev", "alt-tok", true, "free", ""),
                ))
            } else {
                panic!("неожиданный URL ({label}): {}", call.url);
            }
        });

        let plan = warp_http::register_account_with(
            &transport,
            &ModuleData::default(),
            None,
            &RegisterRequest::default(),
            [3u8; 32],
            1000,
        )
        .await
        .unwrap_or_else(|e| panic!("случай {label} обязан перейти на alt: {e}"));
        assert_eq!(plan.account.id, "alt-dev");
        assert_eq!(plan.account.token_origin, TokenOrigin::Official);
        assert_eq!(transport.calls().len(), 2, "случай {label}");
        assert_eq!(transport.calls()[1].url, format!("{API_BASE_ALT}/reg"));
    }

    // То же при создании отдельного аккаунта для нового туннеля (`apply create`, reuseAccount=false).
    let data = ModuleData {
        account: Some(sample_official_account("main-1", "tok-main", [4u8; 32])),
        ..ModuleData::default()
    };
    let create_transport = FakeWarpTransport::new(|call| {
        if call.url == format!("{API_BASE_PRIMARY}/reg") {
            Err(FetchError::Network("dial tcp: timeout".to_owned()))
        } else if call.url == format!("{API_BASE_ALT}/reg") {
            Ok((
                200,
                BTreeMap::new(),
                reg_ok_json("tun-alt", "tok-tun-alt", true, "free", ""),
            ))
        } else {
            panic!("неожиданный URL: {}", call.url);
        }
    });
    let req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: "HEL".to_owned(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: false,
    };
    let plan = warp_http::prepare_create_new_account_with(
        &create_transport,
        &data,
        &FakeDir::default(),
        &req,
        [5u8; 32],
        1000,
    )
    .await
    .unwrap();
    assert_eq!(plan.tunnel_account().id, "tun-alt");
    assert_eq!(plan.name(), "WARP HEL");
    assert_eq!(create_transport.calls().len(), 2);

    // Ошибка 400 не уходит на запасной хост.
    let no_retry = FakeWarpTransport::new(|call| {
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg"));
        Ok((400, BTreeMap::new(), "bad request".to_owned()))
    });
    let err = warp_http::register_account_with(
        &no_retry,
        &ModuleData::default(),
        None,
        &RegisterRequest::default(),
        [6u8; 32],
        1000,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.upstream_error");
    assert_eq!(no_retry.calls().len(), 1);
}

// Пункт 5 + откат: сбой PATCH warp_enabled на основном хосте откатывает DELETE на основном
// и успешно переходит на запасной хост.
#[tokio::test]
async fn warp_item5_patch_failure_rolls_back_then_falls_back_to_alt() {
    let transport = FakeWarpTransport::new(|call| match (call.method.as_str(), call.url.as_str()) {
        ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => Ok((
            200,
            BTreeMap::new(),
            reg_ok_json("prim-half", "tok-half", false, "free", ""),
        )),
        ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/prim-half") => {
            Ok((503, BTreeMap::new(), "upstream down".to_owned()))
        }
        ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/prim-half") => {
            Ok((204, BTreeMap::new(), String::new()))
        }
        ("POST", u) if u == format!("{API_BASE_ALT}/reg") => Ok((
            200,
            BTreeMap::new(),
            reg_ok_json("alt-ok", "tok-alt-ok", true, "free", ""),
        )),
        other => panic!("неожиданный вызов: {other:?}"),
    });

    let plan = warp_http::register_account_with(
        &transport,
        &ModuleData::default(),
        None,
        &RegisterRequest::default(),
        [7u8; 32],
        1000,
    )
    .await
    .unwrap();
    assert_eq!(plan.account.id, "alt-ok");
    let calls = transport.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!((calls[0].method.as_str(), calls[0].url.as_str()), ("POST", format!("{API_BASE_PRIMARY}/reg").as_str()));
    assert_eq!((calls[1].method.as_str(), calls[1].url.as_str()), ("PATCH", format!("{API_BASE_PRIMARY}/reg/prim-half").as_str()));
    assert_eq!((calls[2].method.as_str(), calls[2].url.as_str()), ("DELETE", format!("{API_BASE_PRIMARY}/reg/prim-half").as_str()));
    assert_eq!((calls[3].method.as_str(), calls[3].url.as_str()), ("POST", format!("{API_BASE_ALT}/reg").as_str()));
}

// B3, B4, B5: перевыпуск с 404 -> новая регистрация + перенос платной лицензии;
// при отказе переноса лицензии новая регистрация снимается и прежний аккаунт не теряется.
#[tokio::test]
async fn warp_b3_b4_b5_rotation_and_paid_license_carry_or_rollback() {
    let mut old = sample_official_account("old-1", "tok-old", [8u8; 32]);
    old.warp_plus = true;
    old.account_type = "unlimited".to_owned();
    old.license = "PAID-LIC-123".to_owned();
    old.address_v4 = "172.16.0.9".to_owned();

    let data = ModuleData {
        account: Some(old),
        ..ModuleData::default()
    };

    let fail_carry = FakeWarpTransport::new(|call| match (call.method.as_str(), call.url.as_str()) {
        ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-1") => {
            Ok((404, BTreeMap::new(), "not found".to_owned()))
        }
        ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => Ok((
            200,
            BTreeMap::new(),
            reg_ok_json("new-1", "tok-new-1", true, "free", ""),
        )),
        ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-1/account") => Ok((
            403,
            BTreeMap::new(),
            json!({"errors":[{"code":1014,"message":"Too many devices"}]}).to_string(),
        )),
        ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/new-1") => {
            Ok((204, BTreeMap::new(), String::new()))
        }
        other => panic!("неожиданный вызов: {other:?}"),
    });
    let err = warp_http::register_account_with(
        &fail_carry,
        &data,
        Some(&FakeDir::default()),
        &RegisterRequest {
            force: true,
            relay_url: String::new(),
        },
        [9u8; 32],
        2000,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.license_device_limit");
    assert_eq!(fail_carry.calls().last().unwrap().method, "DELETE");

    // Успешный перенос лицензии и сохранение custom_ipv4.
    let ok_carry = FakeWarpTransport::new(|call| match (call.method.as_str(), call.url.as_str()) {
        ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-1") => {
            Ok((404, BTreeMap::new(), "not found".to_owned()))
        }
        ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => Ok((
            200,
            BTreeMap::new(),
            reg_ok_json("new-2", "tok-new-2", true, "free", ""),
        )),
        ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-2/account") => {
            Ok((200, BTreeMap::new(), "{}".to_owned()))
        }
        ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/new-2/account") => Ok((
            200,
            BTreeMap::new(),
            json!({"account_type":"unlimited","warp_plus":true,"quota":1000}).to_string(),
        )),
        other => panic!("неожиданный вызов: {other:?}"),
    });
    let plan = warp_http::register_account_with(
        &ok_carry,
        &data,
        Some(&FakeDir::default()),
        &RegisterRequest {
            force: true,
            relay_url: String::new(),
        },
        [10u8; 32],
        2000,
    )
    .await
    .unwrap();
    assert_eq!(plan.account.id, "new-2");
    assert_eq!(plan.account.address_v4, "172.16.0.9");
    assert!(plan.account.warp_plus);
    assert!(!plan.account.license_unverified);
    assert!(plan.retired_account.is_none(), "old уже вернул 404");
}

// B6, B7: relay validation скрывает URL, режет локальные/RFC1918/CGNAT IP, не шлёт старый токен на relay.
#[tokio::test]
async fn warp_b6_b7_relay_guard_and_no_token_leak() {
    for bad in [
        "http://relay.example",
        "https://localhost/v0a4005",
        "https://127.0.0.1/v0a4005",
        "https://10.0.0.1/v0a4005",
        "https://100.64.0.1/v0a4005",
        "https://169.254.169.254/v0a4005",
        "https://user:secretpass@relay.example",
        "https://relay.example?secret=1",
    ] {
        let err = warp::normalize_relay_base_url(bad).unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input");
        assert!(!err.to_string().contains("secret"), "{err}");
    }

    let data = ModuleData {
        account: Some(sample_official_account("orig-1", "SECRET-OFFICIAL-TOK", [11u8; 32])),
        ..ModuleData::default()
    };
    let transport = FakeWarpTransport::new(|call| {
        assert_eq!(call.url, "https://relay.example/v0a4005/reg");
        assert!(!call.headers.contains_key("authorization"));
        Ok((
            200,
            BTreeMap::new(),
            reg_ok_json("relay-dev", "tok-relay", true, "free", ""),
        ))
    });
    let plan = warp_http::register_account_with(
        &transport,
        &data,
        Some(&FakeDir::default()),
        &RegisterRequest {
            force: true,
            relay_url: "https://relay.example".to_owned(),
        },
        [12u8; 32],
        2000,
    )
    .await
    .unwrap();
    assert_eq!(
        plan.account.token_origin,
        TokenOrigin::CustomRelay("https://relay.example/v0a4005".to_owned())
    );
    assert_eq!(plan.public.token_origin, PublicTokenOrigin::Relay);
}

// B8, B9, B10, пункт 7: импорт JSON/TOML/.conf; импортированный аккаунт с токеном
// поддерживает привязку лицензии и снятие регистрации у Cloudflare (как в 2.x).
#[tokio::test]
async fn warp_b8_b9_b10_item7_import_with_token_allows_license_and_delete() {
    let (priv_k, pub_k) = warp::keypair_from_secret_bytes([13u8; 32]);
    let toml_raw = format!(
        "device_id = 'imp-dev-1'\naccess_token = 'imp-tok-1'\nprivate_key = '{priv_k}'\nlicense_key = 'LIC-IMP'\n"
    );
    let mut data = ModuleData::default();
    let dir = FakeDir::default();
    let outcome = warp::import_account(&mut data, &dir, &toml_raw, 500).unwrap();
    assert!(outcome.account.has_token);
    assert!(outcome.account.imported);
    assert_eq!(outcome.account.public_key, pub_k);
    assert_eq!(outcome.account.token_origin, PublicTokenOrigin::Official);

    // Пункт 7: привязка лицензии на импортированном аккаунте с токеном идёт в Cloudflare API.
    let lic_transport = FakeWarpTransport::new(|call| match (call.method.as_str(), call.url.as_str()) {
        ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/imp-dev-1/account") => {
            assert_eq!(
                call.headers.get("authorization").map(String::as_str),
                Some("Bearer imp-tok-1")
            );
            Ok((200, BTreeMap::new(), "{}".to_owned()))
        }
        ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/imp-dev-1/account") => Ok((
            200,
            BTreeMap::new(),
            json!({"account_type":"unlimited","warp_plus":true,"quota":500}).to_string(),
        )),
        other => panic!("неожиданный вызов: {other:?}"),
    });
    let (updated, pub_card) =
        warp_http::prepare_set_license_with(&lic_transport, &data, "NEW-PAID-KEY")
            .await
            .unwrap();
    assert!(pub_card.warp_plus);
    assert!(!pub_card.license_unverified);
    data.account = Some(updated);

    // Пункт 7: удаление импортированного аккаунта с токеном возвращает его для DELETE /reg/{id}.
    let retired = warp::delete_account(&mut data, &dir).unwrap().expect("должен вернуться к снятию");
    assert_eq!(retired.id, "imp-dev-1");
    let del_transport = FakeWarpTransport::new(|call| {
        assert_eq!(call.method, "DELETE");
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg/imp-dev-1"));
        Ok((204, BTreeMap::new(), String::new()))
    });
    warp_http::retire_account_with(&del_transport, &retired).await.unwrap();
    assert_eq!(del_transport.calls().len(), 1);

    // Импорт `.conf` без токена: лицензия отклоняется с `freevpn.token_required`, удаление локальное.
    let conf_raw = format!(
        "[Interface]\nPrivateKey = {priv_k}\nAddress = 172.16.0.4/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
    );
    let conf_out = warp::import_account(&mut data, &dir, &conf_raw, 600).unwrap();
    assert!(!conf_out.account.has_token);
    assert_eq!(conf_out.account.token_origin, PublicTokenOrigin::Unknown);

    let zero_http = FakeWarpTransport::new(|c| panic!("сеть не должна вызываться: {c:?}"));
    let err = warp_http::prepare_set_license_with(&zero_http, &data, "ANY-KEY")
        .await
        .unwrap_err();
    assert_eq!(err.code(), "freevpn.token_required");
    assert!(warp::delete_account(&mut data, &dir).unwrap().is_none());

    // Несоответствующая пара ключей отклоняется 400.
    let (_, other_pub) = warp::keypair_from_secret_bytes([14u8; 32]);
    let bad_pair = json!({"privateKey": priv_k, "publicKey": other_pub}).to_string();
    assert_eq!(
        warp::parse_account_import(&bad_pair, 700).unwrap_err().code(),
        "freevpn.invalid_input"
    );
}

// B11, B12: двухфазная лицензия (повтор GET на запасном хосте и unverified при сбое),
// коды ошибок лицензии и локальный сброс.
#[tokio::test]
async fn warp_b11_b12_two_phase_license_recovery_and_warnings() {
    let mut data = ModuleData {
        account: Some(sample_official_account("lic-dev", "lic-tok", [15u8; 32])),
        ..ModuleData::default()
    };

    let transport = FakeWarpTransport::new(|call| match (call.method.as_str(), call.url.as_str()) {
        ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/lic-dev/account") => {
            Ok((200, BTreeMap::new(), "{}".to_owned()))
        }
        ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/lic-dev/account") => {
            Ok((503, BTreeMap::new(), "temp".to_owned()))
        }
        ("GET", u) if u == format!("{API_BASE_ALT}/reg/lic-dev/account") => Ok((
            200,
            BTreeMap::new(),
            json!({"account_type":"unlimited","warp_plus":true,"quota":999}).to_string(),
        )),
        other => panic!("неожиданный вызов: {other:?}"),
    });
    let (acct, pub_card) =
        warp_http::prepare_set_license_with(&transport, &data, "KEY-OK")
            .await
            .unwrap();
    assert!(pub_card.warp_plus);
    assert!(!pub_card.license_unverified);
    assert_eq!(acct.license, "KEY-OK");
    let calls = transport.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.method == "GET" && c.url == format!("{API_BASE_PRIMARY}/reg/lic-dev/account"))
            .count(),
        1,
        "GET на упавшем основном хосте не должен повторяться"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.method == "GET" && c.url == format!("{API_BASE_ALT}/reg/lic-dev/account"))
            .count(),
        1,
        "GET должен один раз уйти на запасной хост"
    );

    // Сбой GET на всех хостах -> ключ сохранён с license_unverified=true.
    let unverified_tr = FakeWarpTransport::new(|call| match call.method.as_str() {
        "PUT" => Ok((200, BTreeMap::new(), "{}".to_owned())),
        "GET" => Ok((503, BTreeMap::new(), "still down".to_owned())),
        _ => panic!("неожиданный вызов"),
    });
    let (acct_u, pub_u) =
        warp_http::prepare_set_license_with(&unverified_tr, &data, "KEY-UNV")
            .await
            .unwrap();
    assert!(pub_u.license_unverified);
    assert!(!pub_u.warp_plus);
    assert_eq!(acct_u.license, "KEY-UNV");

    // Предупреждение LicenseWarning при переносе на туннель с 1046 (invalid key).
    data.account.as_mut().unwrap().license = "BAD-KEY".to_owned();
    data.account.as_mut().unwrap().warp_plus = true;
    let warn_tr = FakeWarpTransport::new(|call| match call.method.as_str() {
        "POST" => Ok((
            200,
            BTreeMap::new(),
            reg_ok_json("tun-w", "tok-w", true, "free", ""),
        )),
        "PUT" => Ok((
            400,
            BTreeMap::new(),
            json!({"errors":[{"code":1046,"message":"Invalid license"}]}).to_string(),
        )),
        _ => panic!("неожиданный вызов: {call:?}"),
    });
    let req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: false,
    };
    let plan = warp_http::prepare_create_new_account_with(
        &warn_tr,
        &data,
        &FakeDir::default(),
        &req,
        [16u8; 32],
        1000,
    )
    .await
    .unwrap();
    let res = plan
        .finish(TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-aaaaaa".to_owned(),
            name: "WARP".to_owned(),
            iface: String::new(),
            endpoint: "162.159.192.1:2408".to_owned(),
            address_v4: "172.16.0.2".to_owned(),
            local_public_key: String::new(),
            peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
            is_warp: true,
            owned: true,
            running: false,
            protected: false,
            protect_reason: String::new(),
        })
        .commit_to_data(&mut data);
    assert_eq!(res.warnings, vec![LicenseWarning::InvalidKey]);
}

// B13, B14: IPv4 нормализация, сброс, отказ на IPv6 и занятый адрес.
#[test]
fn warp_b13_b14_set_address_validation_and_conflict() {
    let mut data = ModuleData {
        account: Some(sample_official_account("a1", "t1", [17u8; 32])),
        ..ModuleData::default()
    };
    let dir = FakeDir {
        used_ipv4: vec!["172.16.0.5".to_owned()],
        ..FakeDir::default()
    };

    let ok = warp::set_address(&mut data, &dir, "172.16.0.6/32").unwrap();
    assert_eq!(ok.address_v4, "172.16.0.6");

    assert_eq!(
        warp::set_address(&mut data, &dir, "172.16.0.5/32")
            .unwrap_err()
            .code(),
        "freevpn.address_in_use"
    );
    assert_eq!(
        warp::set_address(&mut data, &dir, "2001:db8::1")
            .unwrap_err()
            .code(),
        "freevpn.invalid_input"
    );
    let reset = warp::set_address(&mut data, &dir, "").unwrap();
    assert_eq!(reset.address_v4, "172.16.0.2");
}

// Пункт 6: по умолчанию `signatureProfile = "none"`; допускаются только `none` и `custom`;
// все прочие профили (`quic_initial`, `stun`, `dns`, `dtls`, `sip`) отклоняются `400`.
#[test]
fn warp_item6_signature_none_and_custom_only() {
    assert_eq!(AwgParams::default().signature_profile, "none");
    for rejected in ["quic_initial", "stun", "dns", "dtls", "sip", "bogus"] {
        let awg = AwgParams {
            signature_profile: rejected.to_owned(),
            ..AwgParams::default()
        };
        let err = warp::validate_awg_params(awg).unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input", "{rejected}");
    }

    // Валидная своя сигнатура принимается.
    let custom = AwgParams {
        signature_profile: "custom".to_owned(),
        i1: "<b 0xdeadbeef><r 8><rc 4><rd 4><t><c>".to_owned(),
        ..AwgParams::default()
    };
    let ok = warp::validate_awg_params(custom).unwrap();
    assert_eq!(ok.signature_profile, "custom");
    assert_eq!(ok.i1, "<b 0xdeadbeef><r 8><rc 4><rd 4><t><c>");

    // Отрицательная длина тега и неизвестный тег отклоняются.
    for bad_i1 in ["<r -1>", "<x 4>", "<b 0xzz>", "<r 2000>", "plain text"] {
        let bad = AwgParams {
            signature_profile: "custom".to_owned(),
            i1: bad_i1.to_owned(),
            ..AwgParams::default()
        };
        assert_eq!(
            warp::validate_awg_params(bad).unwrap_err().code(),
            "freevpn.invalid_input",
            "{bad_i1}"
        );
    }
}

// Пункт 4: частичное обновление `POST /config` не затирает неуказанные поля.
#[test]
fn warp_item4_partial_config_patch() {
    let mut data = ModuleData::default();
    let route = FetchRoute::new("wg0", &["1.1.1.1".to_owned()]).unwrap();

    // 1. Задаём autoRename=false и warpApiRoute.
    let c1 = warp::apply_config_patch(
        &mut data,
        ConfigPatch {
            auto_rename: Some(false),
            warp_api_route: Some(Some(route.clone())),
            awg: None,
        },
    )
    .unwrap();
    assert!(!c1.auto_rename);
    assert_eq!(c1.warp_api_route, Some(route.clone()));
    assert_eq!(c1.awg.jc, 4);

    // 2. Меняем только awg.jc и custom i1 — autoRename и warpApiRoute сохраняются!
    let c2 = warp::apply_config_patch(
        &mut data,
        ConfigPatch {
            auto_rename: None,
            warp_api_route: None,
            awg: Some(AwgParamsPatch {
                signature_profile: Some("custom".to_owned()),
                jc: Some(7),
                i1: Some("<b 0x0102>".to_owned()),
                ..AwgParamsPatch::default()
            }),
        },
    )
    .unwrap();
    assert!(!c2.auto_rename);
    assert_eq!(c2.warp_api_route, Some(route));
    assert_eq!(c2.awg.jc, 7);
    assert_eq!(c2.awg.jmin, 40);
    assert_eq!(c2.awg.i1, "<b 0x0102>");

    // 3. Явный `warpApiRoute: null` через JSON снимает маршрут, не трогая awg.
    let clear_patch: ConfigPatch = serde_json::from_str(r#"{"warpApiRoute":null}"#).unwrap();
    let c3 = warp::apply_config_patch(&mut data, clear_patch).unwrap();
    assert!(c3.warp_api_route.is_none());
    assert_eq!(c3.awg.jc, 7);
    assert_eq!(c3.awg.i1, "<b 0x0102>");
}

// B27, B39, B45, B66: сборка .conf, DeriveWarpTunnelName и отсутствие секретов в Debug.
#[test]
fn warp_b27_b39_b45_conf_export_and_secret_redaction() {
    let acct = sample_official_account("exp-1", "SECRET-TOK-99", [18u8; 32]);
    let dbg_acct = format!("{acct:?}");
    assert!(!dbg_acct.contains("SECRET-TOK-99"));
    assert!(!dbg_acct.contains(&acct.private_key));
    let data = ModuleData {
        account: Some(acct.clone()),
        ..ModuleData::default()
    };

    let conf = warp::build_conf_with_options(
        &acct,
        &AwgParams {
            timing_jitter: true,
            content_padding: "10-100".to_owned(),
            disable_cookies: true,
            ..AwgParams::default()
        },
        Protocol::Awg,
        "162.159.192.1:2408",
        ConfOptions::default(),
    );
    assert!(conf.contains("ContentPaddingAddition = 10-100"));
    assert!(conf.contains("DisableCookies = on"));
    assert!(conf.contains("PersistentKeepalive = 25-35"));
    assert!(!conf.contains("I1 ="));

    assert_eq!(
        warp::derive_warp_tunnel_name("WARP", "hel"),
        Some("WARP HEL".to_owned())
    );
    assert_eq!(
        warp::derive_warp_tunnel_name("WARP FRA 2", "tll"),
        Some("WARP TLL 2".to_owned())
    );
    assert_eq!(warp::derive_warp_tunnel_name("WARP Mom", "HEL"), None);

    let exp = warp::export_conf(
        &data,
        &ExportRequest {
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: "HEL".to_owned(),
            protocol: "wg".to_owned(),
            mtu: 1280,
            awg: None,
        },
    )
    .unwrap();
    assert_eq!(exp.filename, "warp-hel.conf");
    assert!(exp.content.contains(&acct.private_key));
    assert!(!exp.content.contains("Jc ="));
    assert!(!format!("{exp:?}").contains(&acct.private_key));
}

// Пункты 18, 19, 21: `FetchClient` через `tokio::process` + `select!`,
// нет поиска по PATH, причина сетевого отказа берётся из stderr, отмена снимает процесс сразу.
#[tokio::test]
async fn fetch_items_18_19_21_tokio_process_stderr_reason_and_cancel() {
    let dir = TmpDir::new("freevpn-fetch");

    // П. 21: без AWGM_FETCH загрузчик недоступен (поиска по PATH нет).
    let none_client = FetchClient::new(None, None);
    assert!(!none_client.is_available());
    assert!(matches!(
        none_client
            .request(FetchRequest {
                method: "GET",
                url: "https://example.invalid/reg",
                headers: &[],
                body: "",
                route: None,
                timeout_sec: None,
                max_bytes: None,
            })
            .await,
        Err(FetchError::Unavailable(_))
    ));

    // П. 19: код 10 возвращает реальную причину из stderr, а не «network error (code 10)».
    let err10 = write_script(
        &dir,
        "fetch-err10.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'dial tcp: connection refused' >&2\nexit 10\n",
    );
    let c10 = FetchClient::new(Some(err10), None);
    assert!(c10.is_available());
    let e = c10
        .request(FetchRequest {
            method: "POST",
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
            headers: &[],
            body: "{}",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert_eq!(
        e,
        FetchError::Network("dial tcp: connection refused".to_owned())
    );
    assert!(e.is_retryable());

    // Код 14 (TLS) также показывает причину из stderr.
    let err14 = write_script(
        &dir,
        "fetch-err14.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'certificate is not yet valid' >&2\nexit 14\n",
    );
    let c14 = FetchClient::new(Some(err14), None);
    let e14 = c14
        .request(FetchRequest {
            method: "GET",
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
            headers: &[],
            body: "",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(e14, FetchError::Tls(ref m) if m.contains("certificate is not yet valid")));
    assert!(e14.is_retryable());

    // Код 2 (неверный запрос) — не повторяется на запасном хосте.
    let err2 = write_script(
        &dir,
        "fetch-err2.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'bad url' >&2\nexit 2\n",
    );
    let c2 = FetchClient::new(Some(err2), None);
    let e2 = c2
        .request(FetchRequest {
            method: "GET",
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
            headers: &[],
            body: "",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert!(!e2.is_retryable());

    // Успешный ответ + проверка JSON-строки в stdin (`interface`, `dns`, `method`, `url`).
    let ok_script = write_script(
        &dir,
        "fetch-ok.sh",
        "#!/bin/sh\nread -r line\nprintf '{\"status\":200,\"headers\":{\"x-test\":\"1\"}}\\n%s' \"$line\"\n",
    );
    let c_ok = FetchClient::new(Some(ok_script), None);
    let route = ("wg0".to_owned(), vec!["1.1.1.1".to_owned()]);
    let (status, hdrs, body) = c_ok
        .request(FetchRequest {
            method: "POST",
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
            headers: &[("Accept", "application/json")],
            body: r#"{"key":"abc"}"#,
            route: Some(&route),
            timeout_sec: Some(15),
            max_bytes: Some(65536),
        })
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(hdrs.get("x-test").map(String::as_str), Some("1"));
    let echoed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(echoed["method"], "POST");
    assert_eq!(echoed["interface"], "wg0");
    assert_eq!(echoed["dns"], json!(["1.1.1.1"]));

    // П. 18: отмена через watch::channel мгновенно прерывает дочерний процесс через tokio::select!.
    let slow_script = write_script(
        &dir,
        "fetch-slow.sh",
        "#!/bin/sh\nread -r _line\nexec sleep 60\n",
    );
    let (stop_tx, stop_rx) = watch::channel(false);
    let c_slow = FetchClient::new(Some(slow_script), Some(stop_rx));
    let task = tokio::spawn(async move {
        c_slow
            .request(FetchRequest {
                method: "GET",
                url: "https://api.devices.cloudflare.com/v0a4005/reg",
                headers: &[],
                body: "",
                route: None,
                timeout_sec: Some(60),
                max_bytes: None,
            })
            .await
    });
    tokio::task::yield_now().await;
    stop_tx.send(true).unwrap();
    let res = task.await.unwrap();
    assert_eq!(res, Err(FetchError::Cancelled));
}

// Пункт 2: reconcile_owned и remove_deleted_tunnel возвращают выделенные аккаунты
// удалённых туннелей, но НЕ возвращают аккаунт основного слота (reuseAccount=true).
#[test]
fn data_item2_retire_deleted_tunnel_accounts_keeps_primary() {
    let primary = sample_official_account("primary-1", "tok-p", [20u8; 32]);
    let ded1 = sample_official_account("ded-1", "tok-d1", [21u8; 32]);
    let ded2 = sample_official_account("ded-2", "tok-d2", [22u8; 32]);
    let mut data = ModuleData {
        account: Some(primary.clone()),
        owned: vec!["t-aaaaaa".into(), "t-aaaaab".into(), "t-aaaaac".into()],
        tunnel_accounts: vec![
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaaa".into(),
                account: ded1,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaab".into(),
                account: primary,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaac".into(),
                account: ded2,
            },
        ],
        ..ModuleData::default()
    };

    let (changed, retired1) = data.remove_deleted_tunnel("t-aaaaaa");
    assert!(changed);
    assert_eq!(retired1.len(), 1);
    assert_eq!(retired1[0].id, "ded-1");

    // Удаление туннеля с ключом основного слота не снимает регистрацию основного слота.
    let (changed2, retired2) = data.remove_deleted_tunnel("t-aaaaab");
    assert!(changed2);
    assert!(retired2.is_empty());

    // reconcile_owned при исчезновении t-aaaaac возвращает ded-2.
    let alive = std::collections::BTreeSet::new();
    let retired3 = data.reconcile_owned(&alive);
    assert_eq!(retired3.len(), 1);
    assert_eq!(retired3[0].id, "ded-2");
    assert!(data.owned.is_empty());
    assert!(data.tunnel_accounts.is_empty());
}
