//! Поток уведомлений `fircd` у запущенного модуля: когда он открыт и что его закрывает (B42).

use super::v1::closed;
use super::*;
use crate::testutil::{CHANGES, accept, accept_stream, wait_until};
use std::io::ErrorKind;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};

const GROUP: &str = "/api/m/firc/v1/groups/g";

impl H {
    fn fircd(&self) -> UnixListener {
        UnixListener::bind(self.fircd_sock()).unwrap()
    }

    fn viewers(&self, present: bool) {
        self.rig.fake.emit(CoreEvent::Viewers { present });
    }

    fn reasons(&self) -> Vec<String> {
        self.data_events().iter().map(|e| e["reason"].as_str().unwrap().to_owned()).collect()
    }

    /// Поток открыт, первое событие `fircd` прочитано: непрочитанный остаток при закрытии дал бы сброс
    /// вместо конца.
    async fn opened(&self, fircd: &UnixListener) -> UnixStream {
        let before = self.reasons().len();
        let mut stream = accept_stream(fircd, CHANGES).await;
        stream.write_all(b"data: {\"changed\":[]}\n\n").await.unwrap();
        wait_until(&self.rig.fake, || self.reasons().len() > before).await;
        stream
    }
}

/// За сутки к `fircd` никто не пришёл. Часы теста стоят и прыгают к ближайшему таймеру: повтор по
/// времени, с любой паузой, случился бы.
async fn silent_for_a_day(fircd: &UnixListener) {
    tokio::select! {
        biased;
        _ = fircd.accept() => panic!("запрос к fircd без причины"),
        () = tokio::time::sleep(Duration::from_secs(86_400)) => {}
    }
}

// Мутация: не смотреть на зрителя → красный.
#[tokio::test(start_paused = true)]
async fn b42_no_viewer_no_request() {
    let h = H::new("watch-idle").await;
    ready_root(&h.root);
    let fircd = h.fircd();
    let m = h.started().await;
    silent_for_a_day(&fircd).await;

    h.viewers(true);
    let stream = h.opened(&fircd).await;
    h.viewers(false);
    closed(stream).await;
    silent_for_a_day(&fircd).await;
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: повтор по таймеру или сразу; нет попытки после правки или после прихода зрителя; повторённое
// ядром `present: true` — новая попытка → красный.
#[tokio::test(start_paused = true)]
async fn b42_ended_stream_waits_for_a_reason() {
    let h = H::new("watch-ended").await;
    h.owned_by_awgm();
    let fircd = h.fircd();
    let m = h.started().await;
    h.viewers(true);
    for answer in ["200 OK", "404 Not Found", "503 Service Unavailable"] {
        let mut stream = accept(&fircd, CHANGES).await;
        stream.write_all(format!("HTTP/1.1 {answer}\r\nconnection: close\r\n\r\n").as_bytes()).await.unwrap();
        drop(stream);
        silent_for_a_day(&fircd).await;
        h.viewers(true);
        silent_for_a_day(&fircd).await;

        // Правка пользователя.
        let sock = h.rig.sock();
        let edit = tokio::spawn(async move { awgm_devkit::rig::call(sock, "DELETE", GROUP, "").await });
        accept(&fircd, "/api/v1/groups/g").await.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").await.unwrap();
        assert_eq!(edit.await.unwrap().0, 204);
    }
    drop(accept(&fircd, CHANGES).await);
    silent_for_a_day(&fircd).await;
    h.viewers(false);
    h.viewers(true);
    accept(&fircd, CHANGES).await;
    assert_eq!(m.stop().await, exit::OK);
}

// Переподключение — одно «перечитать всё». Мутация: событие без него или на каждое сообщение → красный.
#[tokio::test]
async fn b42_reconnect_rereads_everything_once() {
    let h = H::new("watch-again").await;
    ready_root(&h.root);
    let fircd = h.fircd();
    let m = h.started().await;
    for n in 1..=2 {
        h.viewers(true);
        let mut stream = h.opened(&fircd).await;
        stream.write_all(b"data: {\"changed\":[\"tunnels\"]}\n\n").await.unwrap();
        wait_until(&h.rig.fake, || h.reasons().len() == 2 * n).await;
        assert_eq!(h.reasons(), ["all", "tunnels"].repeat(n));
        h.viewers(false);
        closed(stream).await;
    }
    assert_eq!(m.stop().await, exit::OK);
}

// Мутации: операция потока не закрывает; после неё нет новой попытки → красный.
#[tokio::test]
async fn b42_switching_off_closes_the_stream_at_once() {
    let h = H::new("watch-off").await;
    h.owned_by_awgm();
    let last = h.rig.d.fifo("last");
    // На SIGTERM ждёт теста: поток обязан закрыться раньше, чем `fircd` остановится.
    let body = format!(
        "case \" $* \" in *\" --release \"*) exit 0 ;; esac\n\
         trap 'read _ < \"{}\"; exit 0' TERM\n\
         printf 1 >&3\nexec 3>&-\nwhile :; do sleep 0.05; done",
        last.display()
    );
    h.script("opt/bin/fircd", &body);
    let fircd = h.fircd();
    let m = h.started().await;
    h.viewers(true);
    let stream = h.opened(&fircd).await;

    let sock = h.rig.sock();
    let off = tokio::spawn(async move { awgm_devkit::rig::call(sock, "POST", "/api/m/firc/disable", "").await });
    closed(stream).await;
    assert!(!off.is_finished(), "fircd ещё останавливается");
    let refused = fircd.into_std().unwrap();
    assert_eq!(refused.accept().map(drop).map_err(|e| e.kind()), Err(ErrorKind::WouldBlock));
    let fircd = UnixListener::from_std(refused).unwrap();
    tokio::task::spawn_blocking(move || fs::write(last, "x\n")).await.unwrap().unwrap();
    assert_eq!(off.await.unwrap(), (204, Value::Null));
    drop(accept(&fircd, CHANGES).await);
    assert_eq!(m.stop().await, exit::OK);
}

// Мутация: поток в своей задаче, и зритель при остановке не снят → не закрыт, красный.
#[tokio::test]
async fn b42_shutdown_does_not_wait_for_the_stream() {
    let h = H::new("watch-stop").await;
    ready_root(&h.root);
    let fircd = h.fircd();
    let m = h.started().await;
    h.viewers(true);
    let stream = h.opened(&fircd).await;
    assert_eq!(m.stop().await, exit::OK);
    closed(stream).await;
}
