//! The router's DNS address led to the module (B92, B94-B96, B98): the rules as
//! data, their life beside the sockets they lead to, and the script that sets
//! them again.

mod apply;
mod netfilter;
pub mod plan;
mod script;

pub use apply::{Redirect, Trouble};
pub use netfilter::Netfilter;

#[cfg(test)]
pub(crate) mod stand_in;
#[cfg(test)]
mod tests;
