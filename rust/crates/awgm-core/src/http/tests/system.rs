//! Тесты сведений о системе.

use super::*;

// Мутация: поле `isOS5`/`supports*` в ответе.
#[tokio::test]
async fn system_has_no_firmware_flags() {
    let mut x = hx().await;
    let (s, v) = x.call("GET", "/api/system", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&v), ["arch", "backends", "firmware", "model", "offset", "startedAt", "time", "version"]);
    assert_eq!(keys(&v["backends"]), ["kernel", "nativewg"]);
    assert_eq!((&v["model"], &v["firmware"], &v["offset"], &v["backends"]["nativewg"]), (&Value::Null, &Value::Null, &Value::Null, &json!(false)));
    assert_eq!(v["backends"]["kernel"], x.call("GET", "/api/kmod", None).await.1);
    assert_eq!((&v["version"], &v["arch"], &v["startedAt"]), (&json!(crate::VERSION), &json!(ARCH), &json!(1)));
    assert!(v["time"].as_u64().unwrap() > 1_700_000_000, "{v}");

    let fw = crate::ndms::Firmware { major: 5, minor: 2 };
    x.system = Arc::new(System { release: Some(Release { fw, stage: 'C', build: 2, model: "KN-1810".into() }), started: 7, crash: None });
    x.modules(Vec::new());
    let v = x.call("GET", "/api/system", None).await.1;
    assert_eq!((&v["model"], &v["firmware"], &v["backends"]["nativewg"]), (&json!("KN-1810"), &json!("5.02.C.2"), &json!(true)), "{v}");
}

// Мутация: без `dstoffset` / он же при `inactive` / 0 вместо `null`.
#[tokio::test]
async fn system_offset_comes_from_router_clock() {
    for (body, want) in [
        (r#"{"dst":"inactive","tz":[{"locality":"Europe/Moscow","stdoffset":10800,"dstoffset":3600,"usesdst":false,"rule":"MSK-3"}]}"#, json!(10800)),
        (r#"{"dst":"active","tz":[{"stdoffset":-18000,"dstoffset":3600}]}"#, json!(-14400)),
        (r#"{"dst":"active","tz":[{"stdoffset":0}]}"#, Value::Null),
        (r#"{"tz":[{"stdoffset":10800,"dstoffset":0}]}"#, Value::Null),
        (r#"{"dst":"inactive","tz":[]}"#, Value::Null),
        ("not json", Value::Null),
    ] {
        let x = hx().await;
        x._f.get_rule("/rci/show/clock/date", crate::testutil::Reply::Raw(body));
        let v = x.call("GET", "/api/system", None).await.1;
        assert_eq!(v["offset"], want, "{body}: {v}");
    }
}

// Мутация: пояс без срока → красный.
#[tokio::test(start_paused = true)]
async fn system_does_not_wait_for_busy_router() {
    use crate::testutil::Reply;
    let x = hx().await;
    x._f.get_rule("/rci/show/clock/date", Reply::Delay(HOUR, Box::new(Reply::Ok)));
    let t = tokio::time::Instant::now();
    let (s, v) = x.call("GET", "/api/system", None).await;
    assert_eq!((s, &v["offset"]), (StatusCode::OK, &Value::Null), "{v}");
    assert!(t.elapsed() < 2 * OFFSET_TIMEOUT, "{:?}", t.elapsed());
}

// B17: точный вид ответа — страница «Обзор» читает его. Мутации: ключ `crash` и без аварии; `code: null` рядом
// с сигналом → красный.
#[tokio::test]
async fn http_system_crash_shape() {
    use crate::run::crash::Crash;
    let mut x = hx().await;
    let base = json!({
        "version": crate::VERSION, "arch": ARCH, "model": null, "firmware": null, "offset": null, "startedAt": 7,
        "backends": {"nativewg": false, "kernel": x.call("GET", "/api/kmod", None).await.1},
    });
    let crash = |signal, code, restarted| Some(Crash { at: 1_700_000_000, signal, code, restarted });
    for (crash, want) in [
        (None, None),
        (crash(Some(6), None, true), Some(json!({"at": 1_700_000_000, "signal": 6, "restarted": true}))),
        (crash(None, Some(1), false), Some(json!({"at": 1_700_000_000, "code": 1, "restarted": false}))),
    ] {
        x.system = Arc::new(System { release: None, started: 7, crash });
        x.modules(Vec::new());
        let mut v = x.call("GET", "/api/system", None).await.1;
        assert!(v["time"].take().is_u64());
        let mut base = base.clone();
        base["time"] = Value::Null;
        if let Some(c) = want {
            base["crash"] = c;
        }
        assert_eq!(v, base);
    }
}
