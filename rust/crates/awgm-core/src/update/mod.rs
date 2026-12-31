//! Обновление ядра (package.md B26–B28): где лежит новая версия и есть ли она.

mod check;
mod feed;
mod index;

pub use check::{Updates, View, spawn};
pub use feed::Channel;

#[cfg(test)]
pub(crate) use check::tests as rig;
