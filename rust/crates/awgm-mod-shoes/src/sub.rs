//! A subscription: its download and when it is due, the servers in its body
//! and the traffic in its header.

mod body;
mod clash;
mod fetch;
mod filter;
mod schedule;
mod usage;
mod yaml;

pub use body::{Body, BodyError, Entry, Item, parse_body};
pub(crate) use fetch::{Fetched, fetch};
pub use filter::{Rule, Selection, State, countries, select};
pub(crate) use schedule::{Attempt, Clock, Key, Outcome, due, run};
pub use usage::{Usage, parse_usage};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_clash;
#[cfg(test)]
mod tests_fetch;
#[cfg(test)]
mod tests_filter;
#[cfg(test)]
mod tests_schedule;
