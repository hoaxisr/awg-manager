//! Минимальная конфигурация внешнего исполнителя `bin/awgm-mtproto` и политика
//! внешнего прямого адреса `B38` (`MODULES.md §3, §8`, решение автора по `#1477`).
//!
//! Этот файл описывает только контракт данных между модулем `awgm-mod-telegram`
//! и отдельным бинарём `bin/awgm-mtproto`:
//! - `MTPROTO_CONFIG_FILE` (`0600` в `AWGM_RUN_DIR`) не содержит `tokenKey`,
//!   секретов выключенных пользователей, `remark` и настроек TProxy;
//! - `directListen` получает `0.0.0.0:<directPort>` только при `allow_public_direct == true`
//!   (явный внешний `directHost` + подтверждённое правило WAN-файрвола), иначе — `127.0.0.1:<directPort>`;
//! - `rawListen` всегда привязан исключительно к числовому loopback (`127.0.0.1` / `[::1]`).

use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use serde::{Deserialize, Serialize};

use crate::address::parse_loopback_socket_addr;
use crate::config::{TelegramConfig, render_mtproto_config};
use crate::egress::{UpstreamSpec, validate_upstreams};
use crate::ports::{PortPolicy, validate_direct_port};
use crate::secret::MtProtoSecret;

/// Имя временного файла `0600` конфигурации исполнителя внутри `AWGM_RUN_DIR` (`MODULES.md §8`).
pub const MTPROTO_CONFIG_FILE: &str = "mtproto-runtime.json";

/// Имя Unix-сокета `0600` внутри `AWGM_RUN_DIR` для чтения живого `connectedCount` по запросу (`B41`).
pub const MTPROTO_STATS_SOCK: &str = "mtproto-stats.sock";

/// Служебный идентификатор для непросроченного `legacy_secret`.
const SYNTHETIC_LEGACY_ID: &str = "__legacy";

/// Служебный идентификатор для постоянного секрета-заглушки `B30`.
const SYNTHETIC_DUMMY_ID: &str = "__dummy";

/// Один авторизованный пользователь в минимальной конфигурации исполнителя `awgm-mtproto`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MtprotoWorkerUser {
    pub id: String,
    pub secret: MtProtoSecret,
}

impl fmt::Debug for MtprotoWorkerUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MtprotoWorkerUser")
            .field("id", &self.id)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

/// Минимальная очищенная конфигурация внешнего исполнителя `bin/awgm-mtproto`
/// (`MODULES.md §8`, `B30`, `B38`, `B40`).
///
/// Не содержит `tokenKey`, секретов выключенных пользователей, TProxy-настроек и
/// пользовательских заметок; сравнение на равенство определяет необходимость
/// перезапуска исполнителя (`B40`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MtprotoWorkerSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_listen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_listen: Option<String>,
    pub tls_domain: String,
    pub users: Vec<MtprotoWorkerUser>,
    pub upstreams: Vec<UpstreamSpec>,
}

impl fmt::Debug for MtprotoWorkerSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MtprotoWorkerSpec")
            .field("direct_listen", &self.direct_listen)
            .field("raw_listen", &self.raw_listen)
            .field("tls_domain", &self.tls_domain)
            .field("users_count", &self.users.len())
            .field("upstreams", &self.upstreams)
            .finish()
    }
}

impl MtprotoWorkerSpec {
    /// Строит минимальную спецификацию внешнего исполнителя из канонического [`TelegramConfig`].
    ///
    /// Если `allow_public_direct == true`, прямой слушатель получает `0.0.0.0:<directPort>` (`B38`),
    /// иначе — безопасный `127.0.0.1:<directPort>` без экспозиции на внешние интерфейсы.
    /// Локальный сырой слушатель (`raw_listen`) всегда ограничен числовым loopback.
    pub fn from_config(
        cfg: &TelegramConfig,
        dummy_secret: &MtProtoSecret,
        allow_public_direct: bool,
        now_unix_secs: i64,
    ) -> Result<Self, String> {
        validate_upstreams(&cfg.upstreams).map_err(|e| e.to_string())?;
        let rendered = render_mtproto_config(cfg, dummy_secret, now_unix_secs)
            .map_err(|e| e.to_string())?;
        if rendered.direct_enabled {
            validate_direct_port(cfg.effective_direct_port(), &PortPolicy::module_internal())
                .map_err(|e| e.to_string())?;
        }

        let direct_listen = if rendered.direct_enabled {
            let addr = if allow_public_direct {
                let raw = rendered
                    .direct_listen
                    .as_deref()
                    .ok_or_else(|| "отсутствует адрес прямого слушателя MTProto".to_owned())?;
                raw.parse::<SocketAddr>()
                    .map_err(|e| format!("некорректный адрес прямого слушателя MTProto: {e}"))?
            } else {
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), cfg.effective_direct_port())
            };
            Some(addr)
        } else {
            None
        };

        let raw_listen = match rendered.raw_listen.as_deref() {
            Some(raw) => Some(parse_loopback_socket_addr(raw).map_err(|e| e.to_string())?),
            None => None,
        };

        if direct_listen.is_none() && raw_listen.is_none() {
            return Err("должен быть включён прямой или локальный слушатель MTProto".to_owned());
        }
        if let (Some(d), Some(r)) = (direct_listen, raw_listen)
            && d.port() == r.port()
            && (d.ip().is_unspecified() || d.ip() == r.ip())
        {
            return Err(format!(
                "порт прямого MTProto {} совпадает с локальным бэкендом {}",
                d.port(),
                r
            ));
        }

        let mut users = Vec::with_capacity(cfg.users.len() + 1);
        let mut used_ids: HashSet<String> = HashSet::new();
        let mut active_secret_hex: HashSet<String> = HashSet::new();

        for user in &cfg.users {
            if !user.enabled {
                continue;
            }
            let id = user.id.trim().to_owned();
            if id.is_empty() {
                return Err("у включённого пользователя пустой id".to_owned());
            }
            if !used_ids.insert(id.to_ascii_lowercase()) {
                return Err(format!("повторяющийся id пользователя '{id}'"));
            }
            let secret_hex = user.secret.expose_hex();
            if !active_secret_hex.insert(secret_hex.to_owned()) {
                return Err(format!(
                    "секрет пользователя '{id}' уже назначен другому включённому пользователю"
                ));
            }
            users.push(MtprotoWorkerUser {
                id,
                secret: user.secret.clone(),
            });
        }

        // Непросроченный legacy-секрет или постоянная заглушка B30 (если все пользователи выключены).
        for secret in &rendered.secrets {
            let secret_hex = secret.expose_hex();
            if active_secret_hex.contains(secret_hex) {
                continue;
            }
            let base_id = if rendered.using_dummy_secret {
                SYNTHETIC_DUMMY_ID
            } else {
                SYNTHETIC_LEGACY_ID
            };
            let id = unique_synthetic_id(base_id, &used_ids);
            used_ids.insert(id.to_ascii_lowercase());
            active_secret_hex.insert(secret_hex.to_owned());
            users.push(MtprotoWorkerUser {
                id,
                secret: secret.clone(),
            });
        }

        if users.is_empty() {
            return Err("нет активного секрета MTProto".to_owned());
        }

        Ok(Self {
            direct_listen: direct_listen.map(|a| a.to_string()),
            raw_listen: raw_listen.map(|a| a.to_string()),
            tls_domain: rendered.effective_tls_domain,
            users,
            upstreams: rendered.enabled_upstreams,
        })
    }

    /// Возвращает все секреты и пароли спецификации для принудительной редакции логов исполнителя.
    pub fn secrets_for_redaction(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.users.len() + self.upstreams.len());
        for user in &self.users {
            out.push(user.secret.expose_hex().to_owned());
        }
        for up in &self.upstreams {
            if let Some(pwd) = &up.password
                && !pwd.is_empty()
            {
                out.push(pwd.expose().to_owned());
            }
        }
        out
    }
}

fn unique_synthetic_id(base: &str, used_ids: &HashSet<String>) -> String {
    if !used_ids.contains(&base.to_ascii_lowercase()) {
        return base.to_owned();
    }
    let mut suffix = 1u64;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !used_ids.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Проверяет, указывает ли `direct_host` исключительно на loopback-адрес (`127.0.0.1`, `::1`, `localhost`).
pub fn is_loopback_direct_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let unbracketed = unbracket_host(trimmed);
    unbracketed.parse::<IpAddr>().is_ok_and(|ip| match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    })
}

/// Явный внешний endpoint `B38`: непустой `direct_host` вне loopback и wildcard (`0.0.0.0`/`::`)
/// (FQDN или числовой внешний IP). Только для него разрешается правило WAN-файрвола и `0.0.0.0`.
pub fn is_explicit_external_direct_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() || is_loopback_direct_host(trimmed) {
        return false;
    }
    match unbracket_host(trimmed).parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => !v4.is_unspecified(),
        Ok(IpAddr::V6(v6)) => {
            !v6.is_unspecified() && !v6.to_ipv4_mapped().is_some_and(|v4| v4.is_unspecified())
        }
        Err(_) => true,
    }
}

fn unbracket_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Scenario;
    use crate::users::TelegramUser;

    fn sample_secret(hex: &str) -> MtProtoSecret {
        MtProtoSecret::normalize(hex).expect("валидный секрет")
    }

    // B38: матрица распознавания явного внешнего direct_host (loopback и wildcard всегда запрещены для WAN).
    #[test]
    fn explicit_external_direct_host_policy_b38() {
        for host in [
            "",
            " ",
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "127.0.0.2",
            "[::1]",
            "::1",
            "0.0.0.0",
            "::",
            "[::]",
            "::ffff:127.0.0.1",
            "::ffff:0.0.0.0",
        ] {
            assert!(!is_explicit_external_direct_host(host), "{host:?}");
        }
        for host in [
            "mt.example.com",
            "203.0.113.10",
            "10.0.0.2",
            "2001:db8::1",
            "[2001:db8::1]",
        ] {
            assert!(is_explicit_external_direct_host(host), "{host:?}");
        }
        assert!(is_loopback_direct_host("::ffff:127.0.0.1"));
        assert!(is_loopback_direct_host("[::1]"));
        assert!(!is_loopback_direct_host("0.0.0.0"));
        assert!(!is_explicit_external_direct_host("0.0.0.0"));
    }

    // B30 + B38: loopback fallback, 0.0.0.0 только при allow_public_direct, raw всегда loopback,
    // выключенные пользователи исключены, при пустых активных используется dummy, Debug скрывает секреты.
    #[test]
    fn spec_from_config_enforces_b38_b30_and_redacts_debug() {
        let dummy = sample_secret("11111111111111111111111111111111");
        let disabled_sec = sample_secret("22222222222222222222222222222222");
        let enabled_sec = sample_secret("33333333333333333333333333333333");

        let mut cfg = TelegramConfig {
            enabled: true,
            scenario: Scenario::Dual,
            direct_host: "mt.example.com".to_owned(),
            direct_port: 18443,
            backend: "127.0.0.1:12398".to_owned(),
            users: vec![TelegramUser {
                id: "off".to_owned(),
                remark: "Disabled".to_owned(),
                secret: disabled_sec.clone(),
                enabled: false,
                created_at: String::new(),
            }],
            ..TelegramConfig::default()
        };

        // Все пользователи выключены + allow_public_direct=false -> loopback + __dummy, без disabled_sec.
        let spec_loopback = MtprotoWorkerSpec::from_config(&cfg, &dummy, false, 1_700_000_000)
            .expect("спецификация loopback");
        assert_eq!(spec_loopback.direct_listen.as_deref(), Some("127.0.0.1:18443"));
        assert_eq!(spec_loopback.raw_listen.as_deref(), Some("127.0.0.1:12398"));
        assert_eq!(spec_loopback.users.len(), 1);
        assert_eq!(spec_loopback.users[0].id, "__dummy");
        assert_eq!(spec_loopback.users[0].secret, dummy);
        let serialized = serde_json::to_string(&spec_loopback).expect("json");
        assert!(!serialized.contains(disabled_sec.expose_hex()));
        assert!(!serialized.contains("tokenKey"));
        let dbg_text = format!("{spec_loopback:?}");
        assert!(!dbg_text.contains(dummy.expose_hex()));

        // Включаем пользователя + allow_public_direct=true -> 0.0.0.0:<directPort>, raw всё равно loopback.
        cfg.users.push(TelegramUser {
            id: "u1".to_owned(),
            remark: "Active".to_owned(),
            secret: enabled_sec.clone(),
            enabled: true,
            created_at: String::new(),
        });
        let spec_public = MtprotoWorkerSpec::from_config(&cfg, &dummy, true, 1_700_000_000)
            .expect("спецификация public");
        assert_eq!(spec_public.direct_listen.as_deref(), Some("0.0.0.0:18443"));
        assert_eq!(spec_public.raw_listen.as_deref(), Some("127.0.0.1:12398"));
        assert_eq!(spec_public.users.len(), 1);
        assert_eq!(spec_public.users[0].id, "u1");
        assert_eq!(spec_public.users[0].secret, enabled_sec);
    }
}
