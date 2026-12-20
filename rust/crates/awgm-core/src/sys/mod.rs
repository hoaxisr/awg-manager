//! Система роутера: внешние команды, устройства ядра, модуль amneziawg.
#![cfg_attr(not(test), expect(dead_code, reason = "P3: подключается в задаче 16"))]

pub mod exec;
pub mod kmod;
pub mod netdev;
