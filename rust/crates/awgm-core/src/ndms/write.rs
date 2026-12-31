//! Проверка ответа записи (rci B1): 200 от NDMS не значит успех — отказ может лежать
//! на любой глубине ответа и в любом элементе батча (Go проверял только верх, F1017).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::transport::{Rci, RciError};

/// Терпим ли отказ с этим сообщением (узкий предикат на команду).
pub type Tolerate = fn(&str) -> bool;

pub fn tolerate_none(_: &str) -> bool {
    false
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error(transparent)]
    Transport(#[from] RciError),
    #[error("ndms: {}", failures.join("; "))]
    Status { failures: Vec<String>, response: Value },
    #[error("ndms: батч: {}", failures.iter().map(|(i, m)| format!("[{i}] {m}")).collect::<Vec<_>>().join("; "))]
    Batch { failures: Vec<(usize, String)>, results: Vec<Value> },
    #[error("ndms: форма ответа: {msg}")]
    Shape { msg: String },
    /// Канал останавливается (`Running::shutdown`): запись не отправлена.
    #[error("ndms: ядро останавливается")]
    Closed,
}

/// Все объекты, у которых `status` — `"error"` (без учёта регистра), скаляром или
/// элементом массива `status[]`, на любой глубине; значение — их `message`.
pub fn status_errors(resp: &Value) -> Vec<String> {
    let mut out = Vec::new();
    walk(resp, &mut |o| {
        let is_err = match o.get("status") {
            Some(Value::String(s)) => s.eq_ignore_ascii_case("error"),
            Some(Value::Array(a)) => a.iter().any(|e| e.as_str().is_some_and(|s| s.eq_ignore_ascii_case("error"))),
            _ => false,
        };
        if is_err {
            out.push(o.get("message").and_then(Value::as_str).unwrap_or_default().to_owned());
        }
    });
    out
}

/// Обход всех объектов дерева на любой глубине.
pub(super) fn walk(v: &Value, f: &mut impl FnMut(&serde_json::Map<String, Value>)) {
    match v {
        Value::Object(o) => {
            f(o);
            o.values().for_each(|c| walk(c, f));
        }
        Value::Array(a) => a.iter().for_each(|c| walk(c, f)),
        _ => {}
    }
}

/// Нетерпимые отказы; ответ терпим, только если терпим каждый (B1). Текст идёт в причину
/// туннеля и в журнал — ключи из него вырезаны (`redact_keys`).
fn intolerable(resp: &Value, tolerate: Tolerate) -> Vec<String> {
    status_errors(resp).into_iter().filter(|m| !tolerate(m)).map(|m| redact_keys(&m)).collect()
}

/// Ключ WireGuard в base64: 32 байта — 43 знака и `=`.
const KEY_B64_BODY: usize = 43;

/// Текст ответа NDMS без похожего на ключ WireGuard: NDMS может повторить в сообщении
/// присланное значение, а причина туннеля видна в API и журнале (финальное ревью,
/// declined#1). Похожее — ровно 43 знака `[A-Za-z0-9+/]` подряд и `=` за ними; заменяется
/// на `<ключ>`. Публичный ключ вырезается тоже: отличить его от приватного по тексту нельзя.
pub(crate) fn redact_keys(s: &str) -> String {
    let body = |c: char| c.is_ascii_alphanumeric() || c == '+' || c == '/';
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find(body) {
        out.push_str(&rest[..start]);
        let run = &rest[start..];
        let end = run.find(|c| !body(c)).unwrap_or(run.len());
        let after = &run[end..];
        // `==` — уже не 32 байта.
        if end == KEY_B64_BODY && after.starts_with('=') && !after[1..].starts_with('=') {
            out.push_str("<ключ>");
            rest = &after[1..];
        } else {
            out.push_str(&run[..end]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

pub(crate) async fn post_checked(rci: &Rci, body: &Value, tolerate: Tolerate) -> Result<Value, WriteError> {
    let response = rci.post(body).await?;
    let failures = intolerable(&response, tolerate);
    if failures.is_empty() {
        Ok(response)
    } else {
        Err(WriteError::Status { failures, response })
    }
}

pub(crate) async fn post_batch_checked(
    rci: &Rci,
    cmds: &[Value],
    tolerate: Tolerate,
) -> Result<Vec<Value>, WriteError> {
    let body = Value::Array(cmds.to_vec());
    let Value::Array(results) = rci.post(&body).await? else {
        return Err(WriteError::Shape { msg: format!("ответ на батч из {} команд — не массив", cmds.len()) });
    };
    if results.len() != cmds.len() {
        return Err(WriteError::Shape {
            msg: format!("в батче {} команд, в ответе {} элементов", cmds.len(), results.len()),
        });
    }
    // Каждый элемент — рекурсивно: отказ 2-й команды не прячется за успехом 1-й (F1017).
    let failures: Vec<(usize, String)> = results
        .iter()
        .enumerate()
        .flat_map(|(i, r)| intolerable(r, tolerate).into_iter().map(move |m| (i, m)))
        .collect();
    if failures.is_empty() {
        Ok(results)
    } else {
        Err(WriteError::Batch { failures, results })
    }
}

/// Строка журнала отправки (приёмка, задача 17): пути листьев через запятую, без значений —
/// в телах ключи и пароли. Значение — только у булевых листьев (`…up=true`), у листа
/// `interface` (id интерфейса лежит значением в формах маршрута и сервера имён) и у `parse`
/// (текст команды) — если в нём нет ни одного слова `awgm_proto::ndms::SECRET_KEYS` (без
/// учёта регистра): `parse` пишут и модули, форма с секретом не должна утечь в журнал.
/// Элементы массива — под путём массива. Больше трёх листьев без значения у одного пути — одна запись
/// `путь.*(сколько)` на месте первого (R138): иначе строку не прочесть.
pub(crate) fn post_line(cmds: &[Value]) -> String {
    let mut out = Vec::new();
    cmds.iter().for_each(|c| leaves(c, "", "", &mut out));
    // Точки ключей и значений экранированы или стоят после `=`: последняя точка пути без значения — разделитель.
    let parent = |(path, value): &(String, Option<String>)| value.is_none().then(|| path.rsplit_once('.')).flatten().map(|p| p.0.to_owned());
    let mut bare: BTreeMap<String, usize> = BTreeMap::new();
    out.iter().filter_map(parent).for_each(|p| *bare.entry(p).or_default() += 1);
    let mut said = BTreeSet::new();
    let line: Vec<String> = out
        .iter()
        .filter_map(|leaf| match parent(leaf) {
            Some(p) if bare[&p] > 3 => said.insert(p.clone()).then(|| format!("{p}.*({})", bare[&p])),
            _ => Some(match leaf {
                (path, Some(value)) => format!("{path}={value}"),
                (path, None) => path.clone(),
            }),
        })
        .collect();
    format!("ndms: POST {}", line.join(","))
}

/// Лист: путь и значение, если его пишут.
fn leaves(v: &Value, path: &str, key: &str, out: &mut Vec<(String, Option<String>)>) {
    match v {
        Value::Object(o) if !o.is_empty() => {
            for (k, c) in o {
                let e = pct(k, ",.=");
                let p = if path.is_empty() { e } else { format!("{path}.{e}") };
                leaves(c, &p, k, out);
            }
        }
        Value::Array(a) if !a.is_empty() => a.iter().for_each(|c| leaves(c, path, key, out)),
        Value::Bool(b) => out.push((path.to_owned(), Some(b.to_string()))),
        Value::String(s) if key == "interface" || (key == "parse" && !secret_words(s)) => out.push((path.to_owned(), Some(pct(s, ",")))),
        _ => out.push((path.to_owned(), None)),
    }
}

/// Ключ или значение в строке журнала: управляющие символы, `%` и символы разметки строки
/// (`extra`: у ключа — `,` `.` `=`, у значения — `,`) — `%XX` по байтам UTF-8: payload
/// модуля не начнёт новую строку журнала и не подделает путь или следующий лист.
fn pct(s: &str, extra: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() || c == '%' || extra.contains(c) {
            let mut b = [0; 4];
            c.encode_utf8(&mut b).bytes().for_each(|x| out.push_str(&format!("%{x:02X}")));
        } else {
            out.push(c);
        }
    }
    out
}

/// Текст для журнала (отказ NDMS может повторить присланное модулем): управляющие символы —
/// экранированными (`\n`, `\u{1b}`), строка журнала не рвётся.
pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

fn secret_words(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    awgm_proto::ndms::SECRET_KEYS.iter().any(|k| s.contains(k))
}

/// Все `message` ответа на любой глубине — текст для `NotCreated` (у импорта — `status[]`
/// внутри `interface.wireguard.import`).
pub(crate) fn messages(resp: &Value) -> Vec<String> {
    let mut out = Vec::new();
    walk(resp, &mut |o| {
        if let Some(m) = o.get("message").and_then(Value::as_str) {
            out.push(redact_keys(m));
        }
    });
    out
}

/// NDMS подтвердил создание интерфейса `name`: фраза `"<name>" interface created` в `message` (B6).
pub fn created(resp: &Value, name: &str) -> bool {
    let phrase = format!("\"{name}\" interface created");
    let mut found = false;
    walk(resp, &mut |o| {
        found |= o.get("message").and_then(Value::as_str).is_some_and(|m| m.contains(&phrase));
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::transport::{spawn, tests::{read_req, resp}, RciConfig, Stage};
    use serde_json::json;
    use std::net::SocketAddr;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    /// Сервер отвечает 200 с этим телом на каждый запрос (`None` — молчит).
    async fn serve_body(body: Option<String>) -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let body = body.clone();
                tokio::spawn(async move {
                    while read_req(&mut s).await.is_some() {
                        match &body {
                            Some(b) => s.write_all(resp("200 OK", "", b).as_bytes()).await.unwrap(),
                            None => tokio::time::sleep(Duration::from_secs(5)).await,
                        }
                    }
                });
            }
        });
        addr
    }

    fn rci(addr: SocketAddr) -> Rci {
        spawn(RciConfig { addr, ..RciConfig::router() })
    }

    // Дословно: batcher_nested_error_test.go, client_test.go (F532).
    const SSTP: &str = r#"{"show":{"rc":{"status":[{"status":"error","code":"1179781","message":"not found: \"show/rc/sstp-server\""}]}}}"#;
    const DEEP: &str = r#"{"show":{"rc":{"nosuch":{"status":[{"status":"error","message":"not found: \"show/rc/nosuch/deeper\""}]}}}}"#;
    const OK: &str = r#"{"show":{"version":{"release":"5.02"}}}"#;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn rci_b1_nested_status_error_fails() {
        assert_eq!(status_errors(&v(SSTP)), vec![r#"not found: "show/rc/sstp-server""#]);
        assert_eq!(status_errors(&v(DEEP)), vec![r#"not found: "show/rc/nosuch/deeper""#]);
        assert!(status_errors(&v(OK)).is_empty());
    }

    #[tokio::test]
    async fn rci_b1_nested_status_error_post_checked_is_status() {
        let addr = serve_body(Some(DEEP.to_owned())).await;
        match post_checked(&rci(addr), &json!({"x":{}}), tolerate_none).await {
            Err(WriteError::Status { failures, response }) => {
                assert_eq!(failures.len(), 1);
                assert!(failures[0].contains("nosuch/deeper"));
                assert_eq!(response, v(DEEP));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rci_b1_status_array_error_fails() {
        let r = json!({"a":{"status":["message","ERROR"],"message":"boom"}});
        assert_eq!(status_errors(&r), vec!["boom"]);
        let r = json!([{"status":[{"status":"error","message":"one"},{"status":"message","message":"x"}]}]);
        assert_eq!(status_errors(&r), vec!["one"]);
    }

    #[test]
    fn rci_b1_status_case_insensitive() {
        assert_eq!(status_errors(&json!({"status":"Error","message":"m"})), vec!["m"]);
        assert_eq!(status_errors(&json!({"status":"ERROR","message":"n"})), vec!["n"]);
    }

    #[test]
    fn rci_b1_message_status_is_not_error() {
        let r = json!({"interface":{"status":[{"status":"message","code":"6553601","message":"\"Wireguard1\" interface created."}]}});
        assert!(status_errors(&r).is_empty());
    }

    fn tol_a(m: &str) -> bool {
        m == "a"
    }
    fn tol_ab(m: &str) -> bool {
        m == "a" || m == "b"
    }

    #[tokio::test]
    async fn rci_b1_tolerated_only_if_all_tolerated() {
        let body = json!({"p":{"status":[{"status":"error","message":"a"}]},"q":{"status":"error","message":"b"}}).to_string();
        let addr = serve_body(Some(body)).await;
        let r = rci(addr);
        match post_checked(&r, &json!({}), tol_a).await {
            Err(WriteError::Status { failures, .. }) => assert_eq!(failures, vec!["b"]),
            other => panic!("{other:?}"),
        }
        assert!(post_checked(&r, &json!({}), tol_ab).await.is_ok());
    }

    #[tokio::test]
    async fn rci_b1_batch_element_nested_error_reported_with_index() {
        let body = format!("[{OK},{DEEP},{OK}]");
        let addr = serve_body(Some(body)).await;
        let cmds = [json!({"a":1}), json!({"b":2}), json!({"c":3})];
        match post_batch_checked(&rci(addr), &cmds, tolerate_none).await {
            Err(WriteError::Batch { failures, results }) => {
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].0, 1);
                assert!(failures[0].1.contains("nosuch/deeper"));
                assert_eq!(results.len(), 3);
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn rci_b1_batch_ok_returns_all_elements() {
        let addr = serve_body(Some(format!("[{OK},{OK}]"))).await;
        let r = post_batch_checked(&rci(addr), &[json!({}), json!({})], tolerate_none).await.unwrap();
        assert_eq!(r.len(), 2);
    }

    #[tokio::test]
    async fn rci_b1_batch_reply_length_mismatch_is_error() {
        let addr = serve_body(Some(format!("[{OK}]"))).await;
        let cmds = [json!({}), json!({})];
        assert!(matches!(post_batch_checked(&rci(addr), &cmds, tolerate_none).await, Err(WriteError::Shape { .. })));
        let addr = serve_body(Some(OK.to_owned())).await;
        assert!(matches!(post_batch_checked(&rci(addr), &cmds, tolerate_none).await, Err(WriteError::Shape { .. })));
    }

    #[tokio::test]
    async fn rci_b1_transport_error_passed_through() {
        let addr = serve_body(None).await;
        let r = spawn(RciConfig { addr, timeout: Duration::from_millis(100), ..RciConfig::router() });
        match post_checked(&r, &json!({}), tolerate_none).await {
            Err(WriteError::Transport(RciError::Timeout { stage: Stage::Reply, .. })) => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rci_b6_created_phrase_detected() {
        let r = json!({"interface":{"status":[{"status":"message","code":"6553601","message":"\"OpkgTun14\" interface created."}]}});
        assert!(created(&r, "OpkgTun14"));
        assert!(!created(&r, "OpkgTun1"));
        assert!(!created(&r, "Wireguard1"));
        let journal = json!({"status":[{"status":"message","message":"Network::Interface::Repository: \"Wireguard1\" interface created."}]});
        assert!(created(&journal, "Wireguard1"));
        assert!(created(&json!([{}, journal]), "Wireguard1"));
    }

    // Финальное ревью (declined#1): ключ из текста NDMS не попадает ни в ошибку записи, ни
    // в `NotCreated`. Мутация: без `redact_keys` в `intolerable` / `messages` → красный.
    #[test]
    fn rci_reply_text_key_redacted() {
        const K: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
        assert_eq!(redact_keys(&format!("bad key \"{K}\": invalid")), "bad key \"<ключ>\": invalid");
        assert_eq!(redact_keys(&format!("key={K}")), "key=<ключ>");
        // Не ключ: короче, длиннее, без `=` в конце, адрес и путь — как есть.
        for t in ["abc=", "10.0.0.1/32", &format!("A{K}"), &K.replace('=', "A"), &format!("{K}="), "Wireguard2"] {
            assert_eq!(redact_keys(t), t);
        }
        let resp = json!({"status": "error", "message": format!("unable to set private key {K}")});
        let f = intolerable(&resp, tolerate_none);
        assert_eq!(f, vec!["unable to set private key <ключ>"]);
        assert!(!messages(&resp)[0].contains(K));
    }

    // Мутация: без `pct` у ключа (или у значения) → перевод строки / подделанный лист в
    // строке журнала, красный.
    #[test]
    fn rci_post_line_escapes_control_chars() {
        let l = post_line(&[json!({"interface":{"Wireguard2\nI fake":{"up":true}}}), json!({"parse":"ip x\r\u{1b}[2J,a=1"})]);
        assert_eq!(l, "ndms: POST interface.Wireguard2%0AI fake.up=true,parse=ip x%0D%1B[2J%2Ca=1");
        assert!(!l.chars().any(char::is_control), "{l:?}");
        // Ключ не подделывает путь и соседний лист.
        let l = post_line(&[json!({"interface":{"X":{"a.b=true,c":1}}})]);
        assert_eq!(l, "ndms: POST interface.X.a%2Eb%3Dtrue%2Cc");
        assert_eq!(post_line(&[json!({"ip":{"route":{"interface":"GigabitEthernet0/Vlan2","host":"1.2.3.4"}}})]), "ndms: POST ip.route.host,ip.route.interface=GigabitEthernet0/Vlan2");
    }

    // R138. Мутации: сворачиваются три и меньше; листья со значением или чужого пути уходят в свёртку; свёртка
    // не на месте первого; значения в строке → красный.
    #[test]
    fn rci_post_line_folds_many_bare_leaves() {
        let l = post_line(&[
            json!({"interface":{"W0":{"up":true,"asc":{"h1":"s1","h2":"s2","h3":"s3","h4":"s4"},"peer":{"a":1,"b":2,"c":3}}}}),
            json!({"interface":{"W0":{"asc":{"jc":7}}}, "a":1, "b":2, "c":3, "d":4}),
        ]);
        assert_eq!(
            l,
            "ndms: POST interface.W0.asc.*(5),interface.W0.peer.a,interface.W0.peer.b,interface.W0.peer.c,interface.W0.up=true,a,b,c,d"
        );
    }

    // Мутация: без `escape` → управляющий символ в тексте, красный.
    #[test]
    fn rci_log_text_escaped() {
        assert_eq!(escape("a\nI fake\u{1b}"), r"a\nI fake\u{1b}");
    }
}
