//! Правило по списку соседа «Автосписок» (B107).

use super::*;
use crate::autolist::SITES;

const PATH: &str = "model/autolist";

fn neighbour(h: &H, status: u16, body: Value) {
    h.fake.rule("GET", "/shared/autolist.sites", status, body);
}

fn sites(h: &H, domains: &[&str]) {
    neighbour(h, 200, json!({ "domains": domains }));
}

fn changed(h: &H) {
    h.fake.emit(CoreEvent::SharedChanged { key: SITES.into() });
}

fn by_autolist() -> Value {
    model(json!({"rules": [{"autolist": true, "target": {"tunnel": "t-aaaaaa"}}]}))
}

/// Файл данных с правилом и списком, прочитанным в прошлый раз.
fn kept(h: &H, domains: &[&str]) {
    let data = json!({"schema": SCHEMA, "model": by_autolist(), "owned": {"tun": null, "routes": []}, "autolist": domains});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
}

impl H {
    /// Ждёт, пока `wanted` не сложится в файле данных или в отчёте.
    async fn until(&self, what: &str, wanted: impl Fn(&Value, &Value) -> bool) {
        within(what, async {
            while !wanted(&self.data(), &self.get("state").await.1["autolist"]) {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// Ждёт, пока в файле движка не окажется `text`.
    async fn given_to_shoes(&self, text: &str) {
        within(text, async {
            while !self.yaml().contains(text) {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// Говорит модулю о смене списка и ждёт, пока он не спросит соседа.
    async fn reread(&self) {
        let asked = self.count("GET /shared/autolist.sites");
        changed(self);
        within("a read", async {
            while self.count("GET /shared/autolist.sites") == asked {
                tokio::task::yield_now().await;
            }
        })
        .await;
        self.events(1).await;
    }
}

// B107. Мутации: не читать при старте; не читать по событию; читать по чужому ключу (лишний запрос); смена списка
// перезапускает движок; домен не доходит до файла движка → красный.
#[tokio::test]
async fn b107_the_list_is_read_and_a_change_is_a_reload() {
    let mut h = H::holder().await;
    h.store(&by_autolist());
    sites(&h, &["a.example.com"]);
    let m = h.started().await;
    h.serving().await;
    h.given_to_shoes(r#"{domain_suffix: ["a.example.com"]}"#).await;
    h.events(1).await;

    let hups = h.hups();
    sites(&h, &["b.example.com", "a.example.com"]);
    changed(&h);
    h.until("the second read", |_, state| *state == json!({"sites": 2, "absent": false})).await;
    h.given_to_shoes(r#"{domain_suffix: ["a.example.com", "b.example.com"]}"#).await;
    h.read_after_reload().await;
    assert_eq!((h.starts().len(), h.hups()), (1, hups + 1));

    let asked = h.count("GET /shared/autolist.sites");
    h.fake.emit(CoreEvent::SharedChanged { key: "firc.groups".into() });
    h.events(1).await;
    assert_eq!(h.count("GET /shared/autolist.sites"), asked);
    assert_eq!(m.stop().await, exit::OK);
}

// B107. Мутации: порядок доменов — новый список; запись без изменений; тот же список шлёт движку сигнал → красный.
#[tokio::test]
async fn b107_the_same_list_writes_nothing() {
    let mut h = H::holder().await;
    kept(&h, &["a.example.com", "b.example.com"]);
    sites(&h, &["b.example.com", "a.example.com"]);
    let m = h.started().await;
    h.serving().await;
    h.settled(1).await;
    let (file, hups) = (mtime(&h.path("data/shoes.json")), h.hups());
    h.reread().await;
    assert_eq!((mtime(&h.path("data/shoes.json")), h.hups()), (file, hups));
    assert_eq!(m.stop().await, exit::OK);
}

// B107. Мутации: соседа нет или он остановлен — список пуст; `absent` и при остановленном; мусор или лишнее принято;
// соседа, который отдал пустой список, не слушают → красный.
#[tokio::test]
async fn b107_without_the_neighbour_the_last_list_stays() {
    let mut h = H::holder().await;
    kept(&h, &["a.example.com"]);
    let m = h.started().await;
    h.until("an absent neighbour", |_, state| *state == json!({"sites": 1, "absent": true})).await;
    h.serving().await;
    assert!(h.yaml().contains(r#"{domain_suffix: ["a.example.com"]}"#), "{}", h.yaml());

    neighbour(&h, 503, json!({"code": "module_not_running", "message": "x"}));
    changed(&h);
    h.until("a stopped neighbour", |_, state| *state == json!({"sites": 1, "absent": false})).await;

    let many: Vec<String> = (0..2001).map(|n| format!("s{n}.example")).collect();
    for bad in [json!({"domains": many}), json!({"domains": [7]}), json!([])] {
        neighbour(&h, 200, bad);
        h.reread().await;
        assert_eq!(h.data()["autolist"], json!(["a.example.com"]));
    }

    sites(&h, &[]);
    changed(&h);
    h.until("an empty list", |data, _| data.get("autolist").is_none()).await;
    assert_eq!(h.get("model").await.1["rules"][0]["autolist"], true);
    assert_eq!(m.stop().await, exit::OK);
}

// B107. Мутация: событие читает список, не дожидаясь, пока движок возьмёт прошлый, — перезагрузка на каждое → красный.
#[tokio::test]
async fn b107_a_burst_of_events_is_one_reload() {
    let mut h = H::holder().await;
    kept(&h, &["s0.example"]);
    sites(&h, &["s0.example"]);
    let m = h.started().await;
    h.serving().await;
    h.settled(1).await;
    let hups = h.hups();
    // Движок занят: перезагрузку он получит, когда его отпустят.
    h.signal(libc::SIGSTOP);
    sites(&h, &["s1.example"]);
    h.reread().await;
    h.given_to_shoes("s1.example").await;
    let asked = h.count("GET /shared/autolist.sites");
    for n in 2..=6 {
        sites(&h, &[&format!("s{n}.example")]);
        changed(&h);
        h.events(1).await;
    }
    assert_eq!(h.count("GET /shared/autolist.sites"), asked);
    h.signal(libc::SIGCONT);
    h.given_to_shoes("s6.example").await;
    h.read_after_reload().await;
    assert_eq!((h.count("GET /shared/autolist.sites"), h.hups()), (asked + 1, hups + 2));
    assert_eq!(m.stop().await, exit::OK);
}

// B107. Мутации: новое правило не последнее; `rev` не сверяется; смена выхода добавляет второе правило; список не
// читается, когда правило появилось; список остаётся после снятия правила → красный.
#[tokio::test]
async fn b107_the_page_sets_the_exit_with_one_request() {
    let (h, m) = H::with_rule().await;
    sites(&h, &["a.example.com"]);
    let (status, none) = h.get(PATH).await;
    assert_eq!((status, &none["index"], &none["target"]), (200, &Value::Null, &Value::Null), "{none}");
    assert_eq!(h.get("state").await.1["autolist"], Value::Null);
    let put = async |rev: &Value, target: Value| {
        h.call("PUT", &format!("/api/m/shoes/{PATH}"), &json!({"rev": rev, "target": target}).to_string()).await
    };

    let (status, made) = put(&none["rev"], json!({"tunnel": "t-aaaaaa"})).await;
    assert_eq!((status, &made["index"], &made["target"]), (200, &json!(1), &json!({"tunnel": "t-aaaaaa"})), "{made}");
    h.until("the list of a new rule", |_, state| *state == json!({"sites": 1, "absent": false})).await;

    let (status, stale) = put(&none["rev"], json!("block")).await;
    assert_eq!((status, &stale["code"]), (409, &json!("shoes.rules_changed")), "{stale}");
    let (status, other) = put(&made["rev"], json!("block")).await;
    assert_eq!((status, &other["index"], &other["target"]), (200, &json!(1), &json!("block")), "{other}");
    assert_eq!(h.get(PATH).await.1, other);
    let (status, refused) = put(&other["rev"], json!({"tunnel": "t-bbbbbb"})).await;
    assert_eq!((status, &refused["details"]["field"]), (400, &json!("rules[1].target")), "{refused}");
    assert_eq!(h.get("model").await.1["rules"].as_array().expect("rules").len(), 2);

    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    assert_eq!(h.data().get("autolist"), None);
    assert_eq!(m.stop().await, exit::OK);
}
