//! Модель пользователей Telegram-прокси, ротация и отзыв секретов.
//!
//! Покрывает пункты `B15`, `B16`, `B17`, `B18`, `B19`, `B20`, `B23`, `B24`.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::TelegramConfig;
use crate::secret::{MtProtoSecret, SecretError};

/// Срок действия прежнего (`legacy`) секрета после ротации: 7 суток (`B20`).
pub const DEFAULT_LEGACY_GRACE_SECS: i64 = 7 * 24 * 60 * 60;

/// Источник энтропии для генерации 16-байтных секретов (`B16`, `B17`, `B20`).
///
/// Передаётся извне, чтобы библиотека оставалась без криптографического и
/// платформенного ввода-вывода и позволяла детерминированно тестировать отказ RNG.
pub trait EntropySource {
    /// Возвращает 16 случайных байт либо ошибку источника энтропии.
    fn next_secret_bytes(&mut self) -> Result<[u8; 16], String>;
}

/// Максимальная длина идентификатора пользователя (совпадает с лимитом имени профиля `tproxy`, `B56`).
pub const MAX_USER_ID_LEN: usize = 64;

/// Ошибка операции над пользователями и секретами (`B15`–`B20`, `Q11`).
///
/// Не содержит исходных секретов.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UserError {
    /// Недопустимый идентификатор пользователя (пустой, длиннее 64 символов или недопустимые символы).
    #[error("недопустимый идентификатор пользователя: {reason}")]
    InvalidUserId { reason: String },
    /// Пользователь с таким идентификатором уже существует.
    #[error("пользователь с идентификатором '{user_id}' уже существует")]
    DuplicateUserId { user_id: String },
    /// Ошибка формата секрета (`B15`).
    #[error(transparent)]
    InvalidSecret(#[from] SecretError),
    /// Такой нормализованный секрет уже назначен другому пользователю (`B17`, `B18`).
    #[error("секрет уже используется пользователем '{existing_remark}'")]
    DuplicateSecret { existing_remark: String },
    /// Пользователь с указанным `id` не найден или список пользователей пуст (`B18`, `B20`, `Q11`).
    #[error("пользователь '{user_id}' не найден")]
    NotFound { user_id: String },
    /// Отказ источника энтропии (`B17`).
    #[error("не удалось сгенерировать секрет: {reason}")]
    EntropyFailed { reason: String },
}

/// Внутренняя запись пользователя с секретом (`B16`).
///
/// `Debug` скрывает `secret`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TelegramUser {
    /// Уникальный идентификатор пользователя.
    pub id: String,
    /// Пользовательское имя / пометка.
    pub remark: String,
    /// Нормализованный 16-байтный MTProto-секрет.
    pub secret: MtProtoSecret,
    /// Признак активности учётной записи.
    pub enabled: bool,
    /// Метка времени создания в формате RFC3339 (UTC).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created_at: String,
}

impl TelegramUser {
    /// Преобразует запись в публичное представление без поля секрета (`B23`, `B24`).
    pub fn to_public(&self) -> PublicTelegramUser {
        PublicTelegramUser {
            id: self.id.clone(),
            remark: self.remark.clone(),
            secret_masked: self.secret.masked(),
            enabled: self.enabled,
            created_at: self.created_at.clone(),
        }
    }
}

impl fmt::Debug for TelegramUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramUser")
            .field("id", &self.id)
            .field("remark", &self.remark)
            .field("secret", &"[REDACTED]")
            .field("enabled", &self.enabled)
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// Публичное представление пользователя для статуса и списков (`B23`, `B24`).
///
/// Структурно не имеет поля исходного секрета.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicTelegramUser {
    /// Идентификатор пользователя.
    pub id: String,
    /// Имя пользователя.
    pub remark: String,
    /// Маска секрета (`********<последние 4 символа>`).
    pub secret_masked: String,
    /// Признак активности.
    pub enabled: bool,
    /// Метка времени создания в RFC3339.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created_at: String,
}

/// Параметры обновления существующего пользователя (`B18`).
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateUserOptions {
    /// Новое имя (если непустое после обрезки пробелов).
    #[serde(default)]
    pub remark: Option<String>,
    /// Новое значение флага активности.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Новый секрет, заданный вручную (подвергается нормализации `B15`).
    #[serde(default)]
    pub secret: Option<String>,
    /// Флаг перегенерации секрета через `EntropySource`.
    #[serde(default)]
    pub regenerate_secret: bool,
}

impl fmt::Debug for UpdateUserOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateUserOptions")
            .field("remark", &self.remark)
            .field("enabled", &self.enabled)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("regenerate_secret", &self.regenerate_secret)
            .finish()
    }
}

/// Проверяет корректность идентификатора пользователя (1..=64 символа из `[A-Za-z0-9._-]`).
pub fn validate_user_id(user_id: &str) -> Result<String, UserError> {
    let trimmed = user_id.trim();
    if trimmed.is_empty() {
        return Err(UserError::InvalidUserId {
            reason: "идентификатор не может быть пустым".to_owned(),
        });
    }
    if trimmed.len() > MAX_USER_ID_LEN {
        return Err(UserError::InvalidUserId {
            reason: format!("длина идентификатора превышает {MAX_USER_ID_LEN} символов"),
        });
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(UserError::InvalidUserId {
            reason: "допустимы только латинские буквы, цифры, '.', '_' и '-'".to_owned(),
        });
    }
    Ok(trimmed.to_owned())
}

/// Создаёт нового пользователя и возвращает обновлённую копию конфигурации (`B16`, `B17`).
///
/// При сбое проверки или отказе энтропии исходная конфигурация не изменяется.
pub fn create_user<E: EntropySource>(
    cfg: &TelegramConfig,
    user_id: impl Into<String>,
    remark: &str,
    raw_secret: Option<&str>,
    now_unix_secs: i64,
    entropy: &mut E,
) -> Result<TelegramConfig, UserError> {
    let raw_id = user_id.into();
    let validated_id = validate_user_id(&raw_id)?;
    if cfg
        .users
        .iter()
        .any(|u| u.id.eq_ignore_ascii_case(&validated_id))
    {
        return Err(UserError::DuplicateUserId {
            user_id: validated_id,
        });
    }

    let mut next = cfg.clone();
    let trimmed_remark = remark.trim();
    let final_remark = if trimmed_remark.is_empty() {
        format!("Пользователь {}", next.users.len() + 1)
    } else {
        trimmed_remark.to_owned()
    };

    let secret = match raw_secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let normalized = MtProtoSecret::normalize(raw)?;
            if let Some(existing) = next.users.iter().find(|u| u.secret == normalized) {
                return Err(UserError::DuplicateSecret {
                    existing_remark: existing.remark.clone(),
                });
            }
            normalized
        }
        None => {
            let bytes = entropy
                .next_secret_bytes()
                .map_err(|reason| UserError::EntropyFailed { reason })?;
            MtProtoSecret::from_bytes(bytes)
        }
    };

    let new_user = TelegramUser {
        id: validated_id,
        remark: final_remark,
        secret: secret.clone(),
        enabled: true,
        created_at: format_rfc3339_utc(now_unix_secs),
    };
    next.users.push(new_user);
    if next.secret.is_none() {
        next.secret = Some(secret);
    }
    Ok(next)
}

/// Обновляет пользователя по `user_id` и возвращает новую копию конфигурации (`B18`).
pub fn update_user<E: EntropySource>(
    cfg: &TelegramConfig,
    user_id: &str,
    opts: &UpdateUserOptions,
    entropy: &mut E,
) -> Result<TelegramConfig, UserError> {
    let mut next = cfg.clone();
    let Some(target_idx) = next.users.iter().position(|u| u.id == user_id) else {
        return Err(UserError::NotFound {
            user_id: user_id.to_owned(),
        });
    };

    if let Some(remark) = opts.remark.as_deref().map(str::trim)
        && !remark.is_empty()
    {
        next.users[target_idx].remark = remark.to_owned();
    }
    if let Some(enabled) = opts.enabled {
        next.users[target_idx].enabled = enabled;
    }

    let replacement = if opts.regenerate_secret {
        let bytes = entropy
            .next_secret_bytes()
            .map_err(|reason| UserError::EntropyFailed { reason })?;
        Some(MtProtoSecret::from_bytes(bytes))
    } else if let Some(raw) = opts.secret.as_deref().map(str::trim)
        && !raw.is_empty()
    {
        Some(MtProtoSecret::normalize(raw)?)
    } else {
        None
    };

    if let Some(new_secret) = replacement {
        for (idx, u) in next.users.iter().enumerate() {
            if idx != target_idx && u.secret == new_secret {
                return Err(UserError::DuplicateSecret {
                    existing_remark: u.remark.clone(),
                });
            }
        }
        let old_secret = next.users[target_idx].secret.clone();
        next.users[target_idx].secret = new_secret.clone();
        if next.users[target_idx].id == "default"
            || next.secret.as_ref() == Some(&old_secret)
            || (target_idx == 0 && next.secret.is_none())
        {
            next.secret = Some(new_secret);
        }
    }

    Ok(next)
}

/// Удаляет пользователя по `user_id` (`B19`).
///
/// - Если удалён владелец корневого секрета, корневой секрет переходит к первому оставшемуся.
/// - Если удалён последний пользователь, `users` становится пустым `[]`, а `secret`,
///   `legacy_secret` и `legacy_expires_at` очищаются без автоматического пересоздания.
pub fn delete_user(cfg: &TelegramConfig, user_id: &str) -> Result<TelegramConfig, UserError> {
    let mut next = cfg.clone();
    let Some(pos) = next.users.iter().position(|u| u.id == user_id) else {
        return Err(UserError::NotFound {
            user_id: user_id.to_owned(),
        });
    };
    let removed = next.users.remove(pos);

    if next.users.is_empty() {
        next.secret = None;
        next.legacy_secret = None;
        next.legacy_expires_at = None;
    } else if next.secret.as_ref() == Some(&removed.secret) {
        next.secret = Some(next.users[0].secret.clone());
    }

    Ok(next)
}

/// Выполняет ротацию основного секрета с переносом прежнего в `legacy_secret` на 7 суток (`B20`).
///
/// При пустом списке пользователей возвращает `UserError::NotFound` без изменения конфигурации.
pub fn rotate_secret<E: EntropySource>(
    cfg: &TelegramConfig,
    now_unix_secs: i64,
    entropy: &mut E,
) -> Result<TelegramConfig, UserError> {
    if cfg.users.is_empty() {
        return Err(UserError::NotFound {
            user_id: String::new(),
        });
    }
    let bytes = entropy
        .next_secret_bytes()
        .map_err(|reason| UserError::EntropyFailed { reason })?;
    let new_secret = MtProtoSecret::from_bytes(bytes);

    let mut next = cfg.clone();
    let old_secret = next.secret.clone();

    let target_old = if let Some(target) = next
        .users
        .iter_mut()
        .find(|u| u.id == "default" || old_secret.as_ref() == Some(&u.secret))
    {
        let prev = target.secret.clone();
        target.secret = new_secret.clone();
        Some(prev)
    } else if let Some(first) = next.users.first_mut() {
        let prev = first.secret.clone();
        first.secret = new_secret.clone();
        Some(prev)
    } else {
        None
    };

    next.legacy_secret = old_secret.or(target_old);
    next.secret = Some(new_secret);
    next.legacy_expires_at = next.legacy_secret.as_ref().map(|_| {
        format_rfc3339_utc(now_unix_secs.saturating_add(DEFAULT_LEGACY_GRACE_SECS))
    });
    Ok(next)
}

/// Немедленно отзывает `legacy_secret` и очищает срок его действия (`B20`).
pub fn revoke_legacy_secret(cfg: &TelegramConfig) -> TelegramConfig {
    let mut next = cfg.clone();
    next.legacy_secret = None;
    next.legacy_expires_at = None;
    next
}

/// Очищает просроченный `legacy_secret` на текущем изменении конфигурации (`B20`, `Q4`).
///
/// Возвращает `true`, если просроченный секрет был очищен.
pub fn reconcile_expired_legacy(cfg: &mut TelegramConfig, now_unix_secs: i64) -> bool {
    if is_legacy_expired(cfg.legacy_expires_at.as_deref(), now_unix_secs) {
        cfg.legacy_secret = None;
        cfg.legacy_expires_at = None;
        return true;
    }
    false
}

/// Проверяет, истёк ли срок действия `legacy_expires_at` (RFC3339 UTC) относительно `now_unix_secs`.
pub fn is_legacy_expired(legacy_expires_at: Option<&str>, now_unix_secs: i64) -> bool {
    let Some(raw) = legacy_expires_at.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    parse_rfc3339_utc(raw).is_some_and(|exp| now_unix_secs > exp)
}

/// Форматирует Unix-время (секунды, UTC) в строку RFC3339 `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_rfc3339_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Разбирает строку RFC3339 в UTC (`YYYY-MM-DDTHH:MM:SSZ` или со смещением `±HH:MM`) в Unix-секунды.
pub fn parse_rfc3339_utc(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 || !s.is_ascii() {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = i64::from(parse_ascii_u32(&s[0..4])?);
    let month = parse_ascii_u32(&s[5..7])?;
    let day = parse_ascii_u32(&s[8..10])?;
    let hour = i64::from(parse_ascii_u32(&s[11..13])?);
    let minute = i64::from(parse_ascii_u32(&s[14..16])?);
    let second = i64::from(parse_ascii_u32(&s[17..19])?);

    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if frac_len == 0 {
            return None;
        }
        rest = &after_dot[frac_len..];
    }

    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign = if rest.starts_with('+') { 1 } else { -1 };
        if rest.as_bytes()[3] != b':' {
            return None;
        }
        let oh = i64::from(parse_ascii_u32(&rest[1..3])?);
        let om = i64::from(parse_ascii_u32(&rest[4..6])?);
        if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
            return None;
        }
        sign * (oh * 3_600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second - offset_secs)
}

fn parse_ascii_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Алгоритм Говарда Хиннанта: количество дней от 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Обратное преобразование: календарная дата UTC по числу дней от 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + i64::from(m <= 2);
    (year, m, d)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}
