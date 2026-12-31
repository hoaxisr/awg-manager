//! Набор доступа через ручки модуля; строки списка на роутере — тесты ядра (`ndms/acl`).

use awgm_proto::exit;
use awgm_proto::log::take_lines;
use serde_json::{Value, json};

use crate::fixtures::{iface, ours, owned, server};
use crate::testrig::{Keenetic, ONE, PEERS, SERVER, laptop, settings};

const HOME: &str = "10.8.0.0/24→192.168.1.0/24";

/// Сервер с сегментами `segments` и клиентом; на роутере два моста с подсетью и один без.
async fn stand(name: &str, segments: &[&str]) -> Keenetic {
    let mut record = server();
    record["lanSegments"] = json!(segments);
    let bridge = |id: &str, address: &str| iface(id, "Bridge", "", address, "255.255.255.0");
    let ifaces = vec![
        ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"),
        bridge("Bridge0", "192.168.1.1"),
        bridge("Bridge1", "192.168.2.1"),
        iface("Bridge2", "Bridge", "", "", ""),
        iface("Wireguard5", "Wireguard", "", "10.99.0.1", "255.255.255.0"),
    ];
    let h = Keenetic::new(name, ifaces).await.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    h.stand().peers.insert("Wireguard2".into(), vec![laptop("PEER-PUBLIC", "10.8.0.2")]);
    h
}

async fn put(h: &Keenetic, path: &str, changes: Value) -> (u16, Value) {
    let mut body = if path == SERVER { settings(&h.file()["servers"][0]) } else { json!({}) };
    body.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
    h.rig.call("PUT", path, &body.to_string()).await
}

/// Пары на вход, за `|` — на выход.
fn pairs(set: &Value) -> String {
    let one = |p: &Value| format!("{}→{}", p["from"].as_str().unwrap(), p["to"].as_str().unwrap());
    let side = |v: &Value| v.as_array().into_iter().flatten().map(one).collect::<Vec<_>>().join(" ");
    let (to_home, to_clients) = (side(&set["permit"]), side(&set["permitOut"]));
    if to_clients.is_empty() { to_home } else { format!("{to_home} | {to_clients}").trim_start().to_owned() }
}

/// Команды по порядку: набор доступа — парами, прочие — видом.
fn told(h: &Keenetic) -> Vec<String> {
    let one = |w: String| match w.strip_prefix("PUT /ndms/interfaces/Wireguard2/acl ") {
        Some(set) => format!("acl {}", pairs(&serde_json::from_str(set).unwrap())).trim_end().to_owned(),
        None => {
            let what = ["route", "allow-ips", "peer", "address", "mtu"].into_iter().find(|p| w.contains(&format!("\"{p}\""))).unwrap();
            format!("{what}{}", if w.contains(r#""no":true"#) { "-" } else { "" })
        }
    };
    h.writes().into_iter().map(one).collect()
}

fn stands(h: &Keenetic) -> String {
    h.stand().acl.get("Wireguard2").map(pairs).unwrap_or_default()
}

// B24: выбранные сегменты — полным набором пар; смена подсети пересчитывает его; снятые — пустой набор; набор не
// изменился — запроса нет. Мутации: подсеть сервера или сегмент потеряны; пересчёт только по сегментам; пустой
// набор не посылается; посылается всегда: красный.
#[tokio::test]
async fn acl_b24_the_whole_set_goes_to_the_core() {
    let h = stand("set", &[]).await;
    let m = h.started().await;
    let (two, one) = (format!("acl {HOME} 10.8.0.0/24→192.168.2.0/24"), format!("acl {HOME}"));
    for (change, want) in [
        (json!({"lanSegments": ["Bridge1", "Bridge0"]}), vec![two.as_str()]),
        (json!({"lanSegments": ["Bridge0"]}), vec![&one]),
        (json!({"mtu": 1400}), vec!["mtu"]),
        (json!({"prefix": 23, "reissue": true}), vec!["acl 10.8.0.0/23→192.168.1.0/24", "address"]),
        (json!({"lanSegments": []}), vec!["acl"]),
        (json!({"prefix": 24, "reissue": true}), vec!["address"]),
    ] {
        let before = h.writes().len();
        assert_eq!(put(&h, SERVER, change.clone()).await, (204, Value::Null), "{change}");
        assert_eq!(told(&h)[before..], want, "{change}");
        for (field, value) in change.as_object().unwrap().iter().filter(|(f, _)| *f != "reissue") {
            assert_eq!(h.file()["servers"][0][field], *value);
        }
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B24: неизвестный сегмент, не-мост и мост без подсети — отказ без команд; выбранный раньше и пропавший остальным
// не мешает и назван в журнале. Мутации: `missing` не смотрится; тип не сверяется; пропавший — отказ: красный.
#[tokio::test]
async fn acl_b24_only_segments_of_the_router() {
    let h = stand("unknown", &["Bridge9", "Bridge0"]).await;
    let m = h.started().await;
    for wrong in ["Bridge7", "Bridge2", "Wireguard5"] {
        let (status, answer) = put(&h, SERVER, json!({"lanSegments": [wrong]})).await;
        assert!(status == 400 && answer["message"].as_str().unwrap().contains(wrong), "{answer}");
    }
    assert_eq!(told(&h), [""; 0]);
    take_lines();
    assert_eq!(put(&h, SERVER, json!({"lanSegments": ["Bridge9", "Bridge1"]})).await.0, 204);
    assert_eq!(told(&h), ["acl 10.8.0.0/24→192.168.2.0/24"]);
    assert!(take_lines().iter().any(|l| l.starts_with("W ") && l.contains("Bridge9")));
    assert_eq!(m.stop().await, exit::OK);
}

// B39, B41: сети за клиентами — в общем наборе: у нового клиента, при правке и без них после удаления; шаг — после
// маршрутов, при удалении — первым. Мутации: сети клиентов не в наборе; шаг раньше маршрутов; `recount` снят или
// считает удаляемого; правка без сетей шлёт набор: красный.
#[tokio::test]
async fn acl_b39_nets_behind_clients_are_permitted() {
    let h = stand("nets", &["Bridge0"]).await;
    let m = h.started().await;
    assert_eq!(put(&h, ONE, json!({"remoteSubnets": ["192.168.77.0/24"]})).await.0, 204);
    let first = format!("acl {HOME} 192.168.77.0/24→192.168.1.0/24");
    assert_eq!(told(&h), ["allow-ips", "route", &first]);
    assert_eq!(put(&h, ONE, json!({"name": "Ноут", "remoteSubnets": ["192.168.77.0/24"]})).await.0, 204);
    assert_eq!(told(&h)[3..], ["peer"]);
    let (status, added) = h.rig.call("POST", PEERS, r#"{"name":"Дача","remoteSubnets":["192.168.78.0/24"]}"#).await;
    assert_eq!(status, 201, "{added}");
    let both = format!("{first} 192.168.78.0/24→192.168.1.0/24");
    assert_eq!(told(&h)[4..], ["allow-ips", "allow-ips", "route", &both]);
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 204);
    let left = format!("acl {HOME} 192.168.78.0/24→192.168.1.0/24");
    assert_eq!(told(&h)[8..], [left.as_str(), "route-", "peer-"]);
    // Сетей за клиентом нет — набор тот же.
    let (_, plain) = h.rig.call("POST", PEERS, r#"{"name":"Телефон"}"#).await;
    assert_eq!(h.rig.call("DELETE", &format!("{PEERS}/{}", plain["id"].as_str().unwrap()), "").await.0, 204);
    assert_eq!(told(&h)[11..], ["allow-ips", "peer-"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B40: отказ набора возвращает маршруты и сети; сам набор — первым и только если до него дошло. 403 (список
// привязан и к чужому интерфейсу) — не дошло. Мутации: набор не возвращается; возвращается всегда; откат в прямом
// порядке; набор `before` — с новыми сетями: красный.
#[tokio::test]
async fn acl_b40_a_refused_set_rolls_back() {
    for (refusal, returned, state) in [(502, true, "running"), (504, true, "mismatch"), (403, false, "running")] {
        let h = stand("refused", &["Bridge0"]).await;
        h.stand().acl.insert("Wireguard2".into(), json!({"permit": [{"from": "10.8.0.0/24", "to": "192.168.1.0/24"}]}));
        let m = h.started().await;
        let file = h.file();
        // Отвергнут новый набор; прежний роутер берёт.
        h.stand().refuse = vec![("192.168.77.0/24", refusal)];
        let (status, answer) = put(&h, ONE, json!({"remoteSubnets": ["192.168.77.0/24"]})).await;
        assert_eq!((status, answer["details"]["step"].as_str()), (refusal, Some("acl")), "{answer}");
        let back = returned.then(|| format!("acl {HOME}"));
        let back: Vec<_> = back.into_iter().chain(["route-".to_owned(), "allow-ips-".into()]).collect();
        assert_eq!(told(&h)[3..], back, "{refusal}");
        assert_eq!((h.file(), stands(&h).as_str()), (file, HOME));
        assert_eq!(h.rig.call("GET", SERVER, "").await.1["state"], state, "{refusal}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B40, B25: откат набора не удался — отметка; следующее сохранение тех же сетей посылает набор, хотя запись его не
// меняет. Мутация: `doubt` не смотрится → красный.
#[tokio::test]
async fn acl_b40_a_doubtful_set_is_sent_again() {
    let h = stand("doubt", &["Bridge0"]).await;
    let m = h.started().await;
    h.stand().refuse = vec![("/acl", 504)];
    assert_eq!(put(&h, ONE, json!({"remoteSubnets": ["192.168.77.0/24"]})).await.0, 504);
    h.stand().refuse.clear();
    h.stand().acl.insert("Wireguard2".into(), json!({"permit": []}));
    assert_eq!(put(&h, ONE, json!({"remoteSubnets": []})).await.0, 204);
    assert_eq!(stands(&h), HOME);
    h.stand().acl.clear();
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 204);
    assert_eq!(stands(&h), HOME);
    assert_eq!(m.stop().await, exit::OK);
}

// B41, B5: набор при удалении клиента не взят — клиент и запись на месте, маршруты не тронуты. Мутация: отказ
// `recount` не останавливает удаление → красный.
#[tokio::test]
async fn acl_b41_a_refused_set_keeps_the_client() {
    let h = stand("kept", &["Bridge0"]).await;
    let m = h.started().await;
    assert_eq!(put(&h, ONE, json!({"remoteSubnets": ["192.168.77.0/24"]})).await.0, 204);
    let (file, sent) = (h.file(), h.writes().len());
    for (refusal, state) in [(403, "running"), (502, "mismatch")] {
        h.stand().refuse = vec![("/acl", refusal)];
        let (status, answer) = h.rig.call("DELETE", ONE, "").await;
        assert_eq!((status, answer["details"]["step"].as_str()), (refusal, Some("acl")), "{answer}");
        assert_eq!(h.rig.call("GET", SERVER, "").await.1["state"], state);
    }
    assert_eq!((h.file(), h.writes().len()), (file, sent + 2));
    assert_eq!(m.stop().await, exit::OK);
}

// B24: больше пар, чем берёт ядро, — отказ до первой команды. Мутации: предел не смотрится; `>=`: красный.
#[tokio::test]
async fn acl_b24_too_many_pairs() {
    let h = stand("limit", &["Bridge0", "Bridge1"]).await;
    let m = h.started().await;
    let nets = |n: usize| json!({"remoteSubnets": (0..n).map(|i| format!("172.20.{i}.0/24")).collect::<Vec<_>>()});
    let (status, answer) = put(&h, ONE, nets(32)).await;
    assert!(status == 400 && answer["message"].as_str().unwrap().contains("66"), "{answer}");
    assert_eq!(told(&h), [""; 0]);
    assert_eq!(put(&h, ONE, nets(31)).await.0, 204);
    assert_eq!(m.stop().await, exit::OK);
}

// B24: в карточке — списки, которые привязал человек: на вход и не штатный; не прочитались — поля нет. Мутации:
// штатный список чужой; направление не смотрится; отказ чтения — пустой список: красный.
#[tokio::test]
async fn acl_b24_the_card_names_foreign_lists() {
    let h = stand("foreign", &[]).await;
    let bound = |acl: &str, direction: &str| json!({"acl": acl, "direction": direction});
    let groups = json!([bound("_WEBADMIN_Wireguard2", "in"), bound("GUESTS", "in"), bound("LIMITS", "out")]);
    h.stand().conf.insert("Wireguard2".into(), json!({"ip": {"access-group": groups}, "wireguard": {}}));
    let m = h.started().await;
    assert_eq!(h.rig.call("GET", SERVER, "").await.1["foreignAcl"], json!(["GUESTS"]));
    h.stand().refuse = vec![("show/rc/interface", 502)];
    let (status, card) = h.rig.call("GET", SERVER, "").await;
    assert_eq!((status, card.get("foreignAcl")), (200, None));
    assert_eq!(m.stop().await, exit::OK);
}

/// Пары на выход: из каждой `from` в каждую `to`.
fn cross(from: &[&str], to: &[&str]) -> String {
    from.iter().flat_map(|f| to.iter().map(move |t| format!("{f}→{t}"))).collect::<Vec<_>>().join(" ")
}

// B46: выключено у старого файла; включённое даёт выход {сегменты, подсеть, сети за клиентами} × {подсеть, сети за
// клиентами} при 0, 1 и 2 сегментах; повтор не шлёт ничего; выключение — набор без выхода. Мутации: выход без
// сегментов или без подсети сервера; сети за клиентом не в наборе; переключатель не пересчитывает набор; карточка
// или диагностика без поля: красный.
#[tokio::test]
async fn acl_b46_access_to_clients() {
    let h = stand("clients", &[]).await;
    let m = h.started().await;
    assert_eq!(h.rig.call("GET", SERVER, "").await.1["clientsAccess"], json!(false));
    let (net, one, two) = ("10.8.0.0/24", "192.168.1.0/24", "192.168.2.0/24");
    for (change, want) in [
        (json!({"clientsAccess": true}), format!("acl | {}", cross(&[net], &[net]))),
        (json!({"lanSegments": ["Bridge0"]}), format!("acl {HOME} | {}", cross(&[net, one], &[net]))),
        (json!({"lanSegments": ["Bridge0", "Bridge1"]}), format!("acl {HOME} {net}→{two} | {}", cross(&[net, one, two], &[net]))),
    ] {
        let before = h.writes().len();
        assert_eq!(put(&h, SERVER, change.clone()).await, (204, Value::Null), "{change}");
        assert_eq!(told(&h)[before..], [want], "{change}");
    }
    assert_eq!(h.file()["servers"][0]["clientsAccess"], json!(true));
    assert_eq!(h.rig.call("GET", SERVER, "").await.1["clientsAccess"], json!(true));
    let before = h.writes().len();
    assert_eq!(put(&h, SERVER, json!({})).await.0, 204);
    assert_eq!(h.writes().len(), before, "повтор");
    assert_eq!(put(&h, SERVER, json!({"clientsAccess": false, "lanSegments": ["Bridge0"]})).await.0, 204);
    assert_eq!(told(&h)[before..], [format!("acl {HOME}")]);
    assert!(h.file()["servers"][0].get("clientsAccess").is_none());
    assert_eq!(m.stop().await, exit::OK);
}

// B46: без сегментов сети за клиентом всё равно в наборе, и удаление клиента их из него убирает. Мутации: набор
// при пустых сегментах не считается в правке клиента или в удалении: красный.
#[tokio::test]
async fn acl_b46_nets_without_segments() {
    let h = stand("lonely", &[]).await;
    let m = h.started().await;
    assert_eq!(put(&h, SERVER, json!({"clientsAccess": true})).await.0, 204);
    assert_eq!(put(&h, ONE, json!({"remoteSubnets": ["192.168.77.0/24"]})).await.0, 204);
    let both = ["10.8.0.0/24", "192.168.77.0/24"];
    assert_eq!(told(&h)[1..], ["allow-ips", "route", &format!("acl | {}", cross(&both, &both))]);
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 204);
    assert_eq!(told(&h)[4..], [format!("acl | {}", cross(&both[..1], &both[..1])).as_str(), "route-", "peer-"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B46: предел 64 и на выход — отказ до первой команды тем же кодом. Мутация: предел только на вход → красный.
#[tokio::test]
async fn acl_b46_too_many_pairs() {
    let h = stand("wide", &["Bridge0", "Bridge1"]).await;
    let m = h.started().await;
    assert_eq!(put(&h, SERVER, json!({"clientsAccess": true})).await.0, 204);
    let nets = |n: usize| json!({"remoteSubnets": (0..n).map(|i| format!("172.20.{i}.0/24")).collect::<Vec<_>>()});
    let before = h.writes().len();
    let (status, answer) = put(&h, ONE, nets(7)).await;
    assert!(status == 400 && answer["message"].as_str().unwrap().contains("80"), "{answer}");
    assert_eq!(h.writes().len(), before);
    assert_eq!(put(&h, ONE, nets(6)).await.0, 204);
    assert_eq!(m.stop().await, exit::OK);
}
