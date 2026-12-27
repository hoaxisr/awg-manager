//! Фоновое снятие регистраций Cloudflare.

use std::collections::BTreeSet;

use awgm_proto::log;
use tokio::sync::mpsc;

use crate::api::{Route, St};
use crate::warp;

/// Снятие регистраций у Cloudflare: по сигналу проходит весь `pending_retire` с диска. Работает
/// после `POST /ready`, вне `op_lock` и вне цикла событий; сигнал несёт маршрут запроса, без него
/// берётся `config.warpApiRoute`.
///
/// Регистрация, чьим ключом пользуется живой туннель ядра — свой или чужой, — остаётся в
/// `pending_retire`: её снятие оборвало бы этот туннель. Проход идёт долго, поэтому туннели
/// читаются перед каждым `DELETE`. Туннель удалят — разбудит `tunnel.deleted`.
pub(crate) async fn run_retire_worker(st: St, mut wake: mpsc::UnboundedReceiver<Route>) {
    while let Some(mut route) = wake.recv().await {
        // Накопившиеся сигналы — один проход: он всё равно идёт по всему `pending_retire`, и пачка
        // `tunnel.deleted` не умножает `DELETE`. Маршрут — последний указанный.
        while let Ok(more) = wake.try_recv() {
            route = more.or(route);
        }
        let mut holders = BTreeSet::new();
        let ids: Vec<String> = st.data().pending_retire.iter().map(|a| a.id.clone()).collect();
        for id in ids {
            if st.fetch.is_stopped() {
                break;
            }
            let data = st.data();
            let snapshot = match st.snapshot(&data).await {
                Ok(s) => s,
                Err(e) => {
                    log::warn(format_args!(
                        "регистрации WARP не сняты, остаются в pendingRetire: {e}"
                    ));
                    break;
                }
            };
            // Запись — свежая: за проход её могли вернуть импортом и сменить ей ключ.
            let Some(acct) = st.data().pending_retire.into_iter().find(|a| a.id == id) else {
                continue;
            };
            let owners = warp::key_owners_in_list(
                snapshot.tunnels(),
                &data.tunnel_accounts,
                &acct.public_key,
            );
            if owners.is_empty() && !st.scanner.is_key_protected(&acct.public_key) {
                if st.retire_pending_account(&acct, route.clone()).await {
                    st.publish("account_retired").await;
                }
            } else if !owners.is_empty() {
                holders.extend(owners.into_iter().map(|t| t.name));
            }
        }
        if !holders.is_empty() {
            let names: Vec<String> = holders.into_iter().collect();
            log::info(format_args!(
                "регистрации WARP не сняты: их ключами пользуются туннели: {}",
                names.join(", ")
            ));
        }
    }
}
