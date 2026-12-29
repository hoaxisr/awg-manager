use super::*;
use crate::ndms::facade::{self, NdmsConfig};
use crate::ndms::hooks::SpoolLock;
use crate::ndms::transport::RciConfig;
use crate::testutil::{FakeNdms, Reply, Spool, TmpDir};
use std::sync::Arc;

const DESC: &str = "hello: порт 2053 [awgm:hello/port-tcp-2053]";
/// Привязок у PPPoE0 нет, список в другую сторону — не наш случай.
const RC_FREE: &str = r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"OUT","direction":"out"}]}},"Bridge0":{}}"#;
const RC_BOUND: &str = r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"OUT","direction":"out"},{"acl":"USER","direction":"in"},{"acl":"_WEBADMIN_PPPoE0","direction":"in"}]}}}"#;
/// Форма ответа — стенд KN-1810, 5.02.C.2: правила пользователя (второе — с портом источника,
/// третье — без порта), свойство списка.
const LINES: &str = r#"[
        {"acl":"USER","auto-delete":true},
        {"acl":"USER","index":"b1","action":"permit","protocol":"tcp","source":"203.0.113.5","source-mask":"255.255.255.255","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"22","description":"ssh"},
        {"acl":"USER","index":"b0","action":"permit","protocol":"tcp","source":"203.0.113.5","source-mask":"255.255.255.255","destination":"0.0.0.0","destination-mask":"0.0.0.0","description":"home-ssh"},
        {"acl":"USER","index":"b2","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","src-port-operator":"eq","source-port":"2053"}
    ]"#;
const OURS: &str = r#"[{"acl":"_WEBADMIN_PPPoE0","index":"b3","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"2053","description":"hello: порт 2053 [awgm:hello/port-tcp-2053]"}]"#;
/// То же правило, поставленное человеком.
const THEIRS: &str = r#"[{"acl":"_WEBADMIN_PPPoE0","index":"b3","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"2053","description":"mine"}]"#;

fn port(n: u16) -> Rule {
    Rule { proto: RuleProto::Tcp(NonZeroU16::new(n).unwrap()), src: Ipv4Net::ANY, dst: Ipv4Net::ANY, description: DESC.into() }
}

/// Тело постановки порта 2053 — дословно из описания поведения.
fn permit_body(acl: &str) -> Value {
    json!({"access-list": [{"acl": acl, "action": "permit", "protocol": "tcp", "source": "0.0.0.0", "source-mask": "0.0.0.0",
        "destination": "0.0.0.0", "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": "2053", "description": DESC}]})
}

fn remove_body(acl: &str) -> Value {
    json!({"access-list": [{"no": true, "acl": acl, "action": "permit", "protocol": "tcp", "source": "0.0.0.0", "source-mask": "0.0.0.0",
        "destination": "0.0.0.0", "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": "2053"}]})
}

fn bind_body() -> Value {
    json!({"parse": "interface PPPoE0 ip access-group _WEBADMIN_PPPoE0 in"})
}

struct Chan {
    f: FakeNdms,
    n: Ndms,
    _d: (TmpDir, Spool),
}

async fn chan(rc: &'static str, lines: &'static str) -> Chan {
    let f = FakeNdms::start("{}").await;
    let (d, sp) = (TmpDir::new("acl"), Spool::new());
    let n = facade::connect(NdmsConfig {
        rci: RciConfig { addr: f.addr(), ..RciConfig::router() },
        bus_socket: d.join("no-bus.sock"),
        spool: Arc::new(SpoolLock::take(sp.dir().to_owned()).unwrap()),
        ndm_dir: d.join("ndm"),
        sysfs: d.join("sysfs"),
        uptime: || None,
    });
    let c = Chan { f, n, _d: (d, sp) };
    c.answer(rc, lines);
    c
}

impl Chan {
    /// Что роутер отвечает на чтения; правила записи сняты, принятые запросы забыты.
    fn answer(&self, rc: &'static str, lines: &'static str) {
        self.f.clear_rules();
        self.f.clear();
        self.f.get_rule("/rci/show/rc/interface/", Reply::Raw(rc));
        self.f.get_rule("/rci/show/rc/access-list", Reply::Raw(lines));
        // Команды фейк сверяет со своими строками.
        self.f.acl(|l, _| *l = serde_json::from_str(lines).unwrap_or_default());
    }

    /// Порт 2053 на PPPoE0 по свежему чтению.
    async fn add(&self) -> Result<Added, WriteError> {
        let mut seen = self.n.acl_lists().await?;
        self.n.acl_add("PPPoE0", &port(2053), &mut seen).await
    }

    async fn bound(&self, iface: &str) -> Result<Vec<String>, String> {
        self.n.acl_lists().await.unwrap().bound_in(iface)
    }

    /// Команды записи по порядку, без сохранения настроек.
    fn sent(&self) -> Vec<Value> {
        self.f.posts().into_iter().filter(|p| !awgm_devkit::is_save(p)).collect()
    }
}

// Мутации: `index` или `description` в `remove`; порт числом; `eq` не ставится → красный.
#[test]
fn acl_bodies_exact() {
    assert_eq!(permit("X", &port(2053)), permit_body("X"));
    assert_eq!(remove("X", &port(2053)), remove_body("X"));
    let net = |a: &str, m: &str| Ipv4Net::new(a.parse().unwrap(), m.parse().unwrap()).unwrap();
    let r = Rule {
        proto: RuleProto::Ip,
        src: net("10.8.0.0", "255.255.255.0"),
        dst: net("192.168.1.0", "255.255.255.0"),
        description: "d".into(),
    };
    assert_eq!(
        permit("Y", &r),
        json!({"access-list": [{"acl": "Y", "action": "permit", "protocol": "ip", "source": "10.8.0.0", "source-mask": "255.255.255.0",
            "destination": "192.168.1.0", "destination-mask": "255.255.255.0", "description": "d"}]})
    );
}

// Мутации: без проверки непрерывности маски / битов узла → красный.
#[test]
fn acl_net_canonical_only() {
    let net = |a: &str, m: &str| Ipv4Net::new(a.parse().unwrap(), m.parse().unwrap());
    assert_eq!(net("0.0.0.0", "0.0.0.0"), Some(Ipv4Net::ANY));
    assert!(net("10.8.0.0", "255.255.255.0").is_some() && net("10.8.0.1", "255.255.255.255").is_some());
    assert_eq!(net("10.8.0.1", "255.255.255.0"), None);
    assert_eq!(net("10.0.0.0", "255.0.255.0"), None);
}

// Мутации: `deny`, порт источника или лишний ключ считаются понятными; чужая строка
// выбрасывается; список без массива — «пусто» → красный.
#[test]
fn acl_parse_keeps_foreign_lines() {
    let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
    let ssh = Rule {
        src: Ipv4Net::new("203.0.113.5".parse().unwrap(), "255.255.255.255".parse().unwrap()).unwrap(),
        description: "ssh".into(),
        ..port(22)
    };
    let other = |d: &str| Line::Other { description: d.into() };
    assert_eq!(parse(&v(LINES)).unwrap(), [("USER".to_owned(), Line::Known(ssh)), ("USER".to_owned(), other("home-ssh")), ("USER".to_owned(), other(""))]);
    assert_eq!(parse(&v(OURS)).unwrap(), [("_WEBADMIN_PPPoE0".to_owned(), Line::Known(port(2053)))]);
    for (k, x) in [
        ("action", json!("deny")),
        ("protocol", json!("icmp")),
        ("dst-port-operator", json!("lt")),
        ("destination-port", json!("0")),
        ("source-mask", json!("0.0.0.255")),
        ("schedule", json!("night")),
        ("auto-delete", json!(true)),
    ] {
        let mut l = v(OURS);
        l[0][k] = x;
        let got = parse(&l).unwrap();
        assert_eq!(got, [("_WEBADMIN_PPPoE0".to_owned(), other(DESC))], "{k}");
        assert_eq!(got[0].1.description(), DESC);
    }
    assert_eq!(parse(&json!({})).unwrap(), []);
    for bad in [json!({"acl": "X"}), json!("x"), json!(null), json!(["x"]), json!([{"index": "b1"}])] {
        assert!(parse(&bad).is_err(), "{bad}");
    }
}

// Мутации: обратный порядок; без проверки направления; нет интерфейса или форма
// незнакома — «не привязан» → красный.
#[tokio::test]
async fn acl_bound_in_inbound_in_order() {
    let c = chan(RC_BOUND, "[]").await;
    assert_eq!(c.bound("PPPoE0").await.unwrap(), ["USER", "_WEBADMIN_PPPoE0"]);
    assert!(c.bound("PPPoE1").await.unwrap_err().contains("PPPoE1"));
    c.answer(RC_FREE, "[]");
    assert_eq!(c.bound("PPPoE0").await.unwrap(), Vec::<String>::new());
    assert_eq!(c.bound("Bridge0").await.unwrap(), Vec::<String>::new());
    for bad in [r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"X"}]}}}"#, r#"{"PPPoE0":{"ip":{"access-group":{"acl":"X"}}}}"#] {
        c.answer(bad, "[]");
        assert!(c.bound("PPPoE0").await.is_err(), "{bad}");
    }
}

// Несколько правил — одно чтение: второе видит строку и привязку первого. Мутации: строка или привязка
// в прочитанное не вносится → лишняя команда, красный.
#[tokio::test]
async fn acl_add_many_by_one_read() {
    let c = chan(RC_FREE, "{}").await;
    let mut seen = c.n.acl_lists().await.unwrap();
    for _ in 0..2 {
        assert_eq!(c.n.acl_add("PPPoE0", &port(2053), &mut seen).await.unwrap(), Added::Own);
    }
    assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0"), bind_body()]);
    assert_eq!(c.f.gets("/rci/show/rc/access-list"), 1);
}

// B3. Мутации: привязка до строки; имя списка не `_WEBADMIN_`; без привязки → красный.
#[tokio::test]
async fn acl_add_without_bound_list_line_then_binding() {
    let c = chan(RC_FREE, "{}").await;
    assert_eq!(c.add().await.unwrap(), Added::Own);
    assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0"), bind_body()]);
}

// B3, Review Focus 1: список пользователя — первый. Мутации: всегда `_WEBADMIN_`; привязка и
// у привязанного → красный.
#[tokio::test]
async fn acl_add_into_users_first_list() {
    let c = chan(RC_BOUND, LINES).await;
    assert_eq!(c.add().await.unwrap(), Added::Own);
    assert_eq!(c.sent(), [permit_body("USER")]);
}

/// Одна строка в `USER` с этими полями поверх нашей.
fn line(patch: Value) -> &'static str {
    let mut v = serde_json::from_str::<Value>(OURS).unwrap();
    v[0]["acl"] = json!("USER");
    v[0].as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
    v.to_string().leak()
}

// B7а. Мутации: чужое — `Own`; без сверки со стоящими → красный.
#[tokio::test]
async fn acl_add_standing_foreign_not_doubled() {
    let c = chan(RC_BOUND, line(json!({"description": "mine"}))).await;
    assert_eq!(c.add().await.unwrap(), Added::Foreign);
    // Человек поправил только текст — строка наша.
    c.answer(RC_BOUND, line(json!({"description": "vpn [awgm:hello/port-tcp-2053]"})));
    assert_eq!(c.add().await.unwrap(), Added::Own);
    // Метка о другом порту или другого модуля — не наша.
    for d in ["[awgm:hello/port-tcp-2054]", "[awgm:other/port-tcp-2053]"] {
        c.answer(RC_BOUND, line(json!({"description": d})));
        assert_eq!(c.add().await.unwrap(), Added::Foreign, "{d}");
    }
    assert_eq!(c.sent(), Vec::<Value>::new());
}

// Дубликат сам по себе не говорит, что порт открыт: строка может быть выключена. Мутации: дубликат —
// `Foreign` или `Own` без чтения; дубликат — отказ → красный.
#[tokio::test]
async fn acl_add_duplicate_is_read_again() {
    const DUP: Reply = Reply::Status("Network::Acl: A duplicate was found for the rule being set.");
    let c = chan(RC_BOUND, line(json!({"disable": true}))).await;
    c.f.rule("access-list", DUP);
    let Added::NotOpen(why) = c.add().await.unwrap() else { panic!() };
    assert_eq!((why.code.as_str(), &why.details), ("rule_disabled", &Some(json!({"list": "USER"}))), "{why:?}");
    assert!(why.message.contains("USER"), "{why:?}");
    assert_eq!(c.sent(), [permit_body("USER")]);
    // Гонка: строка встала между чтением и командой.
    for (patch, want) in [(json!({}), Added::Own), (json!({"description": "mine"}), Added::Foreign)] {
        c.answer(RC_BOUND, LINES);
        c.f.rule("access-list", DUP);
        let (f, now) = (c.f.clone(), line(patch));
        let late = tokio::spawn(async move {
            f.wait_reqs(|r| r.iter().any(|q| q.method == "POST")).await;
            f.clear_rules();
            f.get_rule("/rci/show/rc/access-list", Reply::Raw(now));
        });
        // Ответ на команду выбран до того, как задача проснётся: рантайм однопоточный.
        assert_eq!(c.add().await.unwrap(), want);
        late.await.unwrap();
    }
}

// Отвязанный `_WEBADMIN_`: чужие правила в нём не должны начать действовать. Мутации: привязка без
// сверки; строки другого списка — тоже повод отказать → красный.
#[tokio::test]
async fn acl_add_never_binds_foreign_lines() {
    let two = format!("[{},{}]", &OURS[1..OURS.len() - 1], &THEIRS[1..THEIRS.len() - 1].replace("2053", "22"));
    for lines in [THEIRS, two.leak()] {
        let c = chan(RC_FREE, lines).await;
        let Added::NotOpen(why) = c.add().await.unwrap() else { panic!() };
        assert!(why.code == "list_unbound" && why.message.contains("_WEBADMIN_PPPoE0 не привязан"), "{why:?}");
        assert_eq!(c.sent(), Vec::<Value>::new());
    }
    let c = chan(RC_FREE, LINES).await;
    assert_eq!(c.add().await.unwrap(), Added::Own);
    assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0"), bind_body()]);
}

// Похожее правило пользователя порт не открывает. Мутации: `same` без `src`, без `dst`, без протокола
// → красный.
#[tokio::test]
async fn acl_add_narrower_line_is_not_ours() {
    let c = chan(RC_BOUND, "[]").await;
    for patch in [
        json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}),
        json!({"destination": "203.0.113.5", "destination-mask": "255.255.255.255"}),
        json!({"protocol": "udp"}),
        json!({"destination-port": "2054"}),
    ] {
        c.answer(RC_BOUND, line(patch.clone()));
        assert_eq!(c.add().await.unwrap(), Added::Own, "{patch}");
        assert_eq!(c.sent(), [permit_body("USER")], "{patch}");
    }
}

// Review Focus 4: строка легла, ответ потерян. Повтор — без второй строки, с привязкой.
// Мутации: без сверки со стоящими; строка в другом списке считается стоящей → красный.
#[tokio::test]
async fn acl_add_after_lost_reply_finishes() {
    let c = chan(RC_FREE, "[]").await;
    c.f.rule("access-list", Reply::Transport);
    assert!(matches!(c.add().await, Err(WriteError::Transport(_))));
    assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0")], "привязка без строки");
    c.answer(RC_FREE, OURS);
    assert_eq!(c.add().await.unwrap(), Added::Own);
    assert_eq!(c.sent(), [bind_body()]);
    c.answer(RC_BOUND, OURS);
    assert_eq!(c.add().await.unwrap(), Added::Own);
    assert_eq!(c.sent(), [permit_body("USER")]);
}

// Мутации: отказ NDMS терпится; чтение, которое не разобрано, — «пусто» → красный.
#[tokio::test]
async fn acl_add_refusals_stop() {
    let c = chan(RC_FREE, "[]").await;
    c.f.rule("access-list", Reply::Status("boom"));
    assert!(matches!(c.add().await, Err(WriteError::Status { .. })));
    assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0")]);
    for (rc, lines) in [("{}", "[]"), (RC_FREE, r#""x""#)] {
        c.answer(rc, lines);
        assert!(c.add().await.is_err());
        assert_eq!(c.sent(), Vec::<Value>::new(), "{rc} {lines}");
    }
}

fn m(s: &str) -> ModuleName {
    s.parse().unwrap()
}

// Мутации: `index` в снятии; снятие без чтения; без проверки, чья метка у `r`; без сверки метки
// строки; без сверки имени списка; любой отказ — «уже снято» → красный.
#[tokio::test]
async fn acl_remove_only_own_line() {
    let c = chan(RC_FREE, OURS).await;
    let hello = m("hello");
    assert_eq!(c.n.acl_remove(&hello, "_WEBADMIN_PPPoE0", &port(2053)).await.unwrap(), Taken::Gone);
    assert_eq!(c.sent(), [remove_body("_WEBADMIN_PPPoE0")]);
    // Гонка: сняли между чтением и командой.
    c.f.rule("access-list", Reply::Status("no rule found to delete."));
    assert_eq!(c.n.acl_remove(&hello, "_WEBADMIN_PPPoE0", &port(2053)).await.unwrap(), Taken::AlreadyAbsent);
    c.answer(RC_FREE, OURS);
    c.f.rule("access-list", Reply::Status("boom"));
    assert!(matches!(c.n.acl_remove(&hello, "_WEBADMIN_PPPoE0", &port(2053)).await, Err(WriteError::Status { .. })));

    let unlabeled = Rule { description: "mine".into(), ..port(2053) };
    for (lines, by, acl, r) in [
        ("[]", "hello", "_WEBADMIN_PPPoE0", port(2053)),
        (OURS, "hello", "USER", port(2053)),
        (OURS, "other", "_WEBADMIN_PPPoE0", port(2053)),
        (THEIRS, "hello", "_WEBADMIN_PPPoE0", port(2053)),
        (THEIRS, "hello", "_WEBADMIN_PPPoE0", unlabeled),
        (line(json!({"description": "[awgm:other/port-tcp-2053]"})), "hello", "USER", port(2053)),
    ] {
        c.answer(RC_FREE, lines);
        assert_eq!(c.n.acl_remove(&m(by), acl, &r).await.unwrap(), Taken::AlreadyAbsent, "{lines} {by} {acl} {r:?}");
        assert_eq!(c.sent(), Vec::<Value>::new(), "{lines} {by} {acl} {r:?}");
    }
}

// Текст описания поправлен — строка наша, снимается; изменено правило — остаётся, и это видно.
// Мутации: сверка всего описания; изменённая — `AlreadyAbsent`; снимать и изменённую → красный.
#[tokio::test]
async fn acl_remove_by_label_edited_stays() {
    let c = chan(RC_BOUND, line(json!({"description": "vpn [awgm:hello/port-tcp-2053]"}))).await;
    assert_eq!(c.n.acl_remove(&m("hello"), "USER", &port(2053)).await.unwrap(), Taken::Gone);
    assert_eq!(c.sent(), [remove_body("USER")]);
    for patch in [json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}), json!({"disable": true})] {
        c.answer(RC_BOUND, line(patch.clone()));
        assert_eq!(c.n.acl_remove(&m("hello"), "USER", &port(2053)).await.unwrap(), Taken::Edited, "{patch}");
        assert_eq!(c.sent(), Vec::<Value>::new(), "{patch}");
    }
}
