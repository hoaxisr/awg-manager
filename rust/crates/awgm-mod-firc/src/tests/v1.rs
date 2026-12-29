//! Прокси `/v1/*` за API модуля: пакет, владелец, зритель панели и остановка (B15, B16, B18, B20).

use super::*;
use crate::testutil::accept_stream;
use awgm_mod_firc::proxy::SOCKET_PATH;
use awgm_proto::testkit::FakeCore;
use std::io::ErrorKind;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;

const GROUPS: &str = "/api/m/firc/v1/groups";
const SYNC: &str = "/api/m/firc/v1/groups/g/sync/events";

impl H {
    pub(super) fn fircd_sock(&self) -> PathBuf {
        let sock = self.root.join(SOCKET_PATH);
        fs::create_dir_all(sock.parent().unwrap()).unwrap();
        sock
    }

    /// FIRC принадлежит модулю и включён.
    pub(super) fn owned_by_awgm(&self) {
        ready_root(&self.root);
        write_owner(&self.rig.data(), "awgm");
        install_default_scripts(self);
        exclusive_rules(&self.rig.fake, Arc::new(std::sync::Mutex::new(Some("firc".to_owned()))), None);
    }

    /// События о данных, как их получило ядро.
    pub(super) fn data_events(&self) -> Vec<Value> {
        self.rig.events().into_iter().filter(|e| e["resource"] == RESOURCE_DATA).collect()
    }

    /// Каждый запрос — 409 с `code`; к сокету `fircd` не подключались, события нет.
    async fn refused(&self, code: &str, calls: &[(&str, &str)]) {
        let sock = self.fircd_sock();
        let fircd = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        fircd.set_nonblocking(true).unwrap();
        for (method, path) in calls {
            // Дошедший до сокета запрос ответа не получит: его никто не примет.
            let (st, v) = awgm_devkit::within(path, self.rig.call(method, path, "{}")).await;
            assert_eq!((st, v["code"].as_str()), (409, Some(code)), "{method} {path}: {v}");
            let touched = fircd.accept().map(drop).map_err(|e| e.kind());
            assert_eq!(touched, Err(ErrorKind::WouldBlock), "{method} {path} дошёл до сокета");
        }
        assert_eq!(self.data_events(), Vec::<Value>::new());
        fs::remove_file(sock).unwrap();
    }
}

// B4, B16. Мутация: без проверки пакета → красный.
#[tokio::test]
async fn v1_is_closed_until_package_is_ready() {
    let h = H::new("v1pkg").await;
    write_owner(&h.rig.data(), "awgm");
    let m = h.started().await;
    let calls = [("GET", GROUPS), ("PUT", GROUPS)];
    h.refused("firc.not_ready", &calls).await;
    write_control(&h.root, "0.9.2-1");
    h.refused("firc.not_ready", &calls).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B16, B32. Мутации: пускать `POST`; не пускать `HEAD` → красный.
#[tokio::test]
async fn v1_is_read_only_for_user_owner() {
    let h = H::new("v1user").await;
    ready_root(&h.root);
    let m = h.started().await;
    let writes = [
        ("PUT", GROUPS),
        ("PATCH", GROUPS),
        ("POST", "/api/m/firc/v1/tunnels/preview"),
        ("DELETE", "/api/m/firc/v1/strategy-check"),
    ];
    h.refused("firc.owner_user", &writes).await;

    let fircd = FakeCore::start(&h.fircd_sock()).await;
    fircd.rule("GET", "/api/v1/groups", 200, json!([{"id": "g"}]));
    fircd.rule("HEAD", "/api/v1/groups", 200, json!([]));
    assert_eq!(h.rig.call("GET", GROUPS, "").await, (200, json!([{"id": "g"}])));
    assert_eq!(h.rig.call("HEAD", GROUPS, "").await, (200, Value::Null));
    assert_eq!(m.stop().await, exit::OK);
}

// B15, B18, B32. Мутации: чужим считать любого владельца; маршрут без `PATCH`; нет события → красный.
#[tokio::test]
async fn v1_writes_for_awgm_owner_and_invalidates_data() {
    let h = H::new("v1awgm").await;
    h.owned_by_awgm();
    let fircd = FakeCore::start(&h.fircd_sock()).await;
    let m = h.started().await;
    for (n, method) in ["PUT", "PATCH", "POST", "DELETE"].into_iter().enumerate() {
        fircd.rule(method, "/api/v1/groups/g", 200, json!({"ok": method}));
        let got = h.rig.call(method, "/api/m/firc/v1/groups/g?save=true", r#"{"name":"n"}"#).await;
        assert_eq!(got, (200, json!({"ok": method})));
        let seen = fircd.requests().pop().unwrap();
        assert_eq!((seen.method.as_str(), seen.path.as_str(), seen.body), (method, "/api/v1/groups/g", json!({"name": "n"})));
        assert_eq!(h.data_events().len(), n + 1, "{method}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

/// Панель открыта и держит поток синхронизации: ответ панели кончится вместе с ним, второе — сторона `fircd`.
async fn open_stream(h: &H) -> (JoinHandle<(u16, Value)>, UnixStream) {
    let fircd = tokio::net::UnixListener::bind(h.fircd_sock()).unwrap();
    h.rig.fake.emit(CoreEvent::Viewers { present: true });
    let sock = h.rig.sock();
    // Когда событие дошло до модуля, снаружи не видно: до того поток — 503.
    let panel = tokio::spawn(async move {
        loop {
            let got = awgm_devkit::rig::call(&sock, "GET", SYNC, "").await;
            if got.0 != 503 {
                return got;
            }
        }
    });
    (panel, accept_stream(&fircd, "/api/v1/groups/g/sync/events").await)
}

async fn stream_closed((panel, fircd): (JoinHandle<(u16, Value)>, UnixStream)) {
    assert_eq!(awgm_devkit::within("конец потока у панели", panel).await.unwrap(), (200, Value::Null));
    closed(fircd).await;
}

/// Модуль закрыл поток.
pub(super) async fn closed(mut fircd: UnixStream) {
    assert_eq!(awgm_devkit::within("конец потока у fircd", fircd.read(&mut [0])).await.unwrap(), 0);
}

// B20. Мутация: `viewers` не доходит до прокси → 503 без конца, `false` не передан → поток не кончается; красный.
#[tokio::test]
async fn v1_stream_ends_with_the_last_viewer() {
    let h = H::new("v1view").await;
    ready_root(&h.root);
    let m = h.started().await;
    let stream = open_stream(&h).await;
    h.rig.fake.emit(CoreEvent::Viewers { present: false });
    stream_closed(stream).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B20, MODULES.md §4. Мутация: не снимать зрителя при остановке → модуль не выходит, красный.
#[tokio::test]
async fn v1_open_stream_does_not_hold_shutdown() {
    let h = H::new("v1stop").await;
    ready_root(&h.root);
    let m = h.started().await;
    let stream = open_stream(&h).await;
    assert_eq!(m.stop().await, exit::OK);
    stream_closed(stream).await;
}
