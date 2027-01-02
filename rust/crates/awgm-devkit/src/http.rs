//! HTTP фейков: чтение запроса, ответ и соединение фейка RCI.

use super::*;

/// Как `read_req_raw`, голова — в нижнем регистре.
pub async fn read_req(s: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    read_req_raw(s).await.map(|(head, body)| (head.to_lowercase(), body))
}

/// Один запрос: голова как есть (в строке запроса — метод и путь) и тело по Content-Length. `None` —
/// клиент закрыл либо прислал не HTTP: соединение остаётся закрыть.
pub async fn read_req_raw(s: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = s.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    if head.lines().next()?.split_whitespace().count() < 2 {
        return None;
    }
    let len: usize = header(&head, "content-length").map_or(Ok(0), str::parse).ok()?;
    let mut body = buf[end..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some((head, body))
}

/// Значение первого заголовка `name` (без учёта регистра имени).
pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

pub fn resp(status: &str, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n{headers}\r\n{body}", body.len())
}

/// Ответ на запрос целиком: HTTP-текст или обрыв (`None`).
fn http_of(r: &Reply) -> Option<String> {
    match r {
        Reply::Transport | Reply::Lost => None,
        Reply::Http { status, detail } => Some(resp(&format!("{status} Error"), &format!("x-detail: {detail}\r\n"), "")),
        Reply::Body(t) | Reply::Raw(t) => Some(resp("200 OK", "", t)),
        Reply::Delay(_, r) => http_of(r),
        r => Some(resp("200 OK", "", &reply_json(r).unwrap_or_default().to_string())),
    }
}

pub(super) async fn serve_conn(mut s: TcpStream, st: Arc<Mutex<FakeState>>, seen: Arc<Notify>) {
    while let Some((head, body)) = read_req(&mut s).await {
        let mut line = head.lines().next().unwrap().split_whitespace();
        let (method, path) = (line.next().unwrap().to_uppercase(), line.next().unwrap().to_owned());
        let body: Value = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() };
        // Ручка devkit (`awgm-devkit ndms`), не RCI: в принятые не пишется.
        if method == "GET" && path == "/devkit/requests" {
            let posts = st.lock().unwrap().posts();
            s.write_all(resp("200 OK", "", &Value::Array(posts).to_string()).as_bytes()).await.unwrap();
            continue;
        }
        let mut created = Vec::new();
        let (wait, text) = {
            let mut g = st.lock().unwrap();
            g.reqs.push(Req { method: method.clone(), path: path.clone(), body: body.clone(), at: Instant::now() });
            seen.notify_waiters();
            if method == "GET" {
                let rule = g.get_rules.iter().find(|(p, _)| path.starts_with(p.as_str()));
                if let Some((_, r)) = rule {
                    (delay_of(r), http_of(r))
                } else if g.rules.iter().any(|(_, r)| matches!(r, Reply::FailList)) && path.starts_with("/rci/show/interface") {
                    (Duration::ZERO, Some(resp("500 Internal Server Error", "", "")))
                } else if let Some(peers) = g.peers_at(&path) {
                    (Duration::ZERO, Some(resp("200 OK", "", &peers.to_string())))
                } else if path == "/rci/show/rc/access-list" {
                    (Duration::ZERO, Some(resp("200 OK", "", &g.rc_access_lists().to_string())))
                } else if path == "/rci/show/rc/ip/http" {
                    // Записей нет — ключа `proxy` нет.
                    let mut v = g.ip_http.clone();
                    if !g.proxies.is_empty() {
                        v.insert("proxy".into(), json!(g.proxies));
                    }
                    let v = Value::Object(v);
                    (Duration::ZERO, Some(resp("200 OK", "", &v.to_string())))
                } else if path == "/rci/show/rc/ip/policy" {
                    (Duration::ZERO, Some(resp("200 OK", "", &g.rc_policies().to_string())))
                } else if let Some(v) = g.hotspot_at(&path).or_else(|| g.bound_at(&path)) {
                    (Duration::ZERO, Some(resp("200 OK", "", &v.to_string())))
                } else if path == "/rci/show/ndns" {
                    let v = g.ndns.as_ref().map_or_else(|| json!({}), |(b, d)| json!({"booked": b, "domain": d}));
                    (Duration::ZERO, Some(resp("200 OK", "", &v.to_string())))
                } else if path == "/rci/show/rc/interface/" {
                    (Duration::ZERO, Some(resp("200 OK", "", &g.rc_ifaces().to_string())))
                } else {
                    (g.list_delay, Some(resp("200 OK", "", &Value::Object(g.list.clone()).to_string())))
                }
            } else {
                let cmds: Vec<Value> = match &body {
                    Value::Array(a) => a.clone(),
                    c => vec![c.clone()],
                };
                let mut out = Vec::new();
                let mut wait = Duration::ZERO;
                // Обрыв, `Http` или `Body` у любой команды — ответ на весь запрос.
                let mut whole = None;
                for c in &cmds {
                    let r = g.rule_for(c);
                    if matches!(r, Reply::Ok)
                        && let Some(f) = g.on_created.clone()
                        && let Some(id) = g.bare_create(c)
                    {
                        g.set_iface(&id, &json!({}));
                        out.push(json!({"interface": {"status": [{"status": "message", "message": format!("\"{id}\" interface created.")}]}}));
                        created.push((f, id));
                        continue;
                    }
                    if matches!(r, Reply::Ok)
                        && let Some(j) = g.acl_cmd(c).or_else(|| g.proxy_cmd(c)).or_else(|| g.policy_cmd(c)).or_else(|| g.hotspot_cmd(c)).or_else(|| g.bound_cmd(c))
                    {
                        out.push(j);
                        continue;
                    }
                    if matches!(r, Reply::Partial)
                        && let Some(j) = g.proxy_partial(c)
                    {
                        out.push(j);
                        continue;
                    }
                    wait = wait.max(delay_of(&r));
                    let said = g.apply(c, &r);
                    match reply_json(&r) {
                        Some(j) => out.push(said.unwrap_or(j)),
                        None => whole = whole.or(Some(http_of(&r))),
                    }
                }
                let text = match whole {
                    Some(t) => t,
                    None => Some(resp("200 OK", "", &if body.is_array() { Value::Array(out) } else { out.remove(0) }.to_string())),
                };
                (wait, text)
            }
        };
        // Вне замка: `f` делает своё (файлы), фейк тем временем отвечает другим.
        for (f, id) in created {
            f(&id);
        }
        let Some(text) = text else {
            // shutdown, а не drop: EOF сразу (implementer-common).
            let _ = s.shutdown().await;
            return;
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        s.write_all(text.as_bytes()).await.unwrap();
    }
}
