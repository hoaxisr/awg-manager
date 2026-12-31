//! Обновление ядра (package.md B26–B28): где лежит новая версия, есть ли она и через какой туннель её качать (Q6).

pub mod apply;
mod check;
mod feed;
mod index;
mod outcome;
mod ready;
mod via;

pub use check::{Updates, View, spawn};
pub use feed::Channel;
pub use via::Via;

#[cfg(test)]
pub(crate) use check::tests as rig;
#[cfg(test)]
pub(crate) use ready::watch;
#[cfg(test)]
pub(crate) use via::tests as via_kit;
