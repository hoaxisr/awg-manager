//! Обновление ядра (package.md B26–B35): где лежит новая версия, есть ли она, через какой туннель её качать (Q6) и
//! как она себя ставит.

pub mod apply;
mod check;
mod components;
mod feed;
mod index;
mod install;
mod outcome;
mod package;
mod ready;
mod via;

pub use check::{Updates, View, spawn};
pub use components::Listing;
pub use feed::Channel;
pub use via::Via;

#[cfg(test)]
pub(crate) use check::tests as rig;
#[cfg(test)]
pub(crate) use ready::watch;
#[cfg(test)]
pub(crate) use via::tests as via_kit;
