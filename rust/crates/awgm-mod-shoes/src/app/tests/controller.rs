//! Поддельный контроллер shoes на `clash.sock`.

use super::*;

/// `/proxies` of the fake controller, unless a file `proxies` has another.
const PROXIES: &str = r#"{"proxies":{
  "t-aaaaaa":{"type":"Direct","name":"t-aaaaaa","history":[{"time":"2026-01-01T00:00:00Z","delay":41}]},
  "auto":{"type":"Selector","name":"auto","now":"via.t-aaaaaa","all":["via.t-aaaaaa","via.t-bbbbbb"],"history":[]}}}"#;

pub(super) type Streams = Arc<Mutex<Vec<UnixStream>>>;

/// The open streams of the controller: the changes of the lists, the health.
#[derive(Clone, Default)]
pub(super) struct Open {
    pub(super) lists: Streams,
    pub(super) health: Streams,
}

/// One notice as a WebSocket message.
pub(super) fn notice(mut stream: &UnixStream, said: &Value) {
    let text = said.to_string();
    let _ = stream.write_all(&[0x81, 126]);
    let _ = stream.write_all(&(text.len() as u16).to_be_bytes());
    let _ = stream.write_all(text.as_bytes());
}

pub(super) fn revised(revision: u64) -> Value {
    json!({"revision": revision.to_string(), "ruleSets": []})
}

const UPGRADED: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\n\
    Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";

/// Answers like the controller of shoes: the accepted file is the live one.
pub(super) fn controller(run: PathBuf, open: Open) -> std::sync::mpsc::Receiver<(String, String)> {
    let listener = StdListener::bind(run.join("clash.sock")).expect("a free socket");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The generation shoes runs and the hash of its file.
        let mut accepted = (0, String::new());
        for stream in listener.incoming() {
            let mut stream = stream.expect("a connection");
            let mut reader = BufReader::new(stream.try_clone().expect("a second handle"));
            let mut request = String::new();
            reader.read_line(&mut request).expect("a request line");
            let (mut line, mut length) = (String::new(), 0);
            while line != "\r\n" {
                line.clear();
                reader.read_line(&mut line).expect("a header line");
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().expect("a length");
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).expect("a body");
            let path = request.trim_end().trim_end_matches(" HTTP/1.1").to_owned();
            let body = String::from_utf8(body).expect("text");
            // A file `sets` holds what `GET /shoes/rule-sets` answers.
            let mut sets = std::fs::read_to_string(run.join("../sets")).ok();
            let mut said = body.clone();
            if path == "GET /shoes/rule-sets" {
                // A file `unlisted` fails one of these for each byte it has.
                let fails = std::fs::read(run.join("../unlisted")).unwrap_or_default();
                if let Some(left) = fails.get(1..) {
                    std::fs::write(run.join("../unlisted"), left).expect("written");
                    sets = None;
                }
                // The revision it is answered with.
                let sets = sets.iter().map(|s| serde_json::from_str(s).expect("json"));
                said = sets
                    .map(|s: Value| s["revision"].as_str().expect("text").to_owned())
                    .collect();
            }
            let _ = tx.send((path.clone(), said));
            if path.starts_with("PUT /proxies/") {
                // What the data file has when a choice comes; a file `hold`
                // keeps the answer back.
                let _ = std::fs::copy(run.join("../data/shoes.json"), run.join("../at_put"));
                while run.join("../hold").exists() {
                    std::thread::yield_now();
                }
            }
            if path == "GET /shoes/rule-sets/changes"
                && let Some(sets) = &sets
            {
                // Whoever looks for the stream waits until it is there.
                let mut streams = open.lists.lock().expect("no panic");
                let _ = stream.write_all(UPGRADED);
                let sets: Value = serde_json::from_str(sets).expect("json");
                let revision = sets["revision"].as_str().expect("text");
                notice(&stream, &revised(revision.parse().expect("a number")));
                streams.push(stream);
                continue;
            }
            // A file `health` has the state; `deaf` refuses to tell it.
            if path == "GET /shoes/health" && !run.join("../deaf").exists() {
                let mut streams = open.health.lock().expect("no panic");
                let _ = stream.write_all(UPGRADED);
                let now = std::fs::read(run.join("../health")).ok();
                let now = now.map_or(json!({}), |s| serde_json::from_slice(&s).expect("json"));
                notice(&stream, &now);
                streams.push(stream);
                continue;
            }
            // A file `unread` fails one status read, after as many as it says.
            let skip = std::fs::read_to_string(run.join("unread"))
                .ok()
                .filter(|_| path == "GET /configs")
                .map(|n| n.parse().unwrap_or(0));
            match skip {
                Some(0) => std::fs::remove_file(run.join("unread")).expect("removed"),
                Some(n) => {
                    std::fs::write(run.join("unread"), (n - 1).to_string()).expect("written");
                }
                None => {}
            }
            let (status, answer) = if skip == Some(0) {
                ("503 Service Unavailable", String::new())
            } else if path == "GET /configs" {
                let yaml = std::fs::read(run.join("shoes.yaml")).unwrap_or_default();
                let sha: String = Sha256::digest(yaml)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                // With a file `waits` shoes has not read the live file yet.
                // With `reject` the latest attempt read it and failed.
                let waits = run.join("../waits").exists();
                let refused =
                    !waits && run.join("../reject").exists() && run.join("../hups").exists();
                // A file `again` is a reload shoes made of itself.
                let again = std::fs::remove_file(run.join("../again")).is_ok();
                if !waits && !refused && accepted.1 != sha {
                    accepted = (accepted.0 + 1, sha.clone());
                } else if again {
                    accepted.0 += 1;
                }
                let hups = std::fs::read_to_string(run.join("../hups")).unwrap_or_default();
                let attempts = hups.lines().count();
                let last = refused.then(|| {
                    let error = json!({"stage": "prepare", "kind": "other"});
                    json!({"applied": false, "configSha256": [sha], "error": error})
                });
                let reload = json!({"generation": accepted.0, "configSha256": [accepted.1],
                                    "attempts": attempts, "last": last});
                ("200 OK", json!({ "shoesReload": reload }).to_string())
            } else if path == "GET /shoes/rule-sets" {
                match sets {
                    Some(sets) => ("200 OK", sets),
                    None => ("503 Service Unavailable", String::new()),
                }
            } else if path == "GET /proxies" {
                let other = std::fs::read_to_string(run.join("../proxies"));
                ("200 OK", other.unwrap_or_else(|_| PROXIES.to_owned()))
            } else if path == "GET /rules" || path == "GET /connections" {
                // Files of these names have the answers.
                match std::fs::read_to_string(run.join("..").join(&path["GET /".len()..])) {
                    Ok(answer) => ("200 OK", answer),
                    Err(_) => ("503 Service Unavailable", String::new()),
                }
            } else if path == "GET /shoes/traffic" {
                // So does `traffic`; without it shoes is one that does not count.
                match std::fs::read_to_string(run.join("../traffic")) {
                    Ok(answer) => ("200 OK", answer),
                    Err(_) => ("404 Not Found", String::new()),
                }
            } else if path.starts_with("GET /proxies/") {
                ("200 OK", r#"{"delay":57}"#.to_owned())
            } else if path.starts_with("PUT /proxies/")
                // A file `stuck` names a member that is refused.
                && std::fs::read_to_string(run.join("../stuck")).is_ok_and(|m| body.contains(&m))
            {
                ("500 Internal Server Error", String::new())
            } else if path.starts_with("GET /group/") {
                ("200 OK", r#"{"via.t-aaaaaa":12}"#.to_owned())
            } else {
                ("204 No Content", String::new())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    rx
}
