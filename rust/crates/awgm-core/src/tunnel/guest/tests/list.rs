//! Чтение списка: когда, что принимается и что остаётся без модуля.

use super::*;
use crate::testutil::ino;

// Мутации: читать и у неготового; на любой ключ модуля.
#[tokio::test]
async fn guest_list_read_only_from_a_running_module_and_on_its_key() {
    let x = gx().await;
    let mut reads = Reads::new(x.g.clone());
    let mut asks = |key: &str| {
        x.g.heard(&Event::Invalidated { resource: Key::module(key), reason: String::new() }, &mut reads);
        !reads.flying.is_empty()
    };
    assert!(!asks("x-foo.tunnels"));
    x.ready().await;
    assert_eq!(["x-foo.card", "x-bar.tunnels", "x-foo.tunnels"].map(asks), [false, false, true]);
}

// Мутация: не читать у работающего до старта задачи.
#[tokio::test]
async fn guest_list_read_when_module_says() {
    let mut x = gx().await;
    x.lists(json!([one("de-1", "Германия", "running", Value::Null)]));
    let task = x.g.start();
    x.ready().await;
    assert_eq!(x.request().await, "GET /tunnels");
    x.changed("listed").await;
    assert_eq!(warns(), [""; 0]);
    let check = json!({"settings": serde_json::to_value(awgm_proto::check::CheckSettings::default()).unwrap(), "state": "paused", "fails": 0, "target": crate::tunnel::probe::DEFAULT_URL});
    let want = json!({"id": "x-foo:de-1", "module": "x-foo", "moduleState": "running", "name": "Германия", "kind": "WDTT", "enabled": true, "state": "running", "check": check});
    assert_eq!(x.views().await, json!([want]));
    assert_eq!(x.records(), ["x-foo:de-1"]);

    let was = ino(&x.file());
    x.lists(json!([one("de-1", "Германия", "reconnecting", Value::Null)]));
    x.publish("x-foo.tunnels");
    x.changed("listed").await;
    assert_eq!(x.views().await[0]["state"], "reconnecting");
    // Смена состояния — не запись на диск. Мутация: писать каждый список.
    assert_eq!(ino(&x.file()), was);

    task.abort();
    x.g = Guests::new(x.w.clone(), x.m.clone());
    x.g.start();
    x.changed("listed").await;
    assert_eq!(x.views().await[0]["state"], "reconnecting");
}

// Мутации: чтение на каждую перемену; перемена за время чтения потеряна.
#[tokio::test]
async fn guest_changes_during_read_give_one_more() {
    let mut x = gx().await;
    x.gate(false);
    x.g.start();
    x.ready().await;
    x.request().await;
    x.lists(json!([one("nl", "Нидерланды", "stopped", Value::Null)]));
    (0..3).for_each(|_| x.publish("x-foo.tunnels"));
    // Задача разбирает их раньше, чем ответ дойдёт по сокету.
    x.gate(true);
    x.request().await;
    x.changed("listed").await;
    x.changed("listed").await;
    assert_eq!(x.records(), ["x-foo:nl"]);
    x.publish("x-foo.tunnels");
    x.changed("listed").await;
    x.request().await;
    assert!(x.asked.try_recv().is_err());
}

// Мутация: при пустом списке записи не сверяются.
#[tokio::test]
async fn guest_missing_from_list_is_forgotten() {
    let x = gx().await;
    x.ready().await;
    let [de, nl] = [("de-1", "Германия"), ("nl", "Нидерланды")].map(|(id, n)| one(id, n, "running", Value::Null));
    for (list, left) in [(json!([de, nl]), vec!["x-foo:de-1", "x-foo:nl"]), (json!([nl]), vec!["x-foo:nl"]), (json!([]), vec![])] {
        x.lists(list);
        x.read().await;
        assert_eq!((x.records(), x.views().await.as_array().unwrap().len()), (left.iter().map(|s| (*s).to_owned()).collect(), left.len()));
    }
}

// Мутации: негодный ответ — пустой список; без срока; без предела; без проверки статуса; тело ответа — в журнал целиком.
#[tokio::test]
async fn guest_refused_answer_keeps_previous_list() {
    let mut x = gx().await;
    x.ready().await;
    x.lists(json!([one("de-1", "Германия", "running", Value::Null)]));
    x.read().await;
    let (_, headers, _) = x.asked.recv().await.unwrap();
    assert_eq!((headers["awgm-core-version"].to_str().unwrap(), headers.get("awgm-module")), (crate::VERSION, None));
    let was = (x.views().await, std::fs::read(x.file()).unwrap());
    warns();
    let error = json!({"tunnels": [one("de-1", "Германия", "error", Value::Null)]}).to_string();
    let cases = [
        (500, "сломан".repeat(100), "500 Internal Server Error: сломан"),
        (200, "<p>".to_owned(), "expected value"),
        (200, " ".repeat(awgm_proto::guest_tunnel::BODY_MAX + 1), "предел 65536"),
        (200, error, "note"),
    ];
    for (status, body, why) in cases {
        x.answers(status, body);
        x.read().await;
        let [w] = &warns()[..] else { panic!("{why}") };
        assert!(w.contains("компонент x-foo: список туннелей не принят: ") && w.contains(why) && w.chars().count() < 400, "{w}");
        assert_eq!((x.views().await, std::fs::read(x.file()).unwrap()), was, "{why}");
    }
    x.gate(false);
    tokio::time::pause();
    let t = tokio::time::Instant::now();
    x.read().await;
    assert_eq!(t.elapsed().as_secs(), 5);
    assert!(warns()[0].contains("нет ответа за 5s"));
    assert_eq!(x.views().await, was.0);
}

// Мутации: память стирается при остановке; состояние остановленного и только что запущенного — прежнее; ответ прошлого процесса принят.
#[tokio::test]
async fn guest_rows_outlive_module_process() {
    let mut x = gx().await;
    let mut de = one("de-1", "Германия", "running", Value::Null);
    (de["note"], de["href"]) = (json!("ок"), json!("/x/x-foo/tunnels/de-1"));
    x.lists(json!([de]));
    x.g.start();
    x.ready().await;
    x.changed("listed").await;
    assert_eq!(x.views().await[0]["note"], "ок");
    x.request().await;

    // Спросили у процесса, которого к ответу уже нет.
    x.gate(false);
    x.lists(json!([one("old", "Старый", "running", Value::Null)]));
    x.publish("x-foo.tunnels");
    x.request().await;
    x.m.stop(FOO).await.unwrap();
    x.changed("module").await;
    x.gate(true);
    let brief = |v: Value| ["name", "state", "moduleState", "enabled", "note", "href"].map(|k| v[0][k].clone());
    let gone = [json!("Германия"), json!("unknown"), json!("stopped"), json!(true), Value::Null, json!("/x/x-foo/tunnels/de-1")];
    assert_eq!(brief(x.views().await), gone);

    // Ядро перезапущено, модуль — нет: известно только записанное.
    let next = Guests::new(x.w.clone(), x.m.clone());
    let v = serde_json::to_value(next.views().await).unwrap();
    assert_eq!((&v[0]["name"], &v[0]["state"], v[0].get("enabled")), (&json!("Германия"), &json!("unknown"), None));
    // Модуля нет — нет и строк. Мутация: строки по всем записям.
    let none = Guests::new(x.w.clone(), Modules::fixed(Vec::new()));
    assert_eq!((none.views().await.len(), none.counters().await.len()), (0, 0));

    x.lists(json!([one("de-1", "Германия", "connecting", Value::Null)]));
    x.restart().await;
    assert_eq!(brief(x.views().await)[..3], [json!("Германия"), json!("unknown"), json!("starting")]);
    // Процесс новый, списка от него ещё нет — и состояния нет.
    x.gate(false);
    x.ready().await;
    x.request().await;
    assert_eq!(brief(x.views().await)[..3], [json!("Германия"), json!("unknown"), json!("running")]);
    x.gate(true);
    x.changed("listed").await;
    assert_eq!((x.records(), brief(x.views().await)[1].clone()), (vec!["x-foo:de-1".to_owned()], json!("connecting")));
}

// Память о прежнем модуле новому с тем же именем не достаётся. Мутации: память остаётся; панель не узнаёт.
#[tokio::test]
async fn guest_forgotten_module_leaves_only_records() {
    let mut x = gx().await;
    x.ready().await;
    x.lists(json!([one("de-1", "Германия", "running", Value::Null)]));
    x.read().await;
    x.g.forget(&FOO.parse().unwrap(), false).await.unwrap();
    x.changed("removed").await;
    let v = x.views().await;
    assert_eq!((&v[0]["state"], v[0].get("enabled")), (&json!("unknown"), None));
    x.g.forget(&FOO.parse().unwrap(), true).await.unwrap();
    assert_eq!(x.records(), [""; 0]);
}
