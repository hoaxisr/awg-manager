//! Система роутера: внешние команды, устройства ядра, модуль amneziawg, пиры по netlink, правка nginx прошивки, замеры ЦП и памяти.

pub mod exec;
pub mod kmod;
pub mod listen;
pub mod netdev;
pub mod nginx;
pub mod procfs;
pub mod stats;
pub mod wgnl;
