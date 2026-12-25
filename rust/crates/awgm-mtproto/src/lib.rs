//! Внешний исполнитель MTProto (`bin/awgm-mtproto`) для модуля `telegram` AWG Manager 3.0.
//!
//! Реализует прямой Fake-TLS и локальный сырой `obfuscated2` поверх `MODULES.md §3, §4, §8`:
//! - конфигурация передаётся файлом `0600` (`--config <путь>`), секреты не попадают в argv и логи;
//! - готовность сообщается одним байтом `'1'` (`0x31`) в `--ready-fd <fd>` после привязки
//!   всех слушателей и сокета статистики (`mtproto-stats.sock`);
//! - остановка по `SIGTERM` закрывает слушатели и активные клиентские сессии за ≤ 2 с.

pub mod aes_ctr;
pub mod config;
pub mod dial;
pub mod egress;
pub mod guard;
pub mod protocol;
pub mod ready;
pub mod runtime;
pub mod stats;
pub mod util;

/// Версия пакета исполнителя для `--version`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
