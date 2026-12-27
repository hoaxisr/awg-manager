//! Тексты отказов разбора регистрации и проверка id/token.

use super::*;
use crate::test_account::sample_acct;

fn refusal<T>(res: Result<T, FreeVpnError>, case: &str) -> String {
    match res {
        Err(FreeVpnError::Upstream(text)) => text,
        Err(other) => panic!("{case}: не тот отказ: {other}"),
        Ok(_) => panic!("{case}: принято"),
    }
}

fn body(id: &str, token: &str) -> Vec<u8> {
    serde_json::json!({"id": id, "token": token, "warp_enabled": false}).to_string().into_bytes()
}

fn with_patch(reg: &[u8], patch: &[u8]) -> Result<(WarpAccount, bool), FreeVpnError> {
    parse_registration_response_with_patch(reg, Some(patch), "priv", "pub", 1)
}

#[test]
fn broken_body_is_named_by_its_request() {
    let existing = sample_acct("old", "tok", [7u8; 32]);
    let ok = body("dev-1", "tok-1");
    let reg = "Cloudflare API: разбор ответа: строка 1, колонка 1";
    let patch = "Cloudflare API: разбор ответа PATCH: строка 1, колонка 1";
    for (case, got, want) in [
        ("POST", refusal(registration_status(b"{"), "POST"), reg),
        ("POST перед PATCH", refusal(with_patch(b"{", b"{}"), "POST"), reg),
        ("PATCH", refusal(with_patch(&ok, b"{"), "PATCH"), patch),
        ("ротация", refusal(parse_rotation_account_response(b"{", &existing, "priv", "pub", 1), "ротация"), reg),
    ] {
        assert_eq!(got, want, "{case}");
    }
}

// Проверка стоит до разбора `PATCH`: негодный `PATCH` не подменяет причину.
#[test]
fn unusable_identity_is_refused_everywhere_it_is_read() {
    for (id, token, want) in [
        ("", "tok", "Cloudflare API: в ответе нет id/token"),
        ("dev-1", "", "Cloudflare API: в ответе нет id/token"),
        ("a/b", "tok", "Cloudflare API: некорректный id регистрации"),
        ("dev-1", "a\u{1}", "Cloudflare API: некорректный token регистрации"),
    ] {
        let reg = body(id, token);
        let parsed = parse_reg(&reg, "").unwrap();
        for (case, got) in [
            ("статус", refusal(registration_status(&reg), "статус")),
            ("с PATCH", refusal(with_patch(&reg, b"{"), "с PATCH")),
            ("итог", refusal(finalize_registration_response(parsed, "priv", "pub", 1), "итог")),
        ] {
            assert_eq!(got, want, "{case}: id {id:?}, token {token:?}");
        }
    }
}

// Ответ ротации id и token не несёт: они остаются прежними.
#[test]
fn rotation_does_not_ask_for_identity() {
    let existing = sample_acct("old", "tok", [7u8; 32]);
    for reply in [&b"{}"[..], &body("", "")] {
        let account = parse_rotation_account_response(reply, &existing, "priv", "pub", 1).unwrap();
        assert_eq!((account.id.as_str(), account.token.as_str()), ("old", "tok"));
    }
}
