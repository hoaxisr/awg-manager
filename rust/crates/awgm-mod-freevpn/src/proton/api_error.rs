//! Отказ API ProtonVPN.

use awgm_proto::fetch::{CERT_WRONG_HOST, TLS_BROKEN};

use super::*;

/// Ошибка обращения к API ProtonVPN (HTTP, транспорт `awgm-fetch` или разбор ответа).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtonApiError {
    pub status: u16,
    pub code: i32,
    pub message: String,
    pub session_dead: bool,
    pub cancelled: bool,
    /// Запрос шёл через туннель, выбранный для Proton.
    pub through_tunnel: bool,
}

impl ProtonApiError {
    pub fn api(status: u16, code: i32, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            session_dead: false,
            cancelled: false,
            through_tunnel: false,
        }
    }

    pub fn parse_or_http(status: u16, error: &serde_json::Error) -> Self {
        if status != 200 {
            return Self::api(status, 0, format!("HTTP {status}"));
        }
        Self::api(
            status,
            0,
            format!(
                "API Proton: разбор ответа: строка {}, колонка {}",
                error.line(),
                error.column()
            ),
        )
    }

    pub fn transport(message: String, cancelled: bool) -> Self {
        Self {
            status: 0,
            code: 0,
            message,
            session_dead: false,
            cancelled,
            through_tunnel: false,
        }
    }

    pub fn session_dead(status: u16, code: i32, message: String) -> Self {
        Self {
            status,
            code,
            message,
            session_dead: true,
            cancelled: false,
            through_tunnel: false,
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }

    /// Прежним ключом продлиться нельзя: сессия мертва или ключ занят чужой учётной записью.
    pub fn needs_new_key(&self) -> bool {
        self.session_dead || self.is_unauthorized() || self.code == PROTON_CODE_KEY_CONFLICT
    }

    pub fn to_domain_error(&self) -> FreeVpnError {
        if self.status == 429 {
            return FreeVpnError::ProtonRateLimited(
                "API Proton: превышен лимит запросов (HTTP 429) — повторите позже".to_owned(),
            );
        }
        if self.status == 0 {
            let why = sanitize_api_message(&self.message);
            // Провайдер под этим именем отдаёт свой адрес: чужой сертификат либо обрыв на входе.
            if [CERT_WRONG_HOST, TLS_BROKEN].iter().any(|s| why.contains(s)) {
                return FreeVpnError::ProtonSpoofed(if self.through_tunnel {
                    format!("Proton недоступен и через выбранный туннель, выберите другой: {why}")
                } else {
                    format!("провайдер, похоже, не пускает к Proton: {why} — войдите через туннель, выбрав его для запросов к Proton")
                });
            }
            return FreeVpnError::ProtonUpstream(format!("запрос к Proton не удался: {why}"));
        }
        let mut msg = format!(
            "API Proton: HTTP {}, код {}: {}",
            self.status,
            self.code,
            sanitize_api_message(&self.message)
        );
        if self.session_dead || self.is_unauthorized() {
            msg.push_str(" — сессия больше не действует, нажмите «Сменить ключ»");
        } else if self.code == PROTON_CODE_KEY_CONFLICT {
            msg.push_str(" — ключ занят другой учётной записью, нажмите «Сменить ключ»");
        } else if self.code == PROTON_CODE_OLD_APP || self.code == PROTON_CODE_OLD_API {
            msg.push_str(" — Proton не принимает эту версию клиента, обновите AWG Manager");
        }
        FreeVpnError::ProtonUpstream(msg)
    }
}

/// Очищает текст ответа API Proton перед возвратом наружу: без управляющих и невидимых символов.
pub fn sanitize_api_message(raw: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{AD}'
                    | '\u{61C}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
            )
    };
    let cleaned: String = raw
        .chars()
        .map(|c| if hidden(c) { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded: String = collapsed.chars().take(240).collect();
    if bounded.is_empty() {
        "ошибка API без описания".to_owned()
    } else {
        bounded
    }
}
