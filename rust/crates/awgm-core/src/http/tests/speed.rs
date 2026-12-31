//! Замер скорости: ручки, поток панели, отмена и срок.

use super::*;
use crate::tunnel::speed::kit::{self, SECOND, Viewer};
use awgm_devkit::assert_reaped;

const PATH: &str = "/api/speedtest";

/// Роутер с поднятым туннелем `UP`; `iperf3` ещё не поставлен.
async fn sx() -> Hx {
    hx_with(Some(&Arc::new(FakeProbe::default()))).await
}

fn goal(direction: &str) -> Value {
    json!({ "host": "ping.online.net", "port": 5200, "direction": direction })
}

impl Hx {
    async fn speed(&self, id: &str, body: Value) -> (u16, Value) {
        let (s, v) = self.call("POST", &format!("/api/tunnels/{id}/test/speed"), Some(body)).await;
        (s.as_u16(), v["code"].clone())
    }

    async fn speed_view(&self) -> Value {
        let (s, v) = self.call("GET", PATH, None).await;
        assert_eq!(s, StatusCode::OK);
        v
    }

    /// Запущенный замер, отдавший первую секунду и повисший: pid и зритель.
    async fn hung(&self) -> (u32, Viewer) {
        let (pid, mut v) = (kit::hung(&self.d), Viewer::new(&self.w.bus));
        assert_eq!(self.speed(UP, goal("upload")).await, (202, Value::Null));
        let pid = pid.await;
        assert_eq!(v.next().await, json!({ "id": UP, "direction": "upload", "second": 1, "mbps": 2.1 }));
        (pid, v)
    }

    /// Итог замера, чей `iperf3` — скрипт `body`; секунды пропущены.
    async fn outcome(&self, direction: &str, body: &str) -> Value {
        kit::install(&self.d, body);
        let mut v = Viewer::new(&self.w.bus);
        assert_eq!(self.speed(UP, goal(direction)).await.0, 202);
        loop {
            let e = v.next().await;
            if e["done"] == true {
                return e;
            }
        }
    }
}

// Мутации: `is_file` или право запуска не проверены; путь мимо `--sys-root`.
#[tokio::test]
async fn availability_is_read_on_request() {
    let x = sx().await;
    assert_eq!(x.speed_view().await, json!({ "available": false }));
    assert_eq!(x.speed(UP, goal("upload")).await, (409, json!("iperf3_missing")));
    let bin = x.d.file("root/opt/bin/iperf3", "");
    assert_eq!(x.speed_view().await, json!({ "available": false }), "не исполняемый");
    std::fs::remove_file(&bin).unwrap();
    std::fs::create_dir(&bin).unwrap();
    assert_eq!(x.speed_view().await, json!({ "available": false }), "каталог");
    std::fs::remove_dir(&bin).unwrap();
    kit::install(&x.d, "");
    assert_eq!(x.speed_view().await, json!({ "available": true }));
}

// Мутации: iperf3 прошивки не виден; берётся раньше пакета Entware.
#[tokio::test]
async fn firmware_iperf3_is_the_second_choice() {
    let x = sx().await;
    let total = |mbps: &str| format!("echo '[  5]   0.00-2.04   sec   500 KBytes  {mbps} Mbits/sec                  receiver'");
    x.d.script("root/usr/bin/iperf3", &total("1.50"));
    assert_eq!(x.speed_view().await, json!({ "available": true }));
    let mut v = Viewer::new(&x.w.bus);
    assert_eq!(x.speed(UP, goal("upload")).await.0, 202);
    assert_eq!(v.next().await["mbps"], 1.5);
    assert_eq!(x.outcome("upload", &total("2.50")).await["mbps"], 2.5);
}

// Мутации: аргументы не те; устройство — не из записи; итог приёма — из `sender`.
#[tokio::test]
async fn seconds_then_total() {
    let x = sx().await;
    let out = |last: &str| {
        format!(
            "echo \"$*\" > {}\ncat <<'X'\nConnecting to host x, port 5200\n{SECOND}\n[  5]   1.00-2.00   sec   256 KBytes   900 Kbits/sec\n- - - - -\n\
             [  5]   0.00-2.00   sec   512 KBytes  1.70 Mbits/sec    0             sender\n{last}\n\niperf Done.\nX",
            x.d.join("args").display()
        )
    };
    let received = "[  5]   0.00-2.04   sec   500 KBytes  1.50 Mbits/sec                  receiver";
    let mut v = Viewer::new(&x.w.bus);
    let common = "-c ping.online.net -p 5200 -t 10 --forceflush --bind-dev nwg2";
    for (direction, last, args, total) in [
        ("download", received, format!("{common} -R\n"), json!({ "mbps": 1.5 })),
        ("upload", received, format!("{common}\n"), json!({ "mbps": 1.5 })),
        ("upload", "", format!("{common}\n"), json!({ "mbps": 1.7 })),
        ("download", "", format!("{common} -R\n"), json!({ "error": "iperf3 не сообщил итог замера" })),
    ] {
        kit::install(&x.d, &out(last));
        assert_eq!(x.speed(UP, goal(direction)).await, (202, Value::Null));
        for (second, mbps) in [(1, 2.1), (2, 0.9)] {
            assert_eq!(v.next().await, json!({ "id": UP, "direction": direction, "second": second, "mbps": mbps }));
        }
        let mut want = json!({ "id": UP, "direction": direction, "done": true });
        want.as_object_mut().unwrap().extend(total.as_object().unwrap().clone());
        assert_eq!(v.next().await, want);
        assert_eq!(x.speed_view().await, json!({ "available": true }));
        assert_eq!(std::fs::read_to_string(x.d.join("args")).unwrap(), args);
    }
}

// Мутации: второй замер принят; последняя секунда не запомнена; `cancel` не ждёт конца процесса или говорит об ошибке.
#[tokio::test]
async fn one_at_a_time_until_cancelled() {
    let x = sx().await;
    assert_eq!(x.call("DELETE", PATH, None).await, (StatusCode::NO_CONTENT, Value::Null), "отменять нечего");
    let (pid, mut v) = x.hung().await;
    let running = json!({ "id": UP, "direction": "upload", "second": 1, "mbps": 2.1 });
    assert_eq!(x.speed_view().await, json!({ "available": true, "running": running }));
    assert_eq!(x.speed(UP, goal("download")).await, (409, json!("conflict")));
    assert_eq!(x.call("DELETE", PATH, None).await, (StatusCode::NO_CONTENT, Value::Null));
    assert_reaped(pid);
    assert_eq!(x.speed_view().await, json!({ "available": true }));
    assert_eq!(v.next().await, json!({ "id": UP, "direction": "upload", "done": true, "cancelled": true }));
    kit::install(&x.d, "");
    assert_eq!(x.speed(UP, goal("download")).await, (202, Value::Null), "место свободно");
}

// Мутация: срока нет → красный.
#[tokio::test]
async fn deadline_kills_the_process() {
    let x = sx().await;
    let (pid, mut v) = x.hung().await;
    skip(25).await;
    let e = v.next().await;
    assert_eq!(e, json!({ "id": UP, "direction": "upload", "done": true, "error": "Замер не закончился за 25 секунд" }));
    assert_reaped(pid);
}

// Мутация: срок короче → красный.
#[tokio::test]
async fn slow_measurement_fits_the_deadline() {
    let x = sx().await;
    let (path, mut go) = x.d.pipe("go");
    let total = "[  5]   0.00-10.00  sec  2.50 MBytes  2.10 Mbits/sec    0             sender";
    kit::install(&x.d, &format!("echo '{SECOND}'\nread _ < {}\necho '{total}'", path.display()));
    let mut v = Viewer::new(&x.w.bus);
    assert_eq!(x.speed(UP, goal("upload")).await.0, 202);
    assert_eq!(v.next().await["second"], 1);
    skip(20).await;
    std::io::Write::write_all(&mut go, b"\n").unwrap();
    assert_eq!(v.next().await["mbps"], 2.1);
}

/// Часы — на `secs` вперёд; дальше снова идут сами: стоячие ушли бы к сроку, пока процесс работает.
async fn skip(secs: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(secs)).await;
    tokio::time::resume();
}

// Мутации: причина — только из stderr или только из stdout; в тексте — вся строка команды или весь stderr;
// занятость не отмечена или отмечена у другого отказа (R141).
#[tokio::test]
async fn failures_are_told_in_words() {
    let x = sx().await;
    let busy = "Сервер занят другим замером. Попробуйте позже или выберите другой сервер";
    for (body, want) in [
        ("echo 'iperf3: error - the server is busy running a test. try again later'; exit 1", busy),
        ("echo 'iperf3: error - unable to connect to server: Connection refused' >&2; exit 1", "Не удалось подключиться к серверу"),
        ("env >&2; exit 7", "iperf3 завершился с ошибкой (код 7)"),
        ("kill -SEGV $$", "iperf3 завершился с ошибкой (код 139)"),
    ] {
        let end = x.outcome("upload", body).await;
        assert_eq!((&end["error"], &end["busy"]), (&json!(want), &if want == busy { json!(true) } else { Value::Null }), "{body}");
    }
    // Право запуска есть, а запускать нечего.
    awgm_devkit::executable(&x.d.join("root/opt/bin/iperf3"), "#!/nonexistent/sh\n");
    let mut v = Viewer::new(&x.w.bus);
    assert_eq!(x.speed(UP, goal("upload")).await.0, 202);
    assert_eq!(v.next().await["error"], "iperf3 не запускается: установите его заново");
}

// Мутации: `claim` раньше проверки туннеля не отпущен; без `is_up`; неизвестное поле принято.
#[tokio::test]
async fn refusals_start_nothing() {
    let x = sx().await;
    let started = x.d.join("started");
    kit::install(&x.d, &format!("touch {}", started.display()));
    let stopped = x.create("off", json!("auto")).await;
    assert_eq!(x.speed(&stopped, goal("upload")).await, (409, json!("tunnel_not_running")));
    for id in ["t-zzzzzz", "BAD"] {
        assert_eq!(x.speed(id, goal("upload")).await, (404, json!("not_found")), "{id}");
    }
    for (key, bad) in [("host", json!("-s")), ("host", json!("a;reboot")), ("port", json!(0)), ("direction", json!("both")), ("time", json!(60))] {
        let mut b = goal("upload");
        b[key] = bad;
        assert_eq!(x.speed(UP, b.clone()).await, (400, json!("invalid_body")), "{b}");
    }
    x.lower();
    assert_eq!(x.speed(UP, goal("upload")).await, (409, json!("tunnel_not_running")), "включён, но опущен");
    assert_eq!(x.speed_view().await, json!({ "available": true }));
    assert!(!started.exists());
}

// Мутация: публиковать и без зрителя.
#[tokio::test]
async fn silent_without_viewers() {
    let x = sx().await;
    let (pid, v) = x.hung().await;
    let mut tap = x.w.bus.tap();
    drop(v);
    x.call("DELETE", PATH, None).await;
    assert_reaped(pid);
    x.t.sync().await;
    assert_eq!(testutil::streamed(&mut tap, "speedtest"), Vec::<Value>::new());
}
