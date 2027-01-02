//! What a module that finds sites for the rules has to know of shoes (B107).

use std::net::SocketAddrV4;

use axum::extract::State;
use axum::response::Json;
use serde::Serialize;

use crate::api::St;
use crate::manager::lock;

pub const ENTRY: &str = "shoes.entry";

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// shoes works and routes; without it there is nothing else.
    pub serving: bool,
    /// An answer of `dns` in these: a rule has the domain already.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fake_ips: Vec<String>,
    /// Where the router itself asks the DNS of shoes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns: Option<SocketAddrV4>,
    /// Where the rule by the autolist leads; none when it leads direct or blocks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit: Option<Exit>,
    /// A SOCKS5 entry on 127.0.0.1 that leads there and nowhere else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Exit {
    pub title: String,
}

pub async fn get(State(st): State<St>) -> Json<Entry> {
    Json(lock(&st.shared).entry.clone())
}
