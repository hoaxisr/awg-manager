//! Поддельный роутер с настройкой NTP.

use super::*;

/// The time servers of a router that takes the commands as a KN-1810 with 5.2.2
/// does: `no` without a server, or with one under another key, takes them all;
/// one that is there cannot be added and one that is not cannot be removed.
#[derive(Clone)]
pub(super) struct Clock {
    pub(super) fake: FakeCore,
    pub(super) servers: Arc<Mutex<Vec<String>>>,
    instead: Arc<Mutex<Option<Instead>>>,
    /// What the router has under `ntp` beside the servers.
    pub(super) settings: Arc<Mutex<Value>>,
}

/// What comes before one write, and the answer to it when it is not carried out.
pub(super) type Instead = Box<dyn FnOnce(&Clock) -> Option<(u16, Value)> + Send>;

/// No answer: the router may have carried the write out.
pub(super) fn silent() -> Option<(u16, Value)> {
    Some((
        504,
        json!({"code": "ndms_timeout", "message": "no answer"}),
    ))
}

/// The router refused the whole request over HTTP: the core names command 0.
pub(super) fn refused_whole() -> Option<(u16, Value)> {
    let details = json!({"errors": [{"index": 0, "message": "HTTP 500"}]});
    let no = json!({"code": "ndms_rejected", "message": "no", "details": details});
    Some((502, no))
}

impl Clock {
    pub(super) fn new(h: &H, servers: &[&str]) -> Clock {
        let clock = Clock {
            fake: h.fake.clone(),
            servers: Arc::default(),
            instead: Arc::default(),
            settings: Arc::new(Mutex::new(json!({}))),
        };
        clock.set(servers);
        let c = clock.clone();
        h.fake.on("POST", "/ndms/write", move |r| c.write(r));
        clock
    }

    pub(super) fn set(&self, servers: &[&str]) {
        *self.servers.lock().expect("no panic") = servers.iter().map(|s| (*s).into()).collect();
        self.show();
    }

    pub(super) fn next_write(&self, instead: impl FnOnce(&Clock) -> Option<(u16, Value)> + Send + 'static) {
        *self.instead.lock().expect("no panic") = Some(Box::new(instead));
    }

    pub(super) fn there(&self) -> Vec<String> {
        self.servers.lock().expect("no panic").clone()
    }

    pub(super) fn show(&self) {
        let there = self.there();
        let mut tree = self.settings.lock().expect("no panic").clone();
        if !there.is_empty() {
            tree["server"] = json!(there);
        }
        self.fake.rule("GET", "/ndms/rci/ntp", 200, tree);
    }

    fn write(&self, request: &Recorded) {
        let commands = request.body["cmds"].as_array().expect("commands");
        let ok = (200, json!({"replies": []}));
        if commands.iter().all(|c| c["ntp"].is_null()) {
            return self.fake.rule("POST", "/ndms/write", ok.0, ok.1);
        }
        let instead = self.instead.lock().expect("no panic").take();
        if let Some((status, body)) = instead.and_then(|instead| instead(self)) {
            return self.fake.rule("POST", "/ndms/write", status, body);
        }
        let mut errors = Vec::new();
        for (index, command) in commands.iter().enumerate() {
            let entries = match &command["ntp"]["server"] {
                Value::Array(list) => list.clone(),
                one => vec![one.clone()],
            };
            let mut servers = self.servers.lock().expect("no panic");
            for entry in entries {
                let at = |name: &str| servers.iter().position(|s| s == name);
                match (entry["server"].as_str(), entry["no"] == true) {
                    (None, true) => servers.clear(),
                    (None, false) => {}
                    (Some(name), no) => match (at(name), no) {
                        (Some(at), true) => drop(servers.remove(at)),
                        (None, false) => servers.push(name.to_owned()),
                        (Some(_), false) => {
                            errors.push(json!({"index": index, "message": "already exists"}));
                        }
                        (None, true) => {
                            errors.push(json!({"index": index, "message": "not found"}));
                        }
                    },
                }
            }
        }
        self.show();
        if errors.is_empty() {
            self.fake.rule("POST", "/ndms/write", ok.0, ok.1);
        } else {
            let no = json!({"code": "ndms_rejected", "message": "no", "details": {"errors": errors}});
            self.fake.rule("POST", "/ndms/write", 502, no);
        }
    }
}

/// The commands about time servers: those that add and those that remove.
pub(super) fn ntp_commands(h: &H) -> (Vec<Value>, Vec<Value>) {
    let all = h.commands().into_iter().filter(|c| !c["ntp"].is_null());
    all.partition(|c| !c.to_string().contains("\"no\""))
}

pub(super) fn ntp_entry(server: &str) -> Value {
    json!({"ntp": {"server": [{"server": server}]}})
}

pub(super) fn ntp_removal(server: &str) -> Value {
    json!({"ntp": {"server": [{"server": server, "no": true}]}})
}

pub(super) fn owned_ntp(h: &H) -> Value {
    h.data()["owned"]["ntp"].clone()
}

/// Which write of the data file it has: each is a new file under its name.
pub(super) fn data_file(h: &H) -> (u64, i64, i64) {
    mtime(&h.path("data/shoes.json"))
}

impl Clock {
    /// Every write from now on is answered with this instead.
    pub(super) fn refuse(&self, refusal: fn(&Clock) -> Option<(u16, Value)>) {
        self.next_write(move |clock| {
            clock.refuse(refusal);
            refusal(clock)
        });
    }
}

/// Модуль с роутером, у которого серверы времени `own`: право свободно.
pub(super) async fn ready_to_enable(own: &[&str]) -> (H, Clock, Running) {
    let h = H::new().await;
    let clock = Clock::new(&h, own);
    let m = h.started().await;
    give_the_right(&h);
    (h, clock, m)
}

/// Очередное событие не спрашивает роутер о серверах времени.
pub(super) async fn assert_not_asked_again(h: &H) {
    let asked = h.count("GET /ndms/rci/ntp");
    h.events(1).await;
    assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
}

/// `disable` снимает все серверы времени и запись о них.
pub(super) async fn disable_removes_all(h: &H, clock: &Clock) {
    disable_leaves(h, clock, &[]).await;
    assert_eq!(owned_ntp(h), json!([]));
}

/// `disable` оставляет на роутере только `left`.
pub(super) async fn disable_leaves(h: &H, clock: &Clock, left: &[&str]) {
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(clock.there(), left);
}
