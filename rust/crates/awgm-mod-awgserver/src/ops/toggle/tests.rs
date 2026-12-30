//! Включение и выключение через ручки модуля.

use serde_json::json;

use crate::api::SERVERS_PATH;
use crate::fixtures::{ours, owned, server};
use crate::module::run;
use crate::testrig::Keenetic;

const START: &str = "/api/m/awgserver/servers/s-0a1b2c3d/start";
const STOP: &str = "/api/m/awgserver/servers/s-0a1b2c3d/stop";

// B25, B2: одна команда, состояние — с роутера, файл не тронут; интерфейса нет — отказ без команд.
// Мутации: `on` перепутан; `prove` заменён именем из записи; нет подсказки панели; список не свежий: красный.
#[tokio::test]
async fn toggle_b25_start_and_stop() {
    let h = Keenetic::new("toggle", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    let h = h.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let m = h.rig.started(run).await;
    let before = awgm_devkit::rig::mtime(&h.rig.data());
    assert_eq!(h.rig.call("POST", START, "").await.0, 204);
    assert!(h.lists_are_fresh());
    for (path, state) in [(STOP, "stopped"), (START, "running")] {
        assert_eq!(h.rig.call("POST", path, "").await.0, 204);
        assert_eq!(h.rig.call("GET", SERVERS_PATH, "").await.1[0]["state"], state);
    }
    let sent = [true, false, true].map(|on| format!(r#"POST /ndms/write [{{"interface":{{"Wireguard2":{{"up":{on}}}}}}}]"#));
    assert_eq!(h.writes(), sent);
    let reasons: Vec<_> = h.rig.events().iter().map(|e| e["reason"].clone()).collect();
    assert_eq!(reasons, ["started", "stopped", "started"]);

    h.stand().ifaces.clear();
    let (status, answer) = h.rig.call("POST", START, "").await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.not_on_router")));
    assert_eq!(h.rig.call("POST", "/api/m/awgserver/servers/s-00000009/stop", "").await.0, 404);
    assert_eq!(h.writes(), sent);
    assert_eq!(awgm_devkit::rig::mtime(&h.rig.data()), before);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
