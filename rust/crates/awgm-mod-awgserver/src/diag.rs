//! Раздел отчёта диагностики (B37): по серверу — то, что модуль помнит. Роутер и клиентов не читает, ничего не
//! меняет. Ключей, масок обфускации, имён и адресов клиентов и сетей за ними в нём нет.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};

use awgm_proto::clock::unix_now;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::IfaceOut;
use axum::extract::State;
use axum::response::Json;
use serde_json::{Value, json};

use crate::data::{Data, Server};
use crate::observe::{Listed, listed, status};
use crate::ops::St;
use crate::subnet::server_net;

#[derive(Default)]
pub struct Memo {
    /// Последний отказ шага по серверу: шаг и текст без секретов.
    refusals: Mutex<BTreeMap<OwnId, (String, String)>>,
    /// Как в последний раз определился незаданный адрес для клиентов; он один на роутер.
    host: Mutex<Option<&'static str>>,
}

impl Memo {
    fn refusals(&self) -> MutexGuard<'_, BTreeMap<OwnId, (String, String)>> {
        // Под замками только вставка и чтение: отравить их нечем.
        self.refusals.lock().expect("отказы целы")
    }

    fn host(&self) -> MutexGuard<'_, Option<&'static str>> {
        self.host.lock().expect("способ цел")
    }
}

impl St {
    /// Запомнить отказ шага роутера; `record` — это наш файл, а не NDMS.
    pub fn note(&self, server: &OwnId, fail: &Fail) {
        let Some(step) = fail.1.details.as_ref().and_then(|d| d["step"].as_str()).filter(|s| *s != "record") else { return };
        let Ok(record) = self.store.get().server(server).cloned() else { return };
        let text = redact(&fail.1.message, &record);
        self.memo.refusals().insert(server.clone(), (step.to_owned(), text));
    }

    /// [`crate::endpoint::find`]; чем нашёлся незаданный адрес, помнит диагностика.
    pub async fn endpoint(&self, stored: Option<&str>, ifaces: &[IfaceOut]) -> Result<String, Fail> {
        let found = crate::endpoint::find(&self.core, stored, ifaces).await;
        if stored.is_none() {
            *self.memo.host() = Some(match &found {
                Ok(host) if host.parse::<IpAddr>().is_ok() => "wan",
                Ok(_) => "keendns",
                Err(_) => "unknown",
            });
        }
        found
    }
}

/// NDMS в отказе цитирует команду. Уходят: всё из записи, что секретно или о клиенте; всё в кавычках; слова с
/// цифрами (адреса, сети, значения ASC) и длинные, как ключ.
fn redact(text: &str, s: &Server) -> String {
    let peers = s.peers.iter().flat_map(|p| [Some(p.name.as_str()), p.private_key.as_deref(), p.preshared_key.as_deref(), Some(p.public_key.as_str())]);
    let own = [s.private_key.as_str(), &s.public_key, &s.asc.header_protection_key, s.endpoint_host.as_deref().unwrap_or_default()];
    let known = peers.flatten().chain(own).filter(|k| !k.is_empty());
    let text = known.fold(text.to_owned(), |text, secret| text.replace(secret, "…"));
    let unquoted: Vec<_> = text.split('"').enumerate().map(|(i, part)| if i % 2 == 1 { "…" } else { part }).collect();
    let secret = |word: &str| word.contains(|c: char| c.is_ascii_digit()) || word.len() >= 20 && word.is_ascii();
    let words: Vec<_> = unquoted.join("\"").split_whitespace().map(|w| if secret(w) { "…" } else { w }.to_owned()).collect();
    words.join(" ")
}

pub async fn get(State(st): State<St>) -> Json<Value> {
    // Из памяти ядра: свежего чтения роутера раздел не просит.
    let list = if st.store.get().servers.is_empty() { Ok(Vec::new()) } else { listed(&st.core, false).await };
    let data = st.store.get();
    let now = unix_now();
    let servers: Vec<_> = data.servers.iter().map(|s| section(&st, &data, &list, s, now)).collect();
    Json(json!({ "servers": servers }))
}

fn section(st: &St, data: &Data, list: &Listed, s: &Server, now: u64) -> Value {
    let owned = data.owned.get(&s.id);
    let last = st.live.last(&s.id);
    let online = last.as_ref().map(|l| s.peers.iter().filter(|p| l.get(&p.id).is_some_and(|(on, _)| *on)).count());
    let ages: BTreeMap<_, _> = last.iter().flatten().filter_map(|(id, (_, at))| Some((id, now.saturating_sub((*at)?)))).collect();
    let endpoint = match s.endpoint_host {
        Some(_) => "set",
        None => st.memo.host().unwrap_or("unknown"),
    };
    let refusal = st.memo.refusals().get(&s.id).map(|(step, text)| json!({"step": step, "text": text}));
    json!({
        "id": s.id,
        "link": owned.map(|o| &o.link),
        "mode": s.mode,
        "port": s.port,
        "subnet": server_net(s.address, s.prefix).to_string(),
        "mtu": s.mtu,
        "nat": s.nat,
        "exits": owned.map(|o| &o.static_nat),
        "lanSegments": s.lan_segments,
        "clientsAccess": s.clients_access,
        "policy": s.policy,
        "state": status(list, data, &s.id, st.is_mismatched(&s.id)).state,
        "endpoint": endpoint,
        "lastRefusal": refusal,
        "peers": {
            "total": s.peers.len(),
            "enabled": s.peers.iter().filter(|p| p.enabled).count(),
            "withoutSecret": s.peers.iter().filter(|p| p.private_key.is_none()).count(),
            "online": online,
        },
        "remoteSubnets": s.peers.iter().map(|p| p.remote_subnets.len()).sum::<usize>(),
        "handshakeAge": ages,
    })
}

#[cfg(test)]
mod tests;
