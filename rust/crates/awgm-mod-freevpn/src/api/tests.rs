//! Обвязка тестов `api` и проверки смены сервера, поиска и снятия регистраций.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use awgm_devkit::{TmpDir, executable, within};
use awgm_proto::core::Core;
use awgm_proto::testkit::FakeCore;
use axum::body::Bytes;
use axum::extract::State;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{NAME, St, account_register, apply_post, spawn_op, state_get};
use crate::autoswap::{AutoRun, Search};
use crate::data::{DATA_SCHEMA_VERSION, ModuleData};
use crate::error::FreeVpnError;
use crate::fetch::FetchClient;
use crate::scanner_exec::ScannerRuntime;
use crate::test_account::sample_acct;
use awgm_devkit::fetch::{FakeReply, FetchServer};
use crate::warp::{WARP_PEER_PUBLIC_KEY, WarpAccount};

mod abort;

pub(crate) async fn test_state(name: &str) -> (TmpDir, FakeCore, St) {
    test_state_with_fetch(name, FetchClient::new(None, None)).await
}

async fn test_state_with_fetch(name: &str, fetch: FetchClient) -> (TmpDir, FakeCore, St) {
    let dir = TmpDir::new(name);
    let fake = FakeCore::start(&dir.join("c.sock")).await;
    let core = Core::new(dir.join("c.sock"), NAME.parse().unwrap());
    let store = awgm_store::load::<ModuleData>(
        dir.join("freevpn.json"),
        DATA_SCHEMA_VERSION,
        |_| {},
    )
    .unwrap();
    let st = St::new(store, core, Arc::new(AtomicBool::new(true)), fetch);
    (dir, fake, st)
}

pub(super) const OWN_ID: &str = "t-oneaaa";

/// То же со своим туннелем WARP; запись туннеля ядро принимает.
pub(super) async fn state_with_own_tunnel(name: &str) -> (TmpDir, FakeCore, St) {
    let (dir, fake, st) = test_state(name).await;
    let mut t: Value =
        serde_json::from_str(include_str!("../../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = json!(OWN_ID);
    t["createdBy"] = json!(NAME);
    t["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    t["peer"]["endpoint"] = json!("162.159.192.1:2408");
    fake.rule("GET", "/tunnels", 200, json!([t]));
    fake.rule("PUT", "/tunnels/", 204, Value::Null);
    st.update(|d| {
        d.mark_owned(OWN_ID.to_owned());
        Ok(())
    })
    .await
    .unwrap();
    (dir, fake, st)
}

/// Клиент перед фейковым `awgm-fetch`.
struct UnitFetch {
    client: FetchClient,
    server: FetchServer,
    _dir: TmpDir,
}

impl UnitFetch {
    fn new(name: &str, responder: impl Fn(&Value) -> (u16, String) + Send + 'static) -> Self {
        let dir = TmpDir::new(name);
        let server = FetchServer::start(&dir, move |req| {
            let (status, body) = responder(req);
            FakeReply::ok(status, body)
        });
        let client = FetchClient::new(Some(server.script.clone()), None);
        Self { client, server, _dir: dir }
    }

    fn calls(&self) -> Vec<Value> {
        self.server.calls()
    }
}

fn unit_reg_ok(id: &str, token: &str) -> String {
    json!({
        "id": id,
        "token": token,
        "warp_enabled": true,
        "account": {"account_type": "free", "warp_plus": false, "license": ""},
        "config": {
            "client_id": "AQID",
            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
            "interface": {"addresses": {"v4": "172.16.0.2"}}
        }
    })
    .to_string()
}

pub(crate) fn sample_account(id: &str) -> WarpAccount {
    sample_acct(id, "tok-unit", [51; 32])
}

/// Что с этого места видно в каждой записи файла данных.
pub(super) fn written<T: Send + 'static>(
    st: &St,
    view: impl Fn(&ModuleData) -> T + Send + 'static,
) -> Arc<Mutex<Vec<T>>> {
    let mut snaps = st.store.subscribe();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_in = seen.clone();
    tokio::spawn(async move {
        while snaps.changed().await.is_ok() {
            let now = view(&snaps.borrow_and_update());
            seen_in.lock().unwrap().push(now);
        }
    });
    seen
}

// B69: история и место — одной записью файла. Мутация: `set_place` отдельным `update` → красный.
#[tokio::test]
async fn swap_and_place_in_one_write() {
    let (_dir, _fake, st) = state_with_own_tunnel("fv-api-one-write").await;
    let seen = written(&st, |d| (d.places.len(), d.swaps.len()));
    let body = json!({"action": "swap", "targetId": OWN_ID, "colo": "HEL",
                      "endpoint": "162.159.192.2:2408"});
    let _ = apply_post(State(st), Ok(Bytes::from(body.to_string()))).await.ok().unwrap();
    tokio::task::yield_now().await;
    assert_eq!(*seen.lock().unwrap(), [(1, 1)]);
}

// B67: автоподмена отменена, а поиск ещё не начат: следующий туннель из очереди не должен занять его
// раньше пользователя. Мутация: метку не проверять → красный.
#[tokio::test]
async fn auto_waits_while_the_user_takes_the_search() {
    let (dir, _fake, mut st) = test_state("fv-user-turn").await;
    let bin = dir.join("bin/awgm-warpscout");
    // Аккаунтов нет — до запуска дело не дойдёт.
    executable(&bin, "");
    st.scanner = ScannerRuntime::new(dir.join("."));
    let start = || {
        let run =
            AutoRun { search: Search::Fast, tried: Vec::new(), cause: None, moved_to: None, slow: None, proton: false };
        st.scanner.start_auto_swap(st.clone(), "t-swpaaa", run, 1)
    };
    let turn = st.scanner.yield_auto().await;
    assert!(matches!(start().await, Err(FreeVpnError::ScannerBusy(_))));
    drop(turn);
    assert!(start().await.is_ok());
    st.scanner.shutdown().await;
}

// `retire_pending_account` вне `op_lock` не отправляет `DELETE`, если аккаунт снова стал
// основным или отсутствует в `pending_retire`.
#[tokio::test]
async fn retire_pending_account_skips_active_and_missing_pending() {
    let uf = UnitFetch::new("fv-api-retire-guard", |req| {
        panic!("DELETE не должен вызываться для активного или снятого из очереди аккаунта: {req}")
    });
    let (_dir, _fake, st) = test_state_with_fetch("fv-api-retire-guard-st", uf.client.clone()).await;

    let active = sample_account("active-1");
    let missing = sample_account("not-in-pending");
    let active_in = active.clone();
    st.update(move |d| {
        d.account = Some(active_in);
        Ok(())
    })
    .await
    .unwrap();

    assert!(!st.retire_pending_account(&active, None).await);
    assert!(!st.retire_pending_account(&missing, None).await);
    assert!(uf.calls().is_empty());
}
