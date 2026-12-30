//! The DNS proxy in front of shoes (B92-B98): [`serve::Proxy`] takes the queries,
//! [`ask`] puts them to shoes, [`wire`] reads them.

pub mod ask;
mod limit;
pub mod serve;
pub mod wire;
