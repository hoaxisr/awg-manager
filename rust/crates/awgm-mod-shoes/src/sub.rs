//! A subscription's answer: the links in its body and the traffic in its
//! header. Pure: fetching is not here.

mod body;
mod usage;

pub use body::{Body, BodyError, parse_body};
pub use usage::{Usage, parse_usage};

#[cfg(test)]
mod tests;
