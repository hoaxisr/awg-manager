//! Тесты списков доступа интерфейсов модуля.

use super::*;

fn ssh() -> Value {
    json!({"acl": "USER", "index": "b1", "action": "permit", "protocol": "tcp", "source": "203.0.113.5", "source-mask": "255.255.255.255",
        "destination": "0.0.0.0", "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": "22", "description": "ssh"})
}

/// Свой интерфейс `Wireguard5` с привязанным списком `USER`, в нём правило SSH владельца и порт модуля.
async fn acl_cx() -> Cx {
    let c = cx().await;
    c.f.set_iface("Wireguard5", json!({"description": "srv [awgm:hello/srv-1]"}));
    c.f.acl(|l, b| {
        l.extend([ssh(), awgm_devkit::port_line("USER", "hello", 2053)]);
        b.push(("Wireguard5".into(), "USER".into()));
    });
    c
}

fn put_acl(pairs: &[(&str, &str)]) -> Value {
    json!({"permit": pairs.iter().map(|(f, t)| json!({"from": f, "to": t})).collect::<Vec<_>>()})
}

/// Команды списков доступа по порядку: (снятие, источник, назначение, описание, `index` есть).
fn acl_cmds(f: &FakeNdms) -> Vec<(bool, String, String, String, bool)> {
    let net = |o: &Value, a: &str, m: &str| format!("{}/{}", o[a].as_str().unwrap(), o[m].as_str().unwrap().parse::<std::net::Ipv4Addr>().unwrap().to_bits().count_ones());
    f.posts()
        .iter()
        .filter_map(|p| p["access-list"].get(0))
        .map(|o| (o["no"] == true, net(o, "source", "source-mask"), net(o, "destination", "destination-mask"), o["description"].as_str().unwrap_or_default().to_owned(), o.get("index").is_some()))
        .collect()
}

fn pair(no: bool, s: &str, d: &str) -> (bool, String, String) {
    (no, s.to_owned(), d.to_owned())
}

pub(super) fn short(v: Vec<(bool, String, String, String, bool)>) -> Vec<(bool, String, String)> {
    v.into_iter().map(|(n, s, d, _, _)| (n, s, d)).collect()
}

// Review Focus 1: правило SSH владельца и порт модуля целы. Мутация: снятие раньше добавления
// → красный (порядок команд).
#[tokio::test]
async fn coresock_acl_put_diff_order_and_repeat() {
    let c = acl_cx().await;
    let (a, b, d, home) = ("10.8.0.0/24", "10.9.0.0/16", "10.10.0.0/20", "192.168.1.0/24");
    let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home), (b, home)])).await;
    assert_eq!((s, &v), (200, &put_acl(&[(a, home), (b, home)])), "{v}");
    let sent = acl_cmds(&c.f);
    assert_eq!(short(sent.clone()), [pair(false, a, home), pair(false, b, home)]);
    assert!(sent.iter().all(|(.., desc, idx)| desc.starts_with("hello: доступ [awgm:hello/acl-") && desc.ends_with(']') && desc.len() < 256 && !idx), "{sent:?}");
    c.f.clear();
    // Набор меняется: добавление раньше снятия, строки SSH и порта на месте.
    let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(b, home), (d, home)])).await;
    assert_eq!(s, 200);
    assert_eq!(short(acl_cmds(&c.f)), [pair(false, d, home), pair(true, a, home)]);
    assert!(acl_cmds(&c.f).iter().all(|x| !x.4));
    // Повтор: ни одной команды записи.
    c.f.clear();
    let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(d, home), (b, home)])).await;
    assert_eq!((s, cmds(&c.f)), (200, Vec::<Value>::new()));
    // Пустой набор снимает всё своё и только своё.
    let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[])).await;
    assert_eq!((s, v), (200, put_acl(&[])));
    c.f.acl(|l, _| assert_eq!(*l, [ssh(), awgm_devkit::port_line("USER", "hello", 2053)]));
    assert!(acl_cmds(&c.f).iter().all(|x| x.0 && !x.4), "{:?}", acl_cmds(&c.f));
}

// Человек удалил строку — повторный PUT ставит; поправил описание — строка его: ни второй, ни
// снятия, W в журнал; переписал адреса при нашей метке — остаётся, ставится верная. Мутации:
// `acl_own` без сверки метки с адресами строки (любая метка модуля) → снята переписанная человеком;
// `Added::Foreign` без W → красный.
#[tokio::test]
async fn coresock_acl_human_edits_are_not_ours() {
    let c = acl_cx().await;
    let (a, b, home) = ("10.8.0.0/24", "10.9.0.0/16", "192.168.1.0/24");
    let put = async |p: &[(&str, &str)]| c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(p)).await.0;
    assert_eq!(put(&[(a, home), (b, home)]).await, 200);
    // Удалили `a`.
    c.f.acl(|l, _| drop(l.remove(2)));
    c.f.clear();
    assert_eq!(put(&[(a, home), (b, home)]).await, 200);
    assert_eq!(short(acl_cmds(&c.f)), [pair(false, a, home)]);
    // Поправили описание `b` (оно стоит где-то в списке): строка человека.
    let at = c.f.acl(|l, _| l.iter().position(|x| x["source"] == "10.9.0.0").unwrap());
    c.f.acl(|l, _| l[at]["description"] = json!("мой vpn"));
    c.f.clear();
    crate::log::take_lines();
    assert_eq!(put(&[(a, home), (b, home)]).await, 200);
    assert_eq!(acl_cmds(&c.f), []);
    assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("10.9.0.0/16")));
    assert_eq!(put(&[(a, home)]).await, 200);
    assert_eq!(acl_cmds(&c.f), [], "строка человека не снимается");
    // Переписали маску `a` при нашей метке: это правка человека — вторую не ставим, W, в ответ не входит.
    let at = c.f.acl(|l, _| l.iter().position(|x| x["source"] == "10.8.0.0").unwrap());
    c.f.acl(|l, _| l[at]["source-mask"] = json!("255.255.0.0"));
    crate::log::take_lines();
    let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home), ("10.7.0.0/16", home)])).await;
    assert_eq!((s, &v), (200, &put_acl(&[("10.7.0.0/16", home)])), "{v}");
    assert_eq!(short(acl_cmds(&c.f)), [pair(false, "10.7.0.0/16", home)], "остальные пары — как обычно");
    assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains(crate::ndms::acl::EDITED)));
    // Пару убрали из набора, а её строку человек правил: остаётся, W.
    c.f.clear();
    assert_eq!(put(&[]).await, 200);
    assert_eq!(c.f.acl(|l, _| l.iter().filter(|x| x["description"] != json!("мой vpn")).count()), 3, "ssh, порт, переписанная");
    assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains(crate::ndms::acl::EDITED)));
}

// I2. Удаление модуля снимает целые строки, а исправленную человеком оставляет; то же при снятии
// интерфейса. Мутации: ветка `acl_edited` в `purge` убрана / `acl_intact` всегда истинно → красный.
#[tokio::test]
async fn coresock_acl_purge_and_removal_keep_edited() {
    let c = acl_cx().await;
    let (a, b, home) = ("10.8.0.0/24", "10.9.0.0/16", "192.168.1.0/24");
    let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home), (b, home)])).await;
    assert_eq!(s, 200);
    let at = c.f.acl(|l, _| l.iter().position(|x| x["source"] == "10.8.0.0").unwrap());
    c.f.acl(|l, _| l[at]["source-mask"] = json!("255.255.255.255"));
    c.f.clear();
    crate::log::take_lines();
    c.ports.purge(Some(&"hello".parse().unwrap())).await.unwrap();
    // Порт модуля уходит тоже (`0.0.0.0/0`); исправленная строка — нет.
    assert_eq!(short(acl_cmds(&c.f)), [pair(true, "0.0.0.0/0", "0.0.0.0/0"), pair(true, b, home)]);
    assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains(crate::ndms::acl::EDITED)));
    c.f.clear();
    let (s, _) = c.call("DELETE", "/ndms/interfaces/Wireguard5", "hello", Value::Null).await;
    assert_eq!((s, acl_cmds(&c.f)), (204, vec![]));
    assert!(c.f.acl(|l, _| l.iter().any(|x| x["source"] == "10.8.0.0" && x["description"].as_str().unwrap_or("").contains("acl-"))));
}

// I3. Замок создания держится, пока интерфейсы модуля снимаются, а `PUT`, вставший за ним, видит
// интерфейс снятым: 404 и ни одной команды записи. Мутация: замок в `remove_labeled` отпущен
// после чтения списка → замок берётся посреди снятия, красный.
#[tokio::test]
async fn coresock_acl_put_behind_module_removal() {
    let c = acl_cx().await;
    c.f.rule(&forms::remove("Wireguard5").to_string(), Reply::Delay(Duration::from_millis(500), Box::new(Reply::Ok)));
    let n = c.w.ndms.clone();
    let rm = tokio::spawn(async move { n.remove_labeled(Some(&"hello".parse().unwrap())).await });
    within(c.f.wait_post(&forms::remove("Wireguard5"))).await;
    assert!(tokio::time::timeout(Duration::from_millis(100), c.w.ndms.creation_flight()).await.is_err(), "замок свободен посреди снятия");
    let core = c.core("hello");
    let put = tokio::spawn(async move { core.set_acl("Wireguard5", &AclSet { permit: vec![AclPair { from: "10.8.0.0/24".into(), to: "192.168.1.0/24".into() }] }).await });
    assert_eq!(within(rm).await.unwrap(), Ok(vec!["Wireguard5".to_owned()]));
    let e = within(put).await.unwrap().unwrap_err();
    assert!(matches!(e, CoreError::Api { status: 404, .. }), "{e:?}");
    assert_eq!(acl_cmds(&c.f), vec![]);
}

// I4. Список привязан ещё и к чужому интерфейсу — отказ без команд; к своему же — можно.
// Мутация: проверка убрана → 200 и строка в чужом списке, красный.
#[tokio::test]
async fn coresock_acl_shared_list_with_foreign_iface() {
    let c = acl_cx().await;
    let p = "/ndms/interfaces/Wireguard5/acl";
    c.f.set_iface("Wireguard7", json!({"description": "plain"}));
    c.f.acl(|_, b| b.push(("Wireguard7".into(), "USER".into())));
    let (s, v) = c.call("PUT", p, "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
    assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
    assert!(v["message"].as_str().unwrap().contains("USER") && v["message"].as_str().unwrap().contains("Wireguard7"), "{v}");
    assert_eq!(acl_cmds(&c.f), vec![]);
    c.f.set_iface("Wireguard7", json!({"description": "x [awgm:hello/srv-2]"}));
    let (s, v) = c.call("PUT", p, "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
    assert_eq!(s, 200, "{v}");
}

// R1. Список стал общим с чужим интерфейсом, а модуль отзывает разрешения: пустой набор проходит,
// своя строка снята, чужие целы; постановка по-прежнему отказ. Мутация: проверка `SharedList` вне
// `if writes` → 403 на пустой набор, красный.
#[tokio::test]
async fn coresock_acl_revoke_in_shared_list() {
    let c = acl_cx().await;
    let p = "/ndms/interfaces/Wireguard5/acl";
    let (a, home) = ("10.8.0.0/24", "192.168.1.0/24");
    assert_eq!(c.call("PUT", p, "hello", put_acl(&[(a, home)])).await.0, 200);
    c.f.set_iface("Wireguard7", json!({"description": "plain"}));
    c.f.acl(|_, b| b.push(("Wireguard7".into(), "USER".into())));
    c.f.clear();
    let (s, v) = c.call("PUT", p, "hello", put_acl(&[])).await;
    assert_eq!((s, &v), (200, &put_acl(&[])), "{v}");
    assert_eq!(short(acl_cmds(&c.f)), [pair(true, a, home)]);
    c.f.acl(|l, _| assert_eq!(*l, [ssh(), awgm_devkit::port_line("USER", "hello", 2053)]));
    c.f.clear();
    let (s, v) = c.call("PUT", p, "hello", put_acl(&[(a, home)])).await;
    assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
    assert_eq!(acl_cmds(&c.f), vec![]);
}

// R1. Непривязанный список с правилом человека: пустой набор проходит. Мутация: проверка вне
// `if writes` → 502 на пустой набор, красный.
#[tokio::test]
async fn coresock_acl_empty_set_in_unbound_foreign_list() {
    let c = cx().await;
    c.f.set_iface("Wireguard9", json!({"description": "[awgm:hello/srv-9]"}));
    c.f.acl(|l, _| l.push(awgm_devkit::port_line("_WEBADMIN_Wireguard9", "other", 80)));
    let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard9/acl", "hello", put_acl(&[])).await;
    assert_eq!((s, &v), (200, &put_acl(&[])), "{v}");
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
}

// R4. Привязка чужого интерфейса на выход тоже делает список общим; неразобранная привязка — отказ,
// а не «не общий». Мутации: `bound_groups` без `out` / ошибка чужого интерфейса пропущена → красный.
#[tokio::test]
async fn coresock_acl_shared_out_and_unparsed_foreign_binding() {
    let c = acl_cx().await;
    let p = "/ndms/interfaces/Wireguard5/acl";
    let one = put_acl(&[("10.8.0.0/24", "192.168.1.0/24")]);
    for (other, code, status) in [(r#"[{"acl":"USER","direction":"out"}]"#, "not_owned", 403), (r#"{"acl":"X"}"#, "", 0)] {
        let rc: &'static str = format!(r#"{{"Wireguard5":{{"ip":{{"access-group":[{{"acl":"USER","direction":"in"}}]}}}},"Wireguard7":{{"ip":{{"access-group":{other}}}}}}}"#).leak();
        c.f.clear_rules();
        c.f.get_rule("/rci/show/rc/interface/", Reply::Raw(rc));
        c.f.clear();
        let (s, v) = c.call("PUT", p, "hello", one.clone()).await;
        assert!(s != 200 && (status == 0 || s == status) && (code.is_empty() || err(&v) == code), "{other}: {s} {v}");
        assert!(v["message"].as_str().unwrap().contains("Wireguard7"), "{v}");
        assert_eq!(acl_cmds(&c.f), vec![], "{other}");
    }
}

// R3. Исправленная человеком строка в списке, не привязанном к интерфейсу, пару не блокирует.
// Мутация: поиск правки по всем спискам → пара пропущена, красный.
#[tokio::test]
async fn coresock_acl_edited_line_in_foreign_list_is_ignored() {
    let c = acl_cx().await;
    let p = "/ndms/interfaces/Wireguard5/acl";
    let (a, home) = ("10.8.0.0/24", "192.168.1.0/24");
    assert_eq!(c.call("PUT", p, "hello", put_acl(&[(a, home)])).await.0, 200);
    let at = c.f.acl(|l, _| l.iter().position(|x| x["source"] == "10.8.0.0").unwrap());
    c.f.acl(|l, _| {
        l[at]["acl"] = json!("OTHER");
        l[at]["source-mask"] = json!("255.255.0.0");
    });
    c.f.clear();
    let (s, v) = c.call("PUT", p, "hello", put_acl(&[(a, home)])).await;
    assert_eq!((s, &v), (200, &put_acl(&[(a, home)])), "{v}");
    assert_eq!(short(acl_cmds(&c.f)), [pair(false, a, home)]);
}

// M2. Свежий непривязанный список с правилом другого модуля — чужой: отказ без команд.
// Мутация: `is_none_or(m != module)` → `is_none()` → красный.
#[tokio::test]
async fn coresock_acl_unbound_list_with_other_module_rules() {
    let c = cx().await;
    c.f.set_iface("Wireguard9", json!({"description": "[awgm:hello/srv-9]"}));
    c.f.acl(|l, _| l.push(awgm_devkit::port_line("_WEBADMIN_Wireguard9", "other", 80)));
    let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard9/acl", "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
    assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
    assert_eq!(acl_cmds(&c.f), vec![]);
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
}

// M5. Интерфейс без списка: строка в `_WEBADMIN_<id>`, затем привязка; повтор — ни команды.
// Мутации: привязка не шлётся; строка после привязки → красный.
#[tokio::test]
async fn coresock_acl_fresh_iface_gets_default_list() {
    let c = cx().await;
    c.f.set_iface("Wireguard9", json!({"description": "[awgm:hello/srv-9]"}));
    let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard9/acl", "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
    assert_eq!(s, 200, "{v}");
    let sent = cmds(&c.f);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0]["access-list"][0]["acl"], "_WEBADMIN_Wireguard9");
    assert_eq!(sent[1], json!({"parse": "interface Wireguard9 ip access-group _WEBADMIN_Wireguard9 in"}));
    c.f.clear();
    let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard9/acl", "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
    assert_eq!((s, cmds(&c.f)), (200, vec![]));
}

// M4. Отказ NDMS на третьей паре: 502, поставленное остаётся, лишнее не снято; повтор доводит
// и только потом снимает. Мутации: снятие при отказе; повтор без чтения строк → красный.
#[tokio::test]
async fn coresock_acl_partial_failure_then_retry() {
    let c = acl_cx().await;
    let (x, a, b, d, home) = ("10.1.0.0/16", "10.8.0.0/24", "10.9.0.0/16", "10.10.0.0/20", "192.168.1.0/24");
    let p = "/ndms/interfaces/Wireguard5/acl";
    assert_eq!(c.call("PUT", p, "hello", put_acl(&[(x, home)])).await.0, 200);
    c.f.clear();
    c.f.rule(r#""source":"10.10.0.0""#, Reply::Status("boom"));
    let (s, v) = c.call("PUT", p, "hello", put_acl(&[(a, home), (b, home), (d, home)])).await;
    assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
    assert_eq!(short(acl_cmds(&c.f)), [pair(false, a, home), pair(false, b, home), pair(false, d, home)], "x не снят");
    c.f.clear_rules();
    c.f.clear();
    let (s, v) = c.call("PUT", p, "hello", put_acl(&[(a, home), (b, home), (d, home)])).await;
    assert_eq!((s, v), (200, put_acl(&[(a, home), (b, home), (d, home)])));
    assert_eq!(short(acl_cmds(&c.f)), [pair(false, d, home), pair(true, x, home)]);
}

// M3. Человек привязал свой список раньше прежнего: строка ставится в него, старая снимается.
// Мутация: `acl_drop` сравнивает правило без имени списка → старая остаётся, красный.
#[tokio::test]
async fn coresock_acl_list_rebound_by_human() {
    let c = acl_cx().await;
    let p = "/ndms/interfaces/Wireguard5/acl";
    let (a, home) = ("10.8.0.0/24", "192.168.1.0/24");
    assert_eq!(c.call("PUT", p, "hello", put_acl(&[(a, home)])).await.0, 200);
    c.f.acl(|_, b| b.insert(0, ("Wireguard5".into(), "MINE".into())));
    c.f.clear();
    assert_eq!(c.call("PUT", p, "hello", put_acl(&[(a, home)])).await.0, 200);
    assert_eq!(short(acl_cmds(&c.f)), [pair(false, a, home), pair(true, a, home)]);
    let lists = c.f.acl(|l, _| l.iter().filter(|x| x["source"] == "10.8.0.0").map(|x| x["acl"].as_str().unwrap().to_owned()).collect::<Vec<_>>());
    assert_eq!(lists, ["MINE"]);
}

// Мутации: без `from_cidr` (адрес с битами узла принят); `+24`, `024`; IPv6; `> ACL_MAX` → `>=`; повторы не
// сворачиваются → красный. До NDMS ничего не доходит.
#[tokio::test]
async fn coresock_acl_validation() {
    let c = acl_cx().await;
    let home = "192.168.1.0/24";
    let many: Vec<(String, String)> = (0..65).map(|i| (format!("10.{i}.0.0/16"), home.to_owned())).collect();
    let many: Vec<(&str, &str)> = many.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    for bad in [
        put_acl(&[("10.8.0.1/24", home)]),
        put_acl(&[(home, "10.8.0.1/24")]),
        put_acl(&[("10.8.0.0", home)]),
        put_acl(&[("10.8.0.0/33", home)]),
        put_acl(&[("fd00::/64", home)]),
        put_acl(&[("10.8.0.0/+24", home)]),
        put_acl(&[("10.8.0.0/024", home)]),
        put_acl(&[("10.8.0.0/", home)]),
        put_acl(&[("10.8.0.0/24", "fd00::/64")]),
        put_acl(&many),
        json!({"permit": [{"from": "10.8.0.0/24"}]}),
        json!({"permit": [], "x": 1}),
    ] {
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", bad.clone()).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{bad}: {v}");
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
    }
    let (_, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[("10.8.0.1/24", home)])).await;
    assert!(v["message"].as_str().unwrap().contains("10.8.0.0/24"), "{v}");
    let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&many[..64])).await;
    assert_eq!(s, 200, "{v}");
    c.f.clear();
    let dup = put_acl(&[("10.8.0.0/24", home), ("10.8.0.0/24", home), ("0.0.0.0/0", "0.0.0.0/0")]);
    let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", dup).await;
    assert_eq!((s, &v), (200, &put_acl(&[("10.8.0.0/24", home), ("0.0.0.0/0", "0.0.0.0/0")])));
    assert_eq!(short(acl_cmds(&c.f))[..2], [pair(false, "10.8.0.0/24", home), pair(false, "0.0.0.0/0", "0.0.0.0/0")]);
}

// Мутации: интерфейса нет → 400/200; чужой или без метки пропущен; `NotOpen` не отказ → красный.
// NDMS не знает интерфейс — ничего не уходит.
#[tokio::test]
async fn coresock_acl_refusals() {
    let c = acl_cx().await;
    c.f.set_iface("Wireguard6", json!({"description": "x [awgm:other/s]"}));
    c.f.set_iface("Wireguard7", json!({"description": "plain"}));
    let p = |id: &str| format!("/ndms/interfaces/{id}/acl");
    let (s, v) = c.call("PUT", &p("Wireguard9"), "hello", put_acl(&[])).await;
    assert_eq!((s, err(&v)), (404, "not_found"), "{v}");
    assert!(v["message"].as_str().unwrap().contains("интерфейс не известен роутеру: список доступа на него не поставить"), "{v}");
    for id in ["Wireguard6", "Wireguard7"] {
        let (s, v) = c.call("PUT", &p(id), "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
        assert_eq!((s, err(&v)), (403, "not_owned"), "{id}: {v}");
    }
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    // Список без привязки с чужим правилом: оно начало бы действовать — отказ, ничего не снято.
    c.f.set_iface("Wireguard8", json!({"description": "[awgm:hello/srv-2]"}));
    c.f.acl(|l, _| l.push(json!({"acl": "_WEBADMIN_Wireguard8", "action": "permit", "protocol": "ip", "source": "0.0.0.0", "source-mask": "0.0.0.0", "destination": "0.0.0.0", "destination-mask": "0.0.0.0", "description": "mine"})));
    let (s, v) = c.call("PUT", &p("Wireguard8"), "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
    assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    let (s, v) = c.call("PUT", &p("Wireguard5"), "other", put_acl(&[])).await;
    assert_eq!((s, err(&v)), (403, "capability_missing"), "{v}");
}

// Мутации: убрать `creation_flight` из `set_acl` или из `remove_guest` → ручка отвечает при удержанном замке, красный.
#[tokio::test]
async fn coresock_acl_waits_creation_flight() {
    let c = acl_cx().await;
    let flight = c.w.ndms.creation_flight().await;
    let core = c.core("hello");
    let set = AclSet { permit: vec![AclPair { from: "10.8.0.0/24".into(), to: "192.168.1.0/24".into() }] };
    let task = tokio::spawn(async move { core.set_acl("Wireguard5", &set).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!((task.is_finished(), acl_cmds(&c.f)), (false, vec![]));
    drop(flight);
    within(task).await.unwrap().unwrap();
    assert_eq!(acl_cmds(&c.f).len(), 1);
    // Снятие интерфейса — под тем же замком.
    let flight = c.w.ndms.creation_flight().await;
    let core = c.core("hello");
    let task = tokio::spawn(async move { core.ndms_delete_iface("Wireguard5").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!task.is_finished());
    drop(flight);
    within(task).await.unwrap().unwrap();
}

// Снятие интерфейса: остатки строк снимаются по одной, ни `index`, ни списка целиком; повтор по
// уже снятому интерфейсу доводит. Мутации: `acl_leftovers` не зовётся → строки остались;
// снятие по `index` → правило SSH исчезло; без ветки `Absent` → остаток после повтора.
#[tokio::test]
async fn coresock_acl_leftovers_removed_with_iface() {
    let c = acl_cx().await;
    let (a, b, home) = ("10.8.0.0/24", "10.9.0.0/16", "192.168.1.0/24");
    let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home), (b, home)])).await;
    assert_eq!(s, 200);
    c.f.clear();
    let (s, _) = c.call("DELETE", "/ndms/interfaces/Wireguard5", "hello", Value::Null).await;
    assert_eq!(s, 204);
    let sent = acl_cmds(&c.f);
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|x| x.0 && !x.4), "{sent:?}");
    assert!(!cmds(&c.f).iter().any(|p| p.to_string().contains("\"index\"")));
    c.f.acl(|l, _| assert_eq!(*l, [ssh(), awgm_devkit::port_line("USER", "hello", 2053)]));
    // Интерфейса уже нет, а строка осталась от оборванного снятия: повторный DELETE её снимает.
    let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[])).await;
    assert_eq!(s, 404);
    c.f.set_iface("Wireguard5", json!({"description": "srv [awgm:hello/srv-1]"}));
    let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home)])).await;
    assert_eq!(s, 200);
    c.f.drop_iface("Wireguard5");
    c.f.clear();
    let (s, _) = c.call("DELETE", "/ndms/interfaces/Wireguard5", "hello", Value::Null).await;
    assert_eq!((s, acl_cmds(&c.f).len()), (204, 1));
    c.f.acl(|l, _| assert_eq!(*l, [ssh(), awgm_devkit::port_line("USER", "hello", 2053)]));
    // Чужой интерфейс — отказ, строки целы.
    c.f.set_iface("Wireguard6", json!({"description": "[awgm:other/s]"}));
    c.f.clear();
    let (s, _) = c.call("DELETE", "/ndms/interfaces/Wireguard6", "hello", Value::Null).await;
    assert_eq!((s, acl_cmds(&c.f)), (403, vec![]));
}
