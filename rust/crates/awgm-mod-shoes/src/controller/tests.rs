use super::*;
use awgm_devkit::TmpDir;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

const SECOND: Duration = Duration::from_secs(1);

/// A finished answer with a JSON body.
pub(super) fn json(status: u16, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn upgraded(frames: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"HTTP/1.1 101 Switching Protocols\r\nconnection: upgrade\r\nupgrade: websocket\r\nsec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n".to_vec();
    out.extend(frames.concat());
    out
}

fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![first];
    match payload.len() {
        length @ ..126 => out.push(length as u8),
        length @ ..65536 => {
            out.push(126);
            out.extend((length as u16).to_be_bytes());
        }
        length => {
            out.push(127);
            out.extend((length as u64).to_be_bytes());
        }
    }
    out.extend(payload);
    out
}

fn text(payload: &str) -> Vec<u8> {
    frame(0x81, payload.as_bytes())
}

pub(super) fn read_request(stream: &mut UnixStream) -> String {
    let mut text = Vec::new();
    let mut byte = [0; 1];
    while !text.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).expect("a whole head");
        text.push(byte[0]);
    }
    let mut text = String::from_utf8(text).expect("an ASCII head");
    if let Some((_, rest)) = text.split_once("Content-Length: ") {
        let length = rest
            .lines()
            .next()
            .expect("a value")
            .parse()
            .expect("a length");
        let mut body = vec![0; length];
        stream.read_exact(&mut body).expect("a whole body");
        text.push_str(&String::from_utf8(body).expect("a text body"));
    }
    text
}

pub(super) fn client(dir: &TmpDir) -> (Client, UnixListener) {
    let controller = Controller {
        socket: dir.join("clash.sock"),
        selection_file: dir.join("selections.json"),
        secret: Secret::new("s3cret"),
    };
    let listener = UnixListener::bind(&controller.socket).expect("the socket is free");
    (Client::new(&controller), listener)
}

/// Runs `call` against a controller that gives `answer` and hangs up.
/// Returns the request it got as well.
fn served<T>(answer: Vec<u8>, call: impl FnOnce(&Client) -> T) -> (T, String) {
    let dir = TmpDir::new("controller");
    let (client, listener) = client(&dir);
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a connection");
        let request = read_request(&mut stream);
        stream.write_all(&answer).expect("the answer is read");
        request
    });
    let result = call(&client);
    (result, server.join().expect("the server finishes"))
}

fn answered<T>(answer: Vec<u8>, call: impl FnOnce(&Client) -> T) -> T {
    served(answer, call).0
}

const CHANGES: &str = "/shoes/rule-sets/changes";

fn revision(changes: &mut Notices) -> Result<String, ControllerError> {
    #[derive(Deserialize)]
    struct Notice {
        revision: String,
    }
    Ok(changes.next::<Notice>()?.revision)
}

// B21: the secret goes into the header, and no Origin is sent: shoes
// refuses origins it was not told about.
#[test]
fn b21_requests_carry_the_secret_and_no_origin() {
    let (_, plain) = served(json(200, r#"{"proxies":{}}"#), Client::nodes);
    let (_, stream) = served(upgraded(&[]), |client| client.notices(CHANGES).map(drop));
    assert!(plain.starts_with("GET /proxies HTTP/1.1\r\n"), "{plain}");
    assert!(
        stream.starts_with("GET /shoes/rule-sets/changes HTTP/1.1\r\n"),
        "{stream}"
    );
    assert!(stream.contains("\r\nUpgrade: websocket\r\n"), "{stream}");
    for request in [plain, stream] {
        assert!(
            request.contains("\r\nAuthorization: Bearer s3cret\r\n"),
            "{request}"
        );
        assert!(!request.to_lowercase().contains("origin"), "{request}");
    }
}

// B20, B21: the secret does not show in Debug output.
#[test]
fn b20_client_debug_hides_the_secret() {
    let dir = TmpDir::new("controller");
    assert!(!format!("{:?}", client(&dir).0).contains("s3cret"));
}

// B21: names go into the path encoded.
#[test]
fn b21_names_are_encoded() {
    let (_, request) = served(json(404, "{}"), |client| client.select("a/b ?\u{e9}", "x"));
    assert!(
        request.starts_with("PUT /proxies/a%2Fb%20%3F%C3%A9 HTTP/1.1\r\n"),
        "{request}"
    );
}

// B21: no socket, a refusal and a broken answer are told apart.
#[test]
fn b21_errors_are_told_apart() {
    let dir = TmpDir::new("controller");
    let absent = Client::new(&Controller {
        socket: dir.join("clash.sock"),
        selection_file: dir.join("selections.json"),
        secret: Secret::new("s3cret"),
    });
    assert!(matches!(
        absent.nodes(),
        Err(ControllerError::Connect(error)) if error.kind() == io::ErrorKind::NotFound
    ));
    let unauthorized = json(401, r#"{"message":"Unauthorized"}"#);
    assert!(matches!(
        answered(unauthorized.clone(), Client::nodes),
        Err(ControllerError::Refused { status: 401, message }) if message == "Unauthorized"
    ));
    assert!(matches!(
        answered(unauthorized, |client| client.notices(CHANGES).map(drop)),
        Err(ControllerError::Refused { status: 401, .. })
    ));
    let mut cut = json(200, r#"{"proxies":{}}"#);
    cut.truncate(cut.len() - 5);
    for broken in [cut, b"HTTP/1.1 200 OK\r\nconte".to_vec(), Vec::new()] {
        assert!(matches!(
            answered(broken, Client::nodes),
            Err(ControllerError::Lost(_))
        ));
    }
    for foreign in [
        b"SSH-2.0-x\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\n\r\n{}".to_vec(),
        json(200, "[]"),
    ] {
        assert!(matches!(
            answered(foreign, Client::nodes),
            Err(ControllerError::Malformed(_))
        ));
    }
}

// B21: a shoes that accepts and says nothing does not hold the caller.
#[test]
fn b21_a_silent_controller_is_given_up() {
    let dir = TmpDir::new("controller");
    let (client, _listener) = client(&dir);
    let request = Request {
        method: "GET",
        target: "/proxies",
        body: "",
    };
    let result = http::request(
        &client.socket,
        &client.secret,
        &request,
        Duration::from_millis(1),
    );
    assert!(matches!(
        result.map(drop),
        Err(ControllerError::Lost(error)) if error.kind() == io::ErrorKind::WouldBlock
    ));
}

// B23: nodes come with members, the selected one and the latest delay.
#[test]
fn b23_nodes_have_members_and_latency() {
    // Recorded, shortened; `failed` is made up after the same form.
    let body = r#"{"proxies":{"DIRECT":{"name":"DIRECT","type":"Direct","udp":true,"alive":true,"history":[]},"sel":{"name":"sel","type":"Selector","all":["one","failed"],"udp":false,"now":"one","alive":true,"history":[]},"one":{"name":"one","type":"SOCKS5","udp":false,"alive":true,"history":[{"time":"2026-12-21T18:53:45.1+00:00","delay":40},{"time":"2026-12-21T18:53:46.1+00:00","delay":16}],"extra":{}},"failed":{"name":"failed","type":"SOCKS5","udp":false,"alive":false,"history":[{"time":"t","delay":40},{"time":"t","delay":0}]}}}"#;
    let nodes = answered(json(200, body), Client::nodes).expect("nodes");
    assert_eq!(nodes.len(), 4);
    assert_eq!(nodes["sel"].kind, "Selector");
    assert_eq!(nodes["sel"].now.as_deref(), Some("one"));
    assert_eq!(nodes["sel"].all, ["one", "failed"]);
    assert_eq!(latency(nodes.get("one")), Some(16));
    assert_eq!(latency(nodes.get("failed")), None);
    assert_eq!(latency(nodes.get("DIRECT")), None);
    assert_eq!(nodes["DIRECT"].now, None);
}

// B24: a failed test is an outcome; an unknown node is an error.
#[test]
fn b24_node_test_outcomes() {
    let test = |answer| {
        served(answer, |client| {
            client.delay("t-1", "http://x.example/204?a=b", SECOND)
        })
    };
    let (delay, request) = test(json(200, r#"{"delay":42}"#));
    assert_eq!(delay.expect("a delay"), Delay::Millis(42));
    assert!(
        request.starts_with(
            "GET /proxies/t-1/delay?timeout=1000&url=http%3A%2F%2Fx.example%2F204%3Fa%3Db HTTP"
        ),
        "{request}"
    );
    let outcome = |status| test(json(status, "{}")).0;
    assert_eq!(outcome(504).expect("an outcome"), Delay::TimedOut);
    assert_eq!(outcome(503).expect("an outcome"), Delay::Failed);
    assert!(matches!(
        outcome(404),
        Err(ControllerError::Refused { status: 404, .. })
    ));
}

/// Runs `call` against a controller that answers [`PARALLEL_TESTS`] requests
/// together, `count` in all. The most it held at once.
fn most_at_once(count: usize, call: impl FnOnce(&Client) + Send) -> usize {
    let dir = TmpDir::new("controller");
    let (client, listener) = client(&dir);
    let (active, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let together = Barrier::new(PARALLEL_TESTS);
    thread::scope(|scope| {
        scope.spawn(|| call(&client));
        for _ in 0..count {
            let (mut stream, _) = listener.accept().expect("a connection");
            most.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            let (active, together) = (&active, &together);
            scope.spawn(move || {
                read_request(&mut stream);
                together.wait();
                active.fetch_sub(1, Ordering::SeqCst);
                stream
                    .write_all(&json(200, r#"{"delay":1}"#))
                    .expect("the answer is read");
            });
        }
    });
    most.into_inner()
}

// B24: at most as many tests as shoes runs at a time are sent; the others
// follow as places get free. Each group of 16 is answered together.
#[test]
fn b24_tests_over_the_limit_wait_here() {
    let count = PARALLEL_TESTS * 3;
    let one = || "t-1".to_owned();
    let each = |client: &Client| {
        thread::scope(|scope| {
            for _ in 0..count {
                scope.spawn(|| {
                    let delay = client.delay(&one(), "http://x", SECOND).expect("a delay");
                    assert_eq!(delay, Delay::Millis(1));
                });
            }
        });
    };
    assert_eq!(most_at_once(count, each), PARALLEL_TESTS);
    // B84: the tests of many nodes keep it, and each has its answer.
    let all = |client: &Client| {
        let names = vec![one(); count];
        let delays = client.delays(&names, "http://x", SECOND).expect("delays");
        assert_eq!(delays, vec![Delay::Millis(1); count]);
    };
    assert_eq!(most_at_once(count, all), PARALLEL_TESTS);
}

// B84: the results are in the order of the names; a controller that fails ends
// the tests. Mutations: the order of the answers kept; a failed test counted
// as a result and the rest sent: red.
#[test]
fn b84_delays_are_in_the_order_of_the_names() {
    let dir = TmpDir::new("controller");
    let (client, listener) = client(&dir);
    let names: Vec<String> = (0..PARALLEL_TESTS).map(|n| format!("n{n}")).collect();
    let delays = thread::scope(|scope| {
        let call = scope.spawn(|| client.delays(&names, "http://x", SECOND));
        let mut asked: Vec<_> = (0..names.len())
            .map(|_| {
                let (mut stream, _) = listener.accept().expect("a connection");
                let request = read_request(&mut stream);
                let n = request.split("/n").nth(1).and_then(|r| r.split('/').next());
                (n.expect("a name").parse::<u16>().expect("a number"), stream)
            })
            .collect();
        // The last name is answered first.
        asked.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        for (n, mut stream) in asked {
            let answer = match n {
                1 => json(503, "{}"),
                n => json(200, &format!(r#"{{"delay":{}}}"#, n + 100)),
            };
            stream.write_all(&answer).expect("the answer is read");
        }
        call.join().expect("no panic").expect("delays")
    });
    assert_eq!(delays[..3], [Delay::Millis(100), Delay::Failed, Delay::Millis(102)]);
    assert_eq!(delays.len(), PARALLEL_TESTS);

    let many = vec!["n".to_owned(); PARALLEL_TESTS * 3];
    let sent = thread::scope(|scope| {
        let call = scope.spawn(|| client.delays(&many, "http://x", SECOND));
        // All of them are on their way before one is answered.
        let asked: Vec<_> = (0..PARALLEL_TESTS)
            .map(|_| {
                let (mut stream, _) = listener.accept().expect("a connection");
                read_request(&mut stream);
                stream
            })
            .collect();
        for mut stream in asked {
            stream.write_all(&json(500, "{}")).expect("the answer is read");
        }
        let failed = call.join().expect("no panic");
        assert!(matches!(failed, Err(ControllerError::Refused { status: 500, .. })), "{failed:?}");
        listener.set_nonblocking(true).expect("set");
        listener.accept().is_ok()
    });
    assert!(!sent, "a test was sent after the failure");
}

// B25: 504 from a group means that no member answered.
#[test]
fn b25_group_test_without_answers_is_empty() {
    let test = |answer| answered(answer, |client| client.group_delay("g", "http://x", SECOND));
    let some = test(json(200, r#"{"one":12,"two":7}"#)).expect("delays");
    assert_eq!(
        some,
        BTreeMap::from([("one".to_owned(), 12), ("two".to_owned(), 7)])
    );
    let none = test(json(504, r#"{"message":"Timeout"}"#)).expect("no delays");
    assert!(none.is_empty());
    assert!(matches!(
        test(json(503, "{}")),
        Err(ControllerError::Refused { status: 503, .. })
    ));
}

// B26: the member goes into the body; shoes' refusal is passed on.
#[test]
fn b26_select_names_the_member() {
    let done = b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n".to_vec();
    let (result, request) = served(done, |client| client.select("sel", "t\"1"));
    result.expect("selected");
    assert!(
        request.starts_with("PUT /proxies/sel HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.ends_with("\r\n\r\n{\"name\":\"t\\\"1\"}"),
        "{request}"
    );
    let refusal = json(400, r#"{"message":"Must be a Selector"}"#);
    let error = answered(refusal, |client| client.select("t-1", "t-1")).expect_err("refused");
    assert_eq!(
        error.to_string(),
        "the shoes controller answered 400: Must be a Selector"
    );
}

// B30: a stream ends with a reason.
#[test]
fn b30_the_end_of_a_stream_has_a_reason() {
    let next = |frames: &[Vec<u8>]| {
        answered(upgraded(frames), |client| {
            let (mut changes, _closer) = client.notices(CHANGES).expect("opens");
            revision(&mut changes)
        })
    };
    assert_eq!(next(&[text(r#"{"revision":"a"}"#)]).expect("a notice"), "a");
    // A message in several frames is one, whatever comes between.
    let split = [
        frame(0x89, b"ping"),
        frame(0x01, br#"{"revis"#),
        frame(0x8a, b""),
        frame(0x80, br#"ion":"b"}"#),
    ];
    assert_eq!(next(&split).expect("a notice"), "b");
    let close = |code: u16| frame(0x88, &[&code.to_be_bytes()[..], b"reason"].concat());
    for over in [vec![], vec![close(1000)], vec![frame(0x88, b"")]] {
        assert!(matches!(next(&over), Err(ControllerError::Ended)));
    }
    assert!(matches!(
        next(&[close(1009)]),
        Err(ControllerError::TooLarge)
    ));
    assert!(matches!(
        next(&[text("{\"revision\":")]),
        Err(ControllerError::Lost(_))
    ));
    for foreign in [text("{}"), vec![0x81, 0x80]] {
        assert!(matches!(
            next(&[foreign]),
            Err(ControllerError::Malformed(_))
        ));
    }
}

// B30: an answer that is not a WebSocket is refused.
#[test]
fn b30_the_handshake_is_checked() {
    let answer = b"HTTP/1.1 101 Switching Protocols\r\nsec-websocket-accept: x\r\n\r\n";
    assert!(matches!(
        answered(answer.to_vec(), |client| client.notices(CHANGES).map(drop)),
        Err(ControllerError::Malformed(_))
    ));
}

// B30: the closer ends a read that waits.
#[test]
fn b30_a_stream_can_be_ended() {
    let dir = TmpDir::new("controller");
    let (client, listener) = client(&dir);
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a connection");
        read_request(&mut stream);
        stream
            .write_all(&upgraded(&[text(r#"{"revision":"a"}"#)]))
            .expect("the answer is read");
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).expect("an orderly end");
        rest
    });
    let (mut changes, closer) = client.notices(CHANGES).expect("opens");
    revision(&mut changes).expect("a first notice");
    let waiting = thread::spawn(move || revision(&mut changes));
    closer.close();
    assert!(matches!(
        waiting.join().expect("the reader finishes"),
        Err(ControllerError::Ended)
    ));
    assert!(server.join().expect("the server finishes").is_empty());
}
