//! Тесты фейкового RCI.

use super::*;

/// Один запрос на своём соединении; ответ — до EOF (`shutdown` клиента: сервер выходит из цикла).
pub(super) async fn call(addr: SocketAddr, method: &str, path: &str, body: &str) -> (String, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("{method} {path} HTTP/1.1\r\nhost: x\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).await.unwrap();
    s.shutdown().await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    (head.lines().next().unwrap().to_owned(), body.to_owned())
}

pub(super) async fn post(f: &FakeNdms, v: Value) -> Value {
    let (_, b) = call(f.addr(), "POST", "/rci/", &v.to_string()).await;
    serde_json::from_str(&b).unwrap()
}

/// Список фейка по `id` записи (ключ фикстуры — не id: у портов он «0», «1»).
pub(super) async fn list(f: &FakeNdms) -> std::collections::BTreeMap<String, Value> {
    let (_, b) = call(f.addr(), "GET", "/rci/show/interface/", "").await;
    let Value::Object(m) = serde_json::from_str(&b).unwrap() else { panic!("список — не объект: {b}") };
    m.into_values().map(|e| (e["id"].as_str().unwrap().to_owned(), e)).collect()
}

// Мутации: строку запроса не проверять; длину — `unwrap` → паника вместо закрытия, красный.
#[tokio::test]
async fn read_req_drops_non_http() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for (raw, ok) in [
        ("\r\n\r\n", false),
        ("GET\r\n\r\n", false),
        ("POST /x HTTP/1.1\r\ncontent-length: abc\r\n\r\n", false),
        ("POST /x HTTP/1.1\r\ncontent-length: -1\r\n\r\n", false),
        ("POST /X HTTP/1.1\r\nContent-Length: 2\r\n\r\nab", true),
    ] {
        let mut c = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        let (mut s, _) = l.accept().await.unwrap();
        c.write_all(raw.as_bytes()).await.unwrap();
        let got = read_req_raw(&mut s).await;
        assert_eq!(got.is_some(), ok, "{raw:?}: {got:?}");
        if let Some((head, body)) = got {
            assert!(head.starts_with("POST /X "), "{head}");
            assert_eq!(body, b"ab");
        }
    }
}

// Мутация: без `notify_waiters` при записи запроса → ожидание не просыпается, срок, красный.
#[tokio::test]
async fn wait_reqs_wakes_on_request() {
    let f = FakeNdms::start(KN1810).await;
    let addr = f.addr();
    let body = json!({"interface": {"X": {}}});
    let sent = body.clone();
    tokio::spawn(async move { post_to(addr, sent).await });
    tokio::time::timeout(Duration::from_secs(10), f.wait_post(&body)).await.expect("не разбужено");
    // Уже принятый — без ожидания.
    tokio::time::timeout(Duration::from_secs(10), f.wait_reqs(|r| r.len() == 1)).await.unwrap();
}

async fn post_to(addr: SocketAddr, v: Value) {
    call(addr, "POST", "/rci/", &v.to_string()).await;
}

#[tokio::test]
async fn fake_records_post_bodies_in_order() {
    let f = FakeNdms::start(KN1810).await;
    let a = json!({"interface":{"A":{"up":true}}});
    let b = json!([{"interface":{"B":{}}},{"interface":{"C":{}}}]);
    let c = json!({"system":{"configuration":{"save":{}}}});
    for v in [&a, &b, &c] {
        post(&f, v.clone()).await;
    }
    call(f.addr(), "GET", "/rci/show/interface/", "").await;
    assert_eq!(f.posts(), vec![a, b, c]);
    assert_eq!(f.gets("/rci/show/interface"), 1);
    assert_eq!(f.requests().len(), 4);
    let ats: Vec<_> = f.requests().iter().map(|r| r.at).collect();
    assert!(ats.windows(2).all(|w| w[0] <= w[1]));
    f.clear();
    assert!(f.requests().is_empty());
}

// Мутация: `up:false` не меняет conf → красный.
#[tokio::test]
async fn fake_applies_up_and_no_to_list() {
    let f = FakeNdms::start(KN1810).await;
    assert_eq!(list(&f).await["OpkgTun10"]["state"], "up");
    post(&f, json!({"interface":{"OpkgTun10":{"up":false}}})).await;
    let i = list(&f).await.remove("OpkgTun10").unwrap();
    assert_eq!((&i["summary"]["layer"]["conf"], &i["conf-layer"], &i["state"]), (&json!("disabled"), &json!("disabled"), &json!("down")));
    post(&f, json!({"interface":{"OpkgTun10":{"description":"x"}}})).await;
    assert_eq!(list(&f).await["OpkgTun10"]["description"], "x");
    post(&f, json!({"interface":{"OpkgTun10":{"up":true}}})).await;
    assert_eq!(list(&f).await["OpkgTun10"]["summary"]["layer"]["conf"], "running");
    post(&f, json!({"interface":{"OpkgTun10":{"no":true}}})).await;
    assert!(!list(&f).await.contains_key("OpkgTun10"));
    f.set_iface("OpkgTun11", json!({"description":"n"}));
    assert_eq!(list(&f).await["OpkgTun11"]["description"], "n");
    f.drop_iface("OpkgTun11");
    assert!(!list(&f).await.contains_key("OpkgTun11"));
}

#[tokio::test(start_paused = true)]
async fn fake_rule_reply_and_delay() {
    let f = FakeNdms::start(KN1810).await;
    f.rule("slow", Reply::Delay(Duration::from_secs(3), Box::new(Reply::Status("x"))));
    let t = Instant::now();
    let r = post(&f, json!({"interface":{"slow":{}}})).await;
    assert!(t.elapsed() >= Duration::from_secs(3));
    assert_eq!(r["interface"]["status"][0]["status"], "error");
    assert_eq!(r["interface"]["status"][0]["message"], "x");
    // Без совпавшего правила — Ok.
    assert_eq!(post(&f, json!({"interface":{"other":{}}})).await, json!({}));
    // Батч: правило — по элементам, ответ — массив той же длины.
    let r = post(&f, json!([{"interface":{"other":{}}},{"interface":{"a-fail":{}}}])).await;
    assert_eq!(r.as_array().unwrap().len(), 2);
    f.rule("a-fail", Reply::Status("y"));
    let r = post(&f, json!([{"interface":{"other":{}}},{"interface":{"a-fail":{}}}])).await;
    assert_eq!((&r[0], r[1]["interface"]["status"][0]["message"].as_str()), (&json!({}), Some("y")));
}

#[tokio::test]
async fn fake_transport_and_fail_list() {
    let f = FakeNdms::start(KN1810).await;
    f.rule("cut", Reply::Transport);
    let mut s = TcpStream::connect(f.addr()).await.unwrap();
    let body = json!({"cut":1}).to_string();
    s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());
    f.clear_rules();
    f.rule("", Reply::FailList);
    let (st, _) = call(f.addr(), "GET", "/rci/show/interface/", "").await;
    assert!(st.contains("500"), "{st}");
}

#[tokio::test]
async fn fake_created_phrase_and_import_reply() {
    let f = FakeNdms::start(KN1810).await;
    f.rule("mk", Reply::Created("OpkgTun3"));
    let r = post(&f, json!({"interface":{"mk":{}}})).await;
    assert_eq!(r["interface"]["status"][0]["message"], "\"OpkgTun3\" interface created.", "{r}");
    assert_eq!(list(&f).await["OpkgTun3"]["type"], "OpkgTun");
    f.rule("imp", Reply::Imported { created: "Wireguard5", intersects: "Wireguard1" });
    let r = post(&f, json!({"interface":{"wireguard":{"import":"imp"}}})).await;
    assert_eq!(r["interface"]["wireguard"]["import"]["created"], "Wireguard5");
    assert_eq!(r["interface"]["wireguard"]["import"]["intersects"], "Wireguard1");
    assert!(list(&f).await.contains_key("Wireguard5"));
}

// Мутация: правило на любой GET → список интерфейсов не отдаётся, красный.
#[tokio::test]
async fn fake_get_rule_answers_by_path() {
    let f = FakeNdms::start(KN1810).await;
    f.get_rule("/rci/show/Version", Reply::Raw(r#"{"release":"5.02"}"#));
    f.get_rule("/rci/show/raw", Reply::Body("не json"));
    assert_eq!(call(f.addr(), "GET", "/rci/show/version", "").await.1, r#"{"release":"5.02"}"#);
    assert_eq!(call(f.addr(), "GET", "/rci/show/raw/x", "").await.1, "не json");
    assert!(list(&f).await.contains_key("OpkgTun10"));
}

// Мутации: запись заменяет прежнюю; без `ssl` ничего не ставится; `ssl` ставится и прежней; `auth` остаётся;
// `no` не снимает; снятие отсутствующей — успех; `Lost` не применяет;
// `Partial` записи не заводит или пишет `upstream` → красный.
#[tokio::test]
async fn fake_http_proxy_and_ndns() {
    let f = FakeNdms::start(KN1810).await;
    let cmd = |name: &str, v: Value| json!({"ip": {"http": {"proxy": {name: v}}}});
    let get = async |p: &'static str| serde_json::from_str::<Value>(&call(f.addr(), "GET", p, "").await.1).unwrap();
    post(&f, cmd("a", json!({"preserve-host": true, "auth": {"no": true}}))).await;
    post(&f, cmd("b", json!({"ssl": {"redirect": false}, "auth": true}))).await;
    assert_eq!(
        get("/rci/show/rc/ip/http").await,
        json!({"proxy": {"a": {"preserve-host": true, "ssl": {"redirect": true}}, "b": {"ssl": {"redirect": false}, "auth": true}}})
    );
    f.ip_http(serde_json::Map::from_iter([("port".to_owned(), json!(81))]));
    let v = get("/rci/show/rc/ip/http").await;
    assert_eq!((&v["port"], v["proxy"].as_object().unwrap().len()), (&json!(81), 2));
    f.proxies(|p| p["a"] = json!({"preserve-host": true, "auth": true, "upstream": {"port": "1", "proto": "http"}}));
    assert_eq!(post(&f, cmd("a", json!({"domain": {"ndns": true}, "upstream": {"port": "2"}}))).await, json!({}));
    assert_eq!(post(&f, cmd("b", json!({"no": true}))).await, json!({}));
    let a = json!({"preserve-host": true, "auth": true, "upstream": {"port": "2", "proto": "http"}, "domain": {"ndns": true}});
    assert_eq!(f.proxies(|p| Value::Object(p.clone())), json!({"a": a}));
    post(&f, cmd("a", json!({"auth": {"no": true}}))).await;
    assert_eq!(f.proxies(|p| p["a"].get("auth").cloned()), None);
    let r = post(&f, cmd("b", json!({"no": true}))).await;
    // Дословно с роутера (26.12).
    assert_eq!(r, json!({"ip":{"http":{"proxy":{"b":{"status":[{"status":"error","code":"18483202","ident":"Http::Manager","message":"no such proxy: \"b\"."}]}}}}}));
    f.rule("\"part\"", Reply::Partial);
    let r = post(&f, cmd("part", json!({"upstream": {"port": "99999"}, "domain": {"ndns": true}}))).await;
    assert_eq!(r, json!({"ip":{"http":{"proxy":{"part":{
        "status":[{"status":"message","code":"18483152","ident":"Http::Manager","message":"created proxy \"part\"."}],
        "upstream":{"status":[{"status":"error","code":"18546804","ident":"Http::Proxy","message":"\"part\": invalid upstream port: \"99999\"."}]},
        "domain":{"ndns":{"status":[{"status":"message","code":"18547321","ident":"Http::Proxy","message":"\"part\": enabled NDNS domain."}]}},
    }}}}}));
    assert_eq!(f.proxies(|p| p.remove("part")), Some(json!({"domain": {"ndns": true}, "ssl": {"redirect": true}})));
    f.rule("proxy", Reply::Lost);
    let (mut s, body) = (TcpStream::connect(f.addr()).await.unwrap(), cmd("a", json!({"no": true})).to_string());
    s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    assert_eq!(s.read_to_end(&mut Vec::new()).await.unwrap(), 0);
    assert_eq!(f.proxies(|p| p.len()), 0);
    assert_eq!(get("/rci/show/ndns").await, json!({}));
    f.ndns(Some(("example", "crazedns.ru")));
    assert_eq!(get("/rci/show/ndns").await, json!({"booked": "example", "domain": "crazedns.ru"}));
}

// Мутации: `index` в снятии не смотрится; повтор строки принят; снятие не сверяет поля → красный.
#[tokio::test]
async fn fake_access_lists() {
    let f = FakeNdms::start(KN1810).await;
    let line = |acl: &str, port: &str| json!({"acl": acl, "action": "permit", "destination-port": port, "description": "d"});
    let cmd = |l: Value| json!({"access-list": [l]});
    let no = |mut l: Value| {
        l["no"] = json!(true);
        l
    };
    let said = |v: Value| v["access-list"]["status"][0]["message"].as_str().unwrap_or_default().to_owned();
    for p in ["1", "2"] {
        assert_eq!(said(post(&f, cmd(line("A", p))).await), "rule accepted.");
    }
    assert_eq!(said(post(&f, cmd(line("B", "1"))).await), "rule accepted.");
    assert!(said(post(&f, cmd(line("A", "1"))).await).contains("duplicate"));
    assert_eq!(said(post(&f, cmd(no(line("A", "3")))).await), "no rule found to delete.");
    assert_eq!(said(post(&f, cmd(no(line("A", "1")))).await), "rule deleted.");
    assert_eq!(f.acl(|l, _| l.clone()), [line("A", "2"), line("B", "1")]);
    post(&f, json!({"parse": "interface PPPoE0 ip access-group A in"})).await;
    let get = |p: &'static str| call(f.addr(), "GET", p, "");
    let rc: Value = serde_json::from_str(&get("/rci/show/rc/interface/").await.1).unwrap();
    assert_eq!(rc["PPPoE0"], json!({"ip": {"access-group": [{"acl": "A", "direction": "in"}]}}));
    assert_eq!(rc["Bridge0"], json!({}));
    let mut all = no(line("B", "7"));
    all["index"] = json!("b1");
    post(&f, cmd(all)).await;
    assert_eq!(serde_json::from_str::<Value>(&get("/rci/show/rc/access-list").await.1).unwrap(), json!([line("A", "2")]));
    f.acl(|l, _| l.clear());
    assert_eq!(get("/rci/show/rc/access-list").await.1, "{}");
}

// Мутация: отдавать принятые в обратном порядке (или GET вместе с POST) → красный.
#[tokio::test]
async fn fake_devkit_requests_lists_posts() {
    let f = FakeNdms::start(KN1810).await;
    let (a, b) = (json!({"interface":{"A":{"up":true}}}), json!([{"interface":{"B":{}}}]));
    post(&f, a.clone()).await;
    call(f.addr(), "GET", "/rci/show/interface/", "").await;
    post(&f, b.clone()).await;
    let (st, body) = call(f.addr(), "GET", "/devkit/requests", "").await;
    assert!(st.contains("200"), "{st}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!([a, b]));
}

// Мутация: звать замыкание на любой POST интерфейса → после `up` вызовов два, красный.
#[tokio::test]
async fn fake_on_created_called_with_id() {
    let f = FakeNdms::start(KN1810).await;
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let s = seen.clone();
    f.on_created(move |id| s.lock().unwrap().push(id.to_owned()));
    assert!(!list(&f).await.contains_key("Wireguard5"));
    let r = post(&f, json!({"interface":{"Wireguard5":{}}})).await;
    assert_eq!(r["interface"]["status"][0]["message"], "\"Wireguard5\" interface created.", "{r}");
    assert_eq!(list(&f).await["Wireguard5"]["type"], "Wireguard");
    // Не голая форма — и для id, которого нет в списке.
    post(&f, json!({"interface":{"Wireguard6":{"up":true}}})).await;
    // Уже есть в списке: голая форма не создаёт заново.
    post(&f, json!({"interface":{"Wireguard5":{}}})).await;
    assert_eq!(*seen.lock().unwrap(), ["Wireguard5"]);
}

#[tokio::test]
async fn fake_http_and_body_replies() {
    let f = FakeNdms::start(KN1810).await;
    f.rule("deny", Reply::Http { status: 403, detail: "0x2312" });
    f.rule("junk", Reply::Body("[не json"));
    let mut s = TcpStream::connect(f.addr()).await.unwrap();
    let body = json!({"deny":1}).to_string();
    s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    s.shutdown().await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 403 "), "{out}");
    assert!(out.contains("x-detail: 0x2312\r\n"), "{out}");
    // Батч: `Body` у одного элемента — ответ на весь запрос.
    let (st, b) = call(f.addr(), "POST", "/rci/", &json!([{"a":1},{"junk":1}]).to_string()).await;
    assert!(st.contains("200"), "{st}");
    assert_eq!(b, "[не json");
}

// Пиры — как у роутера (стенд KN-1810, NDMS 5.2.2): снятие отсутствующего — отказ своего элемента, остальные
// применены; отвергнутое поле всё равно заводит пира; ключи — в `show/rc/interface/`, снос записи
// уносит и их. Мутация: снятие отсутствующего тихое / отказ пира не заводит / снос оставляет пиров или привязку к снесённому →
// красный.
#[tokio::test]
async fn fake_peers_follow_router() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard5", json!({}));
    let peer = |p: Value| json!({"interface": {"Wireguard5": {"wireguard": {"peer": [p]}}}});
    let r = post(&f, json!([peer(json!({"key": "A", "no": true})), peer(json!({"key": "B", "endpoint": {"address": "192.0.2.7:1"}}))])).await;
    let why = &r[0]["interface"]["Wireguard5"]["wireguard"]["peer"]["status"][0];
    assert_eq!((&why["status"], &why["code"], &why["ident"]), (&json!("error"), &json!("7471107"), &json!("Command::Root")), "{r}");
    assert!(why["message"].as_str().unwrap().starts_with("no input"), "{r}");
    f.rule("Nope7", Reply::Status("no such IP interface: Nope7."));
    post(&f, json!([peer(json!({"key": "C", "connect": {"via": "Nope7"}}))])).await;
    assert_eq!(f.peers("Wireguard5"), [("B".into(), "192.0.2.7".into()), ("C".into(), "0.0.0.0".into())]);
    let keys = async || serde_json::from_str::<Value>(&call(f.addr(), "GET", "/rci/show/rc/interface/", "").await.1).unwrap();
    assert_eq!(keys().await["Wireguard5"]["wireguard"]["peer"], json!([{"key": "B"}, {"key": "C"}]));
    // Привязка — в настройках; нет поля — подключён без неё; снос того, к кому привязан, её стирает.
    f.set_iface("Wireguard6", json!({}));
    let via = async || keys().await["Wireguard5"]["wireguard"]["peer"][0]["connect"].clone();
    for (c, want) in [(json!({"via": "PPPoE0"}), json!({"via": "PPPoE0"})), (json!(true), Value::Null), (json!({"via": "Wireguard6"}), json!({"via": "Wireguard6"}))] {
        post(&f, peer(json!({"key": "B", "connect": c}))).await;
        assert_eq!(via().await, want);
    }
    f.drop_iface("Wireguard6");
    assert_eq!(via().await, Value::Null);
    f.drop_iface("Wireguard5");
    assert_eq!((keys().await["Wireguard5"].clone(), f.peers("Wireguard5").len()), (Value::Null, 0));
}
