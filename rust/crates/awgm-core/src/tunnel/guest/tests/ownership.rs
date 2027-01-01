//! Интерфейс туннеля — только с меткой его модуля.

use super::*;

/// Счётчиков интерфейса `t` в строке нет — `None`.
fn shown(v: &Value) -> Vec<(Value, Value)> {
    v.as_array().unwrap().iter().map(|t| (t["interface"].clone(), t["rx"].clone())).collect()
}

const NONE: (Value, Value) = (Value::Null, Value::Null);

// Мутации: верить без проверки; сверять метку без имени модуля; спрашивать роутер на каждый список; `rx` у чужого.
#[tokio::test]
async fn guest_interface_needs_label_of_its_module() {
    let x = gx().await;
    x.ready().await;
    let ifaces = [("OpkgTun7", "Дом [awgm:x-foo/de-1]"), ("OpkgTun8", "Дом [awgm:x-bar/de-1]"), ("OpkgTun9", "Дом [awgm:t-aaaaaa]"), ("OpkgTun11", "Дом")];
    for (n, (id, desc)) in ifaces.iter().enumerate() {
        x.iface(id, desc, 10 + n as u64);
    }
    x.lists(ifaces.iter().enumerate().map(|(n, (i, _))| one(&format!("t{n}"), "n", "running", json!(i))).collect());
    x.f.clear();
    x.read().await;
    let own = (json!("OpkgTun7"), json!(10));
    assert_eq!(shown(&x.views().await), [own.clone(), NONE, NONE, NONE]);
    let counters: Vec<_> = x.g.counters().await.into_iter().map(|(id, _, b)| (id.to_string(), b)).collect();
    assert_eq!(counters[..2], [("x-foo:t0".to_owned(), Some([10, 20])), ("x-foo:t1".to_owned(), None)]);
    let told = warns();
    assert_eq!(told.len(), 3, "{told:?}");
    assert!(told[0].contains("компонент x-foo: туннель t1: интерфейс OpkgTun8 не принят"), "{told:?}");
    // Одно чтение на четыре интерфейса, а на тот же список — ни одного.
    let asked = || x.f.gets("/rci/show/interface");
    assert_eq!(asked(), 1);
    x.read().await;
    assert_eq!((asked(), warns().len(), &shown(&x.views().await)[0]), (1, 0, &own));

    // Модуль стоит — счётчики не его. Мутация: читать без `fresh`.
    x.m.stop(FOO).await.unwrap();
    assert_eq!(shown(&x.views().await)[0], (json!("OpkgTun7"), Value::Null));
}

// Мутации: хук не слушать; отказ чтения или отсутствие интерфейса — приговор навсегда.
#[tokio::test]
async fn guest_label_asked_again_when_unknown() {
    let mut x = gx().await;
    let iface = || iface_of("Дом [awgm:x-foo/de-1]", "running");
    x.f.set_iface("OpkgTun7", iface());
    x.lists(json!([one("de-1", "n", "running", json!("OpkgTun7"))]));
    x.start();
    x.f.get_rule("/rci/show/interface", Reply::Transport);
    x.ready().await;
    x.changed("listed").await;
    assert_eq!(shown(&x.views().await), [NONE]);
    assert!(warns().iter().any(|w| w.contains("интерфейсы туннелей не проверены")));
    x.f.clear_rules();
    x.publish("x-foo.tunnels");
    x.changed("listed").await;
    let known = |v: Value| v[0]["interface"].clone();
    assert_eq!(known(x.views().await), "OpkgTun7");

    // Снят, и под его номером может появиться чужой.
    x.f.drop_iface("OpkgTun7");
    x.w.bus.publish(Event::Core(CoreEvent::IfaceChanged { id: "OpkgTun7".into(), hook: HookName::IfDestroyed }));
    x.changed("interface").await;
    assert_eq!(known(x.views().await), Value::Null);
    x.publish("x-foo.tunnels");
    x.changed("listed").await;
    assert_eq!(known(x.views().await), Value::Null);
    x.f.set_iface("OpkgTun7", iface());
    x.publish("x-foo.tunnels");
    x.changed("listed").await;
    assert_eq!(known(x.views().await), "OpkgTun7");
}
