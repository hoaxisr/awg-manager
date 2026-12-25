//! Сравнение вычислений Rust с эталонными выходами оригинальных функций Go из `go-ref`
//! на одинаковых синтетических входах (`B1`, `B3`–`B5`, `B15`, `B24`–`B26`, `B33`, `B45`–`B47`, `B52`, `B53`–`B56`).

use std::collections::BTreeSet;

use awgm_mod_telegram::*;

struct StubBridgeProvider;

impl BridgeCapabilityProvider for StubBridgeProvider {
    fn derive_bridge_capability(&self, host: &str, _base: &str, _secret: &MtProtoSecret) -> String {
        format!("stub-{host}")
    }

    fn secret_revision(&self, _secret: &MtProtoSecret) -> String {
        "stub-rev".to_owned()
    }
}

// Сверка: NormalizeMTProtoSecret, maskSecret, EffectiveTlsDomain против go-ref.
#[test]
fn go_parity_secrets_masking_and_tls_domain() {
    let raw = "00112233445566778899aabbccddeeff";
    for (input, want) in [
        ("  00112233445566778899AABBCCDDEEFF ", raw),
        ("dd00112233445566778899aabbccddeeff", raw),
        ("ee00112233445566778899aabbccddeeff79616e6465782e7275", raw),
    ] {
        assert_eq!(MtProtoSecret::normalize(input).unwrap().expose_hex(), want);
    }

    for bad in [
        "",
        "1234",
        "aa00112233445566778899aabbccddeeff",
        "ee00112233445566778899aabbccddeeff",
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
    ] {
        assert!(MtProtoSecret::normalize(bad).is_err(), "bad: {bad}");
    }

    for (input, want) in [
        ("", ""),
        ("short", "********"),
        ("12345678", "********"),
        ("123456789", "********6789"),
        (raw, "********eeff"),
    ] {
        assert_eq!(mask_secret(input), want, "mask({input:?})");
    }

    assert_eq!(effective_tls_domain(""), "ya.ru");
    assert_eq!(effective_tls_domain("   "), "ya.ru");
    assert_eq!(effective_tls_domain("  WWW.Example.COM "), "www.example.com");
}

// Сверка: InferEndpointPreset, constrainTproxyLimitsForRAMMB и GenerateEndpointTproxyConfigJSON против go-ref.
#[test]
fn go_parity_presets_ram_caps_and_tproxy_config_json() {
    let base = TelegramConfig::default();
    let make_ep = |host: &str, is_cdn: bool| WebProxyEndpoint {
        id: "ep-1".to_owned(),
        hostname: host.to_owned(),
        listen_port: 8084,
        admin_port: 8086,
        description: String::new(),
        preset: None,
        carrier_mode: None,
        is_cdn,
        enabled: true,
        external_backend: false,
        public_upstream: String::new(),
        base_path: String::new(),
    };

    assert_eq!(
        infer_endpoint_preset(&make_ep("home.keenetic.pro", true), &base).as_str(),
        "cdn_keendns"
    );
    assert_eq!(
        infer_endpoint_preset(&make_ep("home.keenetic.pro", false), &base).as_str(),
        "keendns"
    );
    assert_eq!(
        infer_endpoint_preset(&make_ep("proxy.example.com", true), &base).as_str(),
        "cdn_static"
    );
    assert_eq!(
        infer_endpoint_preset(&make_ep("proxy.example.com", false), &base).as_str(),
        "static_ip"
    );

    let spec = resolve_preset_spec(NetworkPreset::CdnKeenDns);
    let initial = RenderedLimitsOverride {
        carrier_batch_bytes: Some(spec.carrier_batch_bytes),
        max_pending_per_session: Some(spec.max_pending_per_session),
        max_streams_per_session: Some(spec.max_streams_per_session),
        ..RenderedLimitsOverride::default()
    };

    let ram256 = constrain_tproxy_limits_for_ram_mb(initial.clone(), 256);
    assert_eq!(ram256.carrier_batch_bytes, Some(524_288));
    assert_eq!(ram256.max_pending_per_session, Some(4_194_304));
    assert_eq!(ram256.max_streams_per_session, Some(64));
    assert_eq!(ram256.max_pending_global, Some(16_777_216));
    assert_eq!(ram256.max_sessions_global, Some(16));

    let ram512 = constrain_tproxy_limits_for_ram_mb(initial, 512);
    assert_eq!(ram512.carrier_batch_bytes, Some(2_097_152));
    assert_eq!(ram512.max_pending_per_session, Some(33_554_432));
    assert_eq!(ram512.max_streams_per_session, Some(128));
    assert_eq!(ram512.max_pending_global, None);
    assert_eq!(ram512.max_sessions_global, None);

    // Точное совпадение JSON-структуры с GenerateEndpointTproxyConfigJSON (при 0/512 MB без RAM-кэпа).
    let mut ep = make_ep("edge.example.com", true);
    ep.preset = Some(NetworkPreset::CdnKeenDns);
    let rendered = render_endpoint_tproxy_config_json(&ep, "profiles.json", "token.key", 512)
        .unwrap()
        .unwrap();
    let got_val: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    let go_val: serde_json::Value = serde_json::from_str(
        r#"{
          "admin_listen": "",
          "limits": {
            "carrier_batch_bytes": 2097152,
            "max_pending_per_session": 33554432,
            "max_streams_per_session": 128
          },
          "listen": "127.0.0.1:8084",
          "profiles_file": "profiles.json",
          "public_fallback": "builtin",
          "public_hostname": "edge.example.com",
          "static_routes": "exact",
          "timeouts": {
            "idle": "300s",
            "long_poll": "25s",
            "reconnect_grace": "120s"
          },
          "token_key_file": "token.key"
        }"#,
    )
    .unwrap();
    assert_eq!(got_val, go_val);
}

// Сверка: ValidateDirectPort, parsePublicWANIfaces, directChainAcceptsTCPPort и renderDirectWANHook(8443) против go-ref.
#[test]
fn go_parity_direct_ports_and_wan_firewall() {
    let go_policy = PortPolicy::go_reference_reserved();
    for (port, want_ok) in [
        (0u16, false),
        (443, false),
        (1023, false),
        (1024, true),
        (2222, false),
        (2398, false),
        (8084, false),
        (8085, false),
        (8086, false),
        (8443, true),
        (9008, false),
        (9009, false),
        (51820, false),
        (65535, true),
    ] {
        assert_eq!(
            validate_direct_port(port, &go_policy).is_ok(),
            want_ok,
            "port {port}"
        );
    }

    let ndm_input = "-N _NDM_INPUT\n\
        -A _NDM_INPUT -i eth3 -m ndmslin --slin 3 (public) -j _NDM_IP_PUBLIC\n\
        -A _NDM_INPUT -i br0 -j _NDM_IP_PRIVATE\n\
        -A _NDM_INPUT -i qmi_br0 -j _NDM_IP_PUBLIC\n\
        -A _NDM_INPUT -i ppp0 -j _NDM_IP_PUBLIC\n\
        -A _NDM_INPUT ! -i eth9 -j _NDM_IP_PUBLIC\n\
        -A _NDM_INPUT -i opkgtun10 -j _NDM_IP_PUBLIC\n\
        -A _NDM_INPUT -i nwg2 -j _NDM_IP_PUBLIC\n";
    let ifaces = parse_public_wan_ifaces(ndm_input);
    assert_eq!(ifaces, vec!["eth3", "qmi_br0", "ppp0"]);

    let wan_set: BTreeSet<String> = ifaces.into_iter().collect();
    assert!(direct_chain_accepts_tcp_port(
        "-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp -m tcp --dport 8443 -m comment --comment AWGM_TG_MTPROTO_WAN -j ACCEPT\n",
        8443,
        &wan_set
    ));
    assert!(!direct_chain_accepts_tcp_port(
        "-A _NDM_IP_PUBLIC -i qmi_br0 -s 1.2.3.4/32 -p tcp --dport 8443 -j ACCEPT\n",
        8443,
        &wan_set
    ));
    assert!(!direct_chain_accepts_tcp_port(
        "-A _NDM_IP_PUBLIC -i br1 -p tcp --dport 8443 -j ACCEPT\n",
        8443,
        &wan_set
    ));
    assert!(!direct_chain_accepts_tcp_port(
        "-A _NDM_IP_PUBLIC -i qmi_br0 -p tcp --dport 9443 -j ACCEPT\n",
        8443,
        &wan_set
    ));

    // Побайтовое совпадение отрисованного shell-хука с Go renderDirectWANHook(8443).
    let go_hook = r#"#!/bin/sh
# Managed by awg-manager (Telegram MTProto direct ingress). Do not edit.
[ "$type" = "ip6tables" ] && exit 0
[ "$table" = "filter" ] || [ -z "$table" ] || exit 0
PORT="8443"
CMT="AWGM_TG_MTPROTO_WAN"
IPTABLES=/opt/sbin/iptables
[ -x "$IPTABLES" ] || IPTABLES=iptables
KREL="$(uname -r 2>/dev/null || true)"
if [ -n "$KREL" ] && ! grep -q "^xt_comment " /proc/modules 2>/dev/null; then
    for p in "/lib/modules/${KREL}/xt_comment.ko" "/lib/modules/${KREL}/kernel/net/netfilter/xt_comment.ko"; do
        if [ -f "$p" ]; then
            insmod "$p" 2>/dev/null || true
            break
        fi
    done
fi
run() { "$IPTABLES" -w 5 "$@" 2>/dev/null || "$IPTABLES" -w "$@" 2>/dev/null || "$IPTABLES" "$@" 2>/dev/null; }

# Открывать пока некуда: файрвол ещё не собран или WAN не поднят. Для ndm это
# не сбой — он позовёт хук снова на следующей пересборке; awg-manager же ждёт
# результата и получает причину.
not_ready() {
    [ -n "$AWGM_SYNC" ] || exit 0
    echo "$1"
    exit 1
}

run -L _NDM_IP_PUBLIC -n >/dev/null 2>&1 || not_ready "нет цепочки _NDM_IP_PUBLIC"

WAN_IFACES=""
NDM_RULES="$(run -S _NDM_INPUT)" || not_ready "не удалось прочитать цепочку _NDM_INPUT: WAN-интерфейсы неизвестны"
set -f
while IFS= read -r line; do
    set -- $line
    [ "$1" = "-A" ] && [ "$2" = "_NDM_INPUT" ] || continue
    in_if=""
    target=""
    neg_if=0
    prev=""
    prev2=""
    for tok in "$@"; do
        if [ "$prev" = "-i" ] || [ "$prev" = "--in-interface" ]; then
            if [ "$prev2" = "!" ]; then
                neg_if=1
            else
                in_if="$tok"
            fi
        elif [ "$prev" = "-j" ] || [ "$prev" = "--jump" ]; then
            target="$tok"
        fi
        prev2="$prev"
        prev="$tok"
    done
    [ "$target" = "_NDM_IP_PUBLIC" ] || continue
    [ "$neg_if" = "0" ] || continue
    case "$in_if" in
        ""|lo|br[0-9]*|opkgtun*|t2s*|tun*|tap*|wg*|nwg*|awg*|sstp*|ovpn*) continue ;;
    esac
    case " $WAN_IFACES " in
        *" $in_if "*) ;;
        *) WAN_IFACES="${WAN_IFACES:+$WAN_IFACES }$in_if" ;;
    esac
done <<EOF
$NDM_RULES
EOF

[ -n "$WAN_IFACES" ] || not_ready "нет активного WAN-интерфейса: порт tcp/${PORT} открывать не на чем"

ok=1
for ifc in $WAN_IFACES; do
    if ! run -C _NDM_IP_PUBLIC -i "$ifc" -p tcp -m tcp --dport "$PORT" -m comment --comment "$CMT" -j ACCEPT; then
        run -I _NDM_IP_PUBLIC 1 -i "$ifc" -p tcp -m tcp --dport "$PORT" -m comment --comment "$CMT" -j ACCEPT || ok=0
    fi
done

if [ "$ok" != "1" ]; then
    logger -t awgm-tg-mtproto-wan "FAILED to apply WAN firewall rule for tcp/${PORT}" 2>/dev/null || true
    exit 1
fi
exit 0
"#;
    assert_eq!(render_direct_wan_hook(8443), go_hook);
}

// Сверка: BuildTgLinks (dual, cdn_http, direct_fake_tls) и preserveUpstreamPasswords против go-ref.
#[test]
fn go_parity_links_and_socks5_password_preservation() {
    let raw = "00112233445566778899aabbccddeeff";
    let sec = MtProtoSecret::normalize(raw).unwrap();
    let provider = StubBridgeProvider;
    let grant = ExplicitRevealGrant::for_explicit_reveal_request();

    let user = TelegramUser {
        id: "u-1".to_owned(),
        remark: "Main".to_owned(),
        secret: sec.clone(),
        enabled: true,
        created_at: String::new(),
    };

    // dual (пустой tls_domain → ya.ru)
    let dual_cfg = TelegramConfig {
        scenario: Scenario::Dual,
        public_hostname: "tg.example.com, tg2.example.com".to_owned(),
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        tls_domain: String::new(),
        secret: Some(sec.clone()),
        users: vec![user.clone()],
        ..TelegramConfig::default()
    };
    let rev_dual = reveal_user_links(grant, &dual_cfg, Some("u-1"), &provider, |_, _| true).unwrap();
    assert_eq!(
        rev_dual.mtproxy_secret,
        "ee00112233445566778899aabbccddeeff79612e7275"
    );
    assert_eq!(
        rev_dual.mtproxy_url,
        "tg://proxy?server=203.0.113.10&port=8443&secret=ee00112233445566778899aabbccddeeff79612e7275"
    );
    assert_eq!(
        rev_dual.mtproxy_tme_url,
        "https://t.me/proxy?server=203.0.113.10&port=8443&secret=ee00112233445566778899aabbccddeeff79612e7275"
    );
    assert_eq!(
        rev_dual.tg_url,
        "tg://webproxy?server=tg.example.com&secret=00112233445566778899aabbccddeeff"
    );
    assert_eq!(
        rev_dual.tme_url,
        "https://t.me/webproxy?server=tg.example.com&secret=00112233445566778899aabbccddeeff"
    );
    assert_eq!(rev_dual.direct_host, "203.0.113.10");

    // cdn_http
    let cdn_cfg = TelegramConfig {
        scenario: Scenario::CdnHttp,
        public_hostname: "tg.example.com, tg2.example.com".to_owned(),
        direct_host: "stale.example.com".to_owned(),
        direct_port: 8443,
        tls_domain: "www.google.com".to_owned(),
        secret: Some(sec.clone()),
        users: vec![user.clone()],
        ..TelegramConfig::default()
    };
    let rev_cdn = reveal_user_links(grant, &cdn_cfg, Some("u-1"), &provider, |_, _| true).unwrap();
    assert_eq!(rev_cdn.direct_host, "");
    assert_eq!(rev_cdn.mtproxy_secret, "");
    assert_eq!(rev_cdn.mtproxy_url, "");
    assert_eq!(rev_cdn.mtproxy_tme_url, "");
    assert_eq!(
        rev_cdn.tg_url,
        "tg://webproxy?server=tg.example.com&secret=00112233445566778899aabbccddeeff"
    );

    // direct_fake_tls
    let direct_cfg = TelegramConfig {
        scenario: Scenario::DirectFakeTls,
        public_hostname: "tg.example.com".to_owned(),
        direct_host: "203.0.113.10".to_owned(),
        direct_port: 8443,
        tls_domain: "example.org".to_owned(),
        secret: Some(sec),
        users: vec![user],
        ..TelegramConfig::default()
    };
    let rev_dir = reveal_user_links(grant, &direct_cfg, Some("u-1"), &provider, |_, _| true).unwrap();
    assert_eq!(
        rev_dir.mtproxy_secret,
        "ee00112233445566778899aabbccddeeff6578616d706c652e6f7267"
    );
    assert_eq!(rev_dir.tg_url, "");
    assert_eq!(rev_dir.tme_url, "");

    // preserveUpstreamPasswords
    let stored = vec![UpstreamSpec {
        id: "up-socks".to_owned(),
        kind: UpstreamKind::Socks5,
        device: String::new(),
        address: "10.0.0.2:1080".to_owned(),
        username: "tguser".to_owned(),
        password: Some(SecretString::new("secret-val")),
        weight: 1,
        enabled: true,
    }];
    let same = preserve_upstream_passwords(
        vec![UpstreamSpec {
            password: None,
            weight: 3,
            ..stored[0].clone()
        }],
        &stored,
    );
    assert_eq!(same[0].password.as_ref().map(SecretString::expose), Some("secret-val"));

    let diff_addr = preserve_upstream_passwords(
        vec![UpstreamSpec {
            password: None,
            address: "203.0.113.9:1080".to_owned(),
            ..stored[0].clone()
        }],
        &stored,
    );
    assert!(diff_addr[0].password.is_none());

    let diff_user = preserve_upstream_passwords(
        vec![UpstreamSpec {
            password: None,
            username: "other".to_owned(),
            ..stored[0].clone()
        }],
        &stored,
    );
    assert!(diff_user[0].password.is_none());
}
