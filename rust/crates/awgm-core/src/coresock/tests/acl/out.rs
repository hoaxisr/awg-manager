//! Набор на выход (`permitOut`): свой список `AWGM_<интерфейс>`.

use super::*;

const P: &str = "/ndms/interfaces/Wireguard5/acl";
const A: &str = "10.8.0.0/24";
const HOME: &str = "192.168.1.0/24";

fn put_both(permit: &[(&str, &str)], out: &[(&str, &str)]) -> Value {
    let mut body = put_acl(permit);
    if !out.is_empty() {
        body["permitOut"] = put_acl(out)["permit"].clone();
    }
    body
}

/// Команды по порядку: строка — `<список>[-]`, прочее — текст `parse`.
fn told(f: &FakeNdms) -> Vec<String> {
    cmds(f)
        .iter()
        .map(|c| match c["parse"].as_str() {
            Some(p) => p.to_owned(),
            None => match c["access-list"].get(0) {
                Some(l) => format!("{}{}", l["acl"].as_str().unwrap(), if l["no"] == true { "-" } else { "" }),
                None => c.to_string(),
            },
        })
        .collect()
}

/// `acl_cx` с одной парой на вход и той же — на выход.
async fn both() -> Cx {
    let c = acl_cx().await;
    let (s, v) = c.call("PUT", P, "hello", put_both(&[(A, HOME)], &[(A, HOME)])).await;
    assert_eq!(s, 200, "{v}");
    c
}

fn lists(c: &Cx) -> Vec<String> {
    c.f.acl(|l, _| l.iter().map(|x| x["acl"].as_str().unwrap().to_owned()).collect())
}

// Строка на выход — в своём списке, не в списке на вход: та же пара стоит в обоих с разными метками. Порядок:
// строка → привязка → auto-delete. Повтор — ни команды. Мутации: out в список на вход; одна метка на оба
// направления; auto-delete раньше привязки или вовсе нет; привязка `in`: красный.
#[tokio::test]
async fn coresock_acl_out_own_list_in_order() {
    let c = acl_cx().await;
    let body = put_both(&[(A, HOME)], &[(A, HOME)]);
    let (s, v) = c.call("PUT", P, "hello", body.clone()).await;
    assert_eq!((s, &v), (200, &body), "{v}");
    let want = ["USER", "AWGM_Wireguard5", "interface Wireguard5 ip access-group AWGM_Wireguard5 out", "access-list AWGM_Wireguard5 auto-delete"];
    assert_eq!(told(&c.f), want);
    let descs: Vec<_> = acl_cmds(&c.f).into_iter().map(|x| x.3).collect();
    assert!(descs[0].contains("/acl-") && descs[1].contains("/aco-"), "{descs:?}");
    c.f.clear();
    let (s, v) = c.call("PUT", P, "hello", body.clone()).await;
    assert_eq!((s, &v, told(&c.f)), (200, &body, vec![]));
}

// Нет `permitOut` — набор пустой: снимается всё своё на выходе, отвязка уносит список; вход цел. Мутации: пустой
// набор не чистит выход; `acl_drop` без деления по направлениям (снял бы и вход); нет отвязки: красный.
#[tokio::test]
async fn coresock_acl_out_empty_set_removes_the_list() {
    let c = both().await;
    c.f.clear();
    let (s, v) = c.call("PUT", P, "hello", put_acl(&[(A, HOME)])).await;
    assert_eq!((s, &v), (200, &put_acl(&[(A, HOME)])), "{v}");
    assert_eq!(told(&c.f), ["AWGM_Wireguard5-", "interface Wireguard5 no ip access-group AWGM_Wireguard5 out"]);
    assert_eq!(lists(&c), ["USER", "USER", "USER"]);
    c.f.acl_out(|b, heads| assert!(b.is_empty() && heads.is_empty()));
    c.f.clear();
    assert_eq!(c.call("PUT", P, "hello", put_acl(&[(A, HOME)])).await.0, 200);
    assert_eq!(told(&c.f), Vec::<String>::new());
}

// Оборвалось после привязки: повтор доводит `auto-delete`; без него пустой список после отвязки снимается по
// имени. Мутации: `auto-delete` только вместе с привязкой; нет `no access-list`: красный.
#[tokio::test]
async fn coresock_acl_out_without_auto_delete() {
    let c = both().await;
    c.f.acl_out(|_, heads| heads.insert("AWGM_Wireguard5".into(), false));
    c.f.clear();
    c.f.rule("auto-delete", Reply::Status("boom"));
    let body = put_both(&[(A, HOME)], &[(A, HOME)]);
    assert_eq!(c.call("PUT", P, "hello", body.clone()).await.0, 502);
    assert_eq!(told(&c.f), ["access-list AWGM_Wireguard5 auto-delete"]);
    c.f.clear_rules();
    c.f.clear();
    assert_eq!(c.call("PUT", P, "hello", put_acl(&[(A, HOME)])).await.0, 200);
    let gone = ["AWGM_Wireguard5-", "interface Wireguard5 no ip access-group AWGM_Wireguard5 out", "no access-list AWGM_Wireguard5"];
    assert_eq!(told(&c.f), gone);
    c.f.acl_out(|_, heads| assert!(heads.is_empty()));
}

// Чужая строка и строка, которую человек переписал, держат список и привязку, W в журнал. Мутации: список
// снимается вместе с чужими строками; без W: красный.
#[tokio::test]
async fn coresock_acl_out_foreign_line_keeps_the_list() {
    for edited in [false, true] {
        let c = both().await;
        c.f.acl(|l, _| match edited {
            false => l.push(awgm_devkit::port_line("AWGM_Wireguard5", "other", 80)),
            true => l.iter_mut().filter(|x| x["acl"] == "AWGM_Wireguard5").for_each(|x| x["source-mask"] = json!("255.255.0.0")),
        });
        c.f.clear();
        crate::log::take_lines();
        assert_eq!(c.call("PUT", P, "hello", put_acl(&[(A, HOME)])).await.0, 200);
        assert_eq!(told(&c.f).len(), usize::from(!edited), "{:?}", told(&c.f));
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("AWGM_Wireguard5")), "{edited}");
        assert!(lists(&c).contains(&"AWGM_Wireguard5".to_owned()));
        c.f.acl_out(|b, _| assert_eq!(b.len(), 1));
    }
}

// Снятие интерфейса и уход модуля убирают строки выхода и сам список, даже без `auto-delete`. Мутации: список не
// снимается; `remove_labeled` выход не трогает: красный.
#[tokio::test]
async fn coresock_acl_out_goes_with_the_interface() {
    for whole_module in [false, true] {
        let c = both().await;
        c.f.acl_out(|_, heads| heads.insert("AWGM_Wireguard5".into(), false));
        c.f.clear();
        match whole_module {
            false => assert_eq!(c.call("DELETE", "/ndms/interfaces/Wireguard5", "hello", Value::Null).await.0, 204),
            true => assert_eq!(c.w.ndms.remove_labeled(Some(&"hello".parse().unwrap())).await, Ok(vec!["Wireguard5".to_owned()])),
        }
        let sent = told(&c.f);
        assert!(sent.contains(&"AWGM_Wireguard5-".to_owned()) && sent.ends_with(&["no access-list AWGM_Wireguard5".to_owned()]), "{sent:?}");
        assert!(!lists(&c).contains(&"AWGM_Wireguard5".to_owned()));
        c.f.acl_out(|_, heads| assert!(heads.is_empty()));
    }
}

// Набор на выход проверяется как на вход, отказ называет поле; предел — на каждое поле свой. Мутации: поле не
// разбирается; предел общий: красный.
#[tokio::test]
async fn coresock_acl_out_validation() {
    let c = acl_cx().await;
    let (s, v) = c.call("PUT", P, "hello", put_both(&[], &[("10.8.0.1/24", HOME)])).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    assert!(v["message"].as_str().unwrap().contains("permitOut[0].from"), "{v}");
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    let nets: Vec<String> = (0..64).map(|i| format!("10.{i}.0.0/16")).collect();
    let many: Vec<_> = nets.iter().map(|n| (n.as_str(), HOME)).collect();
    let (s, v) = c.call("PUT", P, "hello", put_both(&many, &many)).await;
    assert_eq!(s, 200, "{v}");
}
