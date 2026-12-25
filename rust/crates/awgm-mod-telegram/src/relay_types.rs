//! Общие типы веб-прокси: класс ошибок и профиль с секретной capability.

use std::fmt;

use crate::config::{CarrierMode, ProfileLimits};

/// Класс ошибки операций веб-прокси.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Не прошла проверка подлинности токена или профиля.
    Authentication,
    /// Нарушен формат кадра, запроса или профиля.
    Protocol,
    /// Сессия или соединение закрыты.
    Closed,
    /// Достигнут ресурсный предел.
    Limit,
    /// Параллельная операция для того же потока уже выполняется.
    Concurrent,
    /// Временное давление очередей.
    Backpressure,
    /// Ошибка ввода-вывода или генератора случайных чисел.
    Io,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Authentication => "authentication failed",
            Self::Protocol => "protocol error",
            Self::Closed => "session closed",
            Self::Limit => "resource limit reached",
            Self::Concurrent => "concurrent request",
            Self::Backpressure => "temporary backpressure",
            Self::Io => "i/o error",
        })
    }
}

impl std::error::Error for Fault {}

/// Профиль веб-прокси с производной capability.
///
/// `capability` является секретом; реализация `Debug` его скрывает.
#[derive(Clone, PartialEq, Eq)]
pub struct Profile {
    /// Имя профиля.
    pub name: String,
    /// Loopback-адрес MTProto-бэкенда.
    pub backend: String,
    /// Способ передачи данных.
    pub carrier_mode: CarrierMode,
    /// Ключ доступа, производный от секрета профиля, хоста и `base_path`.
    pub capability: [u8; 32],
    /// Разрешённые лимиты профиля.
    pub limits: ProfileLimits,
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile")
            .field("name", &self.name)
            .field("backend", &self.backend)
            .field("carrier_mode", &self.carrier_mode)
            .field("capability", &"[REDACTED]")
            .field("limits", &self.limits)
            .finish()
    }
}
