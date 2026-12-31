//! NAT через правку сервера.

use awgm_proto::exit;
use serde_json::{Value, json};

use crate::fixtures::{ours, owned, server};
use crate::testrig::{Keenetic, SERVER, exit_iface, settings};

/// Сервер в режиме `from`; `placed` — выходы модуля, `bound` — что стоит на роутере.
async fn stand(name: &str, from: &str, placed: &[&str], bound: Value) -> Keenetic {
    let mut record = server();
    record["nat"] = json!(from);
    let mut link = owned("Wireguard2", "nwg3");
    link["staticNat"] = json!(placed);
    let ifaces = vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), exit_iface("PPPoE0"), exit_iface("OpkgTun0")];
    let h = Keenetic::new(name, ifaces).await.with(json!([record]), json!({"s-0a1b2c3d": link}));
    h.stand().egress = bound;
    h
}

async fn choose(h: &Keenetic, mode: &str) -> (u16, Value) {
    let mut body = settings(&h.file()["servers"][0]);
    body["nat"] = json!(mode);
    h.rig.call("PUT", SERVER, &body.to_string()).await
}

/// Команды по порядку; запись отделена чертой.
fn told(h: &Keenetic) -> String {
    let one = |cmd: &Value| {
        let (what, told) = cmd["ip"].as_object().unwrap().iter().next().unwrap();
        let told = told.get(0).unwrap_or(told);
        assert_eq!(told["interface"], "Wireguard2");
        format!("{}{what} {}", if told["no"] == true { "no " } else { "" }, told["to-interface"].as_str().unwrap_or_default()).trim_end().to_owned()
    };
    let write = |w: String| -> String {
        let cmds: Vec<Value> = serde_json::from_str(w.strip_prefix("POST /ndms/write ").unwrap()).unwrap();
        cmds.iter().map(one).collect::<Vec<_>>().join(", ")
    };
    h.writes().into_iter().map(write).collect::<Vec<_>>().join(" | ")
}

fn placed(h: &Keenetic) -> Value {
    h.file()["owned"]["s-0a1b2c3d"]["staticNat"].clone()
}

// B23: переходы без окна без подмены источника — новое отдельной записью раньше снятия старого; снимается только
// поставленное модулем; `owned` — то, что стоит после. Мутации: `set` и `unset` одной записью или наоборот;
// `ip nat` при `none` остаётся; снят выход человека; уже стоящее шлётся ещё раз; выходы не записаны: красный.
#[tokio::test]
async fn nat_b23_new_stands_before_the_old_is_gone() {
    let full = json!({"nat": true, "static": []});
    let both = json!({"nat": false, "static": ["PPPoE0", "OpkgTun0"]});
    let cases = [
        ("full", "internet-only", vec![], full.clone(), "static PPPoE0, static OpkgTun0 | no nat", json!(["PPPoE0", "OpkgTun0"])),
        ("full", "none", vec![], full, "no nat", json!([])),
        ("internet-only", "full", vec!["PPPoE0", "OpkgTun0"], both.clone(), "nat | no static PPPoE0, no static OpkgTun0", json!([])),
        ("internet-only", "none", vec!["PPPoE0", "OpkgTun0"], both.clone(), "no static PPPoE0, no static OpkgTun0", json!([])),
        // `OpkgTun0` поставил человек: не снимается и своим не становится.
        ("internet-only", "full", vec!["PPPoE0"], both.clone(), "nat | no static PPPoE0", json!([])),
        ("none", "internet-only", vec![], json!({"nat": false, "static": ["OpkgTun0"]}), "static PPPoE0", json!(["PPPoE0"])),
        // Роутер уже такой.
        ("none", "full", vec![], json!({"nat": true, "static": []}), "", json!([])),
    ];
    for (from, to, own, bound, want, after) in cases {
        let h = stand("nat", from, &own, bound).await;
        let m = h.started().await;
        assert_eq!(choose(&h, to).await, (204, Value::Null), "{from} → {to}");
        assert_eq!(told(&h), want, "{from} → {to}");
        assert_eq!((placed(&h), &h.file()["servers"][0]["nat"]), (after, &json!(to)), "{from} → {to}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B23: выхода на роутере уже нет — команды о нём нет, строка остаётся за модулем; свой сервер — не выход. Без
// выходов «только интернет» — отказ без команд. Мутации: наличие выхода не сверяется; свои серверы среди выходов;
// `reachable` снят: красный.
#[tokio::test]
async fn nat_b23_a_missing_exit_gets_no_command() {
    let h = stand("gone", "internet-only", &["PPPoE0", "OpkgTun0"], json!({"nat": false, "static": ["PPPoE0", "OpkgTun0"]})).await;
    h.stand().ifaces.pop();
    let m = h.started().await;
    assert_eq!(choose(&h, "none").await.0, 204);
    assert_eq!((told(&h).as_str(), placed(&h)), ("no static PPPoE0", json!(["OpkgTun0"])));

    h.stand().ifaces.pop();
    h.stand().ifaces[0].global = true;
    let before = h.writes();
    let (status, answer) = choose(&h, "internet-only").await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.no_exits")));
    assert_eq!(answer["details"]["field"], "nat", "{answer}");
    assert_eq!(h.writes(), before);
    assert_eq!(m.stop().await, exit::OK);
}

// B23, B5: роутер не взял новый `ip static` — `no ip nat` не посылается, клиенты остаются с выходом; то, что
// успело встать, следующая правка снимает как своё: выходы записаны раньше команды. Мутации: снятие после отказа;
// выходы до команды не записаны: красный.
#[tokio::test]
async fn nat_b23_a_refused_exit_keeps_the_old_nat() {
    let h = stand("refused", "full", &[], json!({"nat": true, "static": []})).await;
    let m = h.started().await;
    let file = h.file();
    h.stand().refuse = vec![(r#""to-interface":"OpkgTun0""#, 502)];
    let (status, answer) = choose(&h, "internet-only").await;
    assert_eq!((status, answer["details"]["step"].as_str()), (502, Some("nat")), "{answer}");
    assert_eq!(told(&h), "static PPPoE0, static OpkgTun0");
    assert_eq!((&h.file()["servers"], placed(&h)), (&file["servers"], json!(["PPPoE0", "OpkgTun0"])));
    assert_eq!(h.rig.call("GET", SERVER, "").await.1["state"], "mismatch");
    h.stand().refuse.clear();
    assert_eq!(choose(&h, "none").await.0, 204);
    assert_eq!(told(&h), "static PPPoE0, static OpkgTun0 | no static PPPoE0, no nat");
    assert_eq!(h.stand().bound["Wireguard2"], json!({"nat": false, "static": []}));
    assert_eq!(m.stop().await, exit::OK);
}

// B23: выход исчез, пока шла команда о нём: снятие не подтверждено, и он остаётся за модулем. Мутация: ответы на
// команды не смотрятся → красный.
#[tokio::test]
async fn nat_b23_an_unconfirmed_removal_is_remembered() {
    let h = stand("vanished", "internet-only", &["PPPoE0", "OpkgTun0"], json!({"nat": false, "static": ["PPPoE0", "OpkgTun0"]})).await;
    let m = h.started().await;
    h.stand().gone = Some("OpkgTun0");
    assert_eq!(choose(&h, "none").await.0, 204);
    assert_eq!((told(&h).as_str(), placed(&h)), ("no static PPPoE0, no static OpkgTun0", json!(["OpkgTun0"])));
    assert_eq!(m.stop().await, exit::OK);
}
