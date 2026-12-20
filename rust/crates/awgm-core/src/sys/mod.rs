//! Система роутера: внешние команды, устройства ядра, модуль amneziawg, пиры по netlink.
#![cfg_attr(not(test), expect(dead_code, reason = "P3: подключается в задаче 16"))]

pub mod exec;
pub mod kmod;
pub mod netdev;
pub mod wgnl;
