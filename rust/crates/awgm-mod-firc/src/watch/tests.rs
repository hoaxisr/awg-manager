//! Поток уведомлений у самого ядра и `fircd`: что уходит в события и кто кого ждёт.

use super::*;
use awgm_devkit::{TmpDir, within};
use awgm_proto::testkit::FakeCore;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;

use crate::testutil::{CHANGES, accept_stream};

/// Зритель есть, поток открыт; второе — сторона `fircd`.
async fn watching(d: &TmpDir) -> (JoinHandle<Infallible>, UnixStream) {
    let fircd = UnixListener::bind(d.join("firc.sock")).unwrap();
    let proxy = Arc::new(Proxy::new(d.join("firc.sock")));
    proxy.set_viewers(true);
    let core = Core::new(d.join("core.sock"), "firc".parse().unwrap());
    let task = tokio::spawn(Watch::new(proxy, Arc::default(), core).run());
    (task, accept_stream(&fircd, CHANGES).await)
}

// B42, B17. Мутации: имя события с лишним полем; незнакомая часть не пропущена; комментарий — событие;
// первое событие не «всё» или «всё» — каждое → красный.
#[tokio::test]
async fn b42_event_carries_a_known_part_name_only() {
    let d = TmpDir::new("watch-parts");
    let core = FakeCore::start(&d.join("core.sock")).await;
    let (tx, mut published) = tokio::sync::mpsc::unbounded_channel();
    core.on("POST", "/events", move |r| tx.send(r.body.clone()).unwrap());
    let (_task, mut fircd) = watching(&d).await;
    let mut next = async || within("событие", published.recv()).await.unwrap();
    let event = |reason: &str| json!({"resource": "firc.data", "reason": reason});

    fircd.write_all(b"data: {\"changed\":[]}\n\n").await.unwrap();
    assert_eq!(next().await, event("all"));
    fircd.write_all(b": ping\n\ndata: {\"changed\":[\"sec").await.unwrap();
    fircd.write_all(b"ret\",\"tunnels\"],\"id\":\"secret\"}\n\n").await.unwrap();
    assert_eq!(next().await, event("tunnels"));
    // Следующее же событие: между ними ничего не было.
    fircd.write_all(b"data: {\"changed\":[\"settings\",\"groups\"]}\n\n").await.unwrap();
    assert_eq!([next().await, next().await], [event("groups"), event("settings")]);
}

// B42. Ядро приняло соединение и молчит. Мутация: ждать публикации в чтении → запись `fircd` стоит, красный.
#[tokio::test]
async fn b42_reading_does_not_wait_for_the_core() {
    let d = TmpDir::new("watch-stall");
    let _silent = UnixListener::bind(d.join("core.sock")).unwrap();
    let (_task, mut fircd) = watching(&d).await;
    let event = b"data: {\"changed\":[\"journal\",\"tunnels\"]}\n\n";
    let sent = async {
        // Мегабайты: буферы сокета столько не вместят.
        for _ in 0..100 {
            fircd.write_all(&event.repeat(1000)).await.unwrap();
        }
    };
    within("fircd отдаёт события", sent).await;
}

// Названия частей — те же, что знает панель. Мутация: переименовать часть с любой стороны → красный.
#[test]
fn b42_parts_match_the_panel() {
    let ts = include_str!("../../../../../frontend/src/lib/modules/firc/resources.ts");
    let (_, list) = ts.split_once("export const FIRC_PARTS = [").unwrap();
    let (list, _) = list.split_once("] as const;").unwrap();
    let panel: Vec<Value> = list.split(',').map(|part| json!(part.trim().trim_matches('\''))).collect();
    assert_eq!(json!(panel), json!(PARTS));
}
