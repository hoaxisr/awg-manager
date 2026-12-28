//! A subscription's answer: the servers in its body and the traffic in its
//! header. Pure: fetching is not here.

mod body;
mod clash;
mod usage;
mod yaml;

pub use body::{Body, BodyError, Entry, Item, parse_body};
pub use usage::{Usage, parse_usage};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_clash;
