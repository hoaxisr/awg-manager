//! Записи `ip http proxy` и имя KeenDNS (публикации, B1). Кэша нет: каждое сведение читает
//! роутер заново. Чужие записи отсюда только читаются — чьё имя, решает вызывающий (B4).

use std::net::SocketAddrV4;

use awgm_proto::publications::Label;
use serde_json::{Value, json};

use super::facade::Ndms;
use super::transport::RciError;
use super::write::{WriteError, tolerate_none};

/// Запись из `show/rc/ip/http`.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub name: String,
    pub raw: Value,
}

impl Record {
    pub fn public(&self) -> bool {
        self.raw["security-level"]["public"] == true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeenDns {
    /// `booked.domain`.
    pub name: String,
    pub direct: bool,
}

fn command(name: &Label, body: Value) -> Value {
    json!({"ip": {"http": {"proxy": {name.as_str(): body}}}})
}

/// Поля записи B1 без `auth`: их же ищет `matches`.
fn b1(to: SocketAddrV4) -> Value {
    json!({
        "upstream": {"proto": "http", "upstream": to.ip().to_string(), "port": to.port().to_string()},
        "domain": {"ndns": true},
        "ssl": {"redirect": true},
        "security-level": {"public": true},
        "preserve-host": true,
    })
}

pub fn publish(name: &Label, to: SocketAddrV4) -> Value {
    let mut body = b1(to);
    body["auth"] = json!({"no": true});
    command(name, body)
}

pub fn unpublish(name: &Label) -> Value {
    command(name, json!({"no": true}))
}

/// Записей нет — ключа `proxy` нет. Запись неожиданной формы остаётся в списке: имя занято.
pub fn records(rc: &Value) -> Result<Vec<Record>, String> {
    let http = rc.as_object().ok_or("ip http: не объект")?;
    let Some(proxy) = http.get("proxy") else { return Ok(Vec::new()) };
    let proxy = proxy.as_object().ok_or("ip http proxy: не объект")?;
    Ok(proxy.iter().map(|(name, raw)| Record { name: name.clone(), raw: raw.clone() }).collect())
}

/// Все поля B1 на месте, авторизации нет; прочие поля записи не смотрятся.
pub fn matches(r: &Record, to: SocketAddrV4) -> bool {
    fn has(raw: &Value, want: &Value) -> bool {
        match want.as_object() {
            Some(w) => w.iter().all(|(k, v)| has(&raw[k], v)),
            None => raw == want,
        }
    }
    has(&r.raw, &b1(to)) && matches!(r.raw.get("auth"), None | Some(Value::Bool(false)))
}

/// Нет `booked` или `domain` — KeenDNS не настроен.
pub fn keendns(ndns: &Value) -> Option<KeenDns> {
    let s = |k: &str| ndns[k].as_str().map(str::trim).filter(|v| !v.is_empty());
    Some(KeenDns { name: format!("{}.{}", s("booked")?, s("domain")?), direct: s("access") == Some("direct") })
}

/// Снятие отсутствующей записи (стенд 26.12): `no such proxy: "<имя>"` — исход тот же.
fn no_proxy(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("no such proxy: \"")
}

impl Ndms {
    /// Записи и включён ли SSL веб-сервера роутера.
    pub async fn proxy_records(&self) -> Result<(Vec<Record>, bool), RciError> {
        const PATH: &str = "show/rc/ip/http";
        let v = self.rci.get(PATH).await?;
        let list = records(&v).map_err(|msg| RciError::Body { op: format!("GET /rci/{PATH}"), msg })?;
        Ok((list, v["ssl"]["enable"] == true))
    }

    /// 404 — на прошивке нет подсистемы: имени нет.
    pub async fn keendns(&self) -> Result<Option<KeenDns>, RciError> {
        match self.rci.get("show/ndns").await {
            Ok(v) => Ok(keendns(&v)),
            Err(RciError::Http { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn proxy_publish(&self, name: &Label, to: SocketAddrV4) -> Result<(), WriteError> {
        self.write(&publish(name, to), tolerate_none).await.map(drop)
    }

    /// Записи уже нет — успех.
    pub async fn proxy_unpublish(&self, name: &Label) -> Result<(), WriteError> {
        self.write(&unpublish(name), no_proxy).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::facade::{self, NdmsConfig};
    use crate::ndms::hooks::SpoolLock;
    use crate::ndms::transport::RciConfig;
    use crate::testutil::{FakeNdms, Reply, Spool, TmpDir};
    use std::sync::Arc;

    fn label() -> Label {
        "cloud".parse().unwrap()
    }

    const TO: SocketAddrV4 = SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 9009);

    async fn chan() -> (FakeNdms, Ndms, (TmpDir, Spool)) {
        let f = FakeNdms::start("{}").await;
        let (d, sp) = (TmpDir::new("httpproxy"), Spool::new());
        let n = facade::connect(NdmsConfig {
            rci: RciConfig { addr: f.addr(), ..RciConfig::router() },
            bus_socket: d.join("no-bus.sock"),
            spool: Arc::new(SpoolLock::take(sp.dir().to_owned()).unwrap()),
            ndm_dir: d.join("ndm"),
            sysfs: d.join("sysfs"),
            uptime: || None,
        });
        (f, n, (d, sp))
    }

    // Мутации: без `preserve-host`; `auth: true` → красный.
    #[test]
    fn httpproxy_publish_body_exact() {
        assert_eq!(
            publish(&label(), TO),
            json!({"ip": {"http": {"proxy": {"cloud": {
                "upstream": {"proto": "http", "upstream": "127.0.0.1", "port": "9009"},
                "domain": {"ndns": true},
                "ssl": {"redirect": true},
                "security-level": {"public": true},
                "preserve-host": true,
                "auth": {"no": true},
            }}}}})
        );
    }

    // Мутация: `no` у всего `proxy` → красный.
    #[test]
    fn httpproxy_unpublish_body_exact() {
        assert_eq!(unpublish(&label()), json!({"ip": {"http": {"proxy": {"cloud": {"no": true}}}}}));
    }

    // Мутация: сравнивать только порт → красный.
    #[test]
    fn httpproxy_matches_only_b1() {
        // Форма `show/rc/ip/http` — `http_proxy_test.go` (живой роутер); `auth` там bool.
        let ours = json!({
            "upstream": {"proto": "http", "upstream": "127.0.0.1", "port": "9009"},
            "domain": {"ndns": true}, "ssl": {"redirect": true}, "security-level": {"public": true}, "preserve-host": true,
        });
        let check = |raw: &Value| matches(&Record { name: "cloud".into(), raw: raw.clone() }, TO);
        assert!(check(&ours));
        let with = |ptr: &str, v: Value| {
            let mut r = ours.clone();
            r.as_object_mut().unwrap().entry("auth").or_insert(Value::Bool(false));
            *r.pointer_mut(ptr).unwrap() = v;
            r
        };
        assert!(check(&with("/auth", json!(false))));
        for (ptr, v) in [
            ("/auth", json!(true)),
            ("/upstream/proto", json!("https")),
            ("/upstream/upstream", json!("192.168.0.1")),
            ("/upstream/port", json!("2222")),
            ("/domain/ndns", json!(false)),
            ("/ssl/redirect", json!(false)),
            ("/security-level", json!({"private": true})),
            ("/preserve-host", json!(false)),
        ] {
            assert!(!check(&with(ptr, v)), "{ptr}");
        }
        let mut bare = ours.clone();
        bare.as_object_mut().unwrap().remove("preserve-host");
        assert!(!check(&bare));
    }

    // Мутации: 404 как ошибка; имя без `domain` → красный.
    #[tokio::test]
    async fn keendns_name_from_show_ndns() {
        let (f, n, _d) = chan().await;
        // Форма `show/ndns` — `keendns_test.go`; `access: direct` — `KeenDNSAccessDirect`.
        let answer = |r| {
            f.clear_rules();
            f.get_rule("/rci/show/ndns", r);
        };
        answer(Reply::Raw(r#"{"name":"example","booked":"example","domain":"crazedns.ru","address":"203.0.113.72"}"#));
        assert_eq!(n.keendns().await.unwrap(), Some(KeenDns { name: "example.crazedns.ru".into(), direct: false }));
        answer(Reply::Raw(r#"{"booked":"example","domain":"crazedns.ru","access":"direct"}"#));
        assert!(n.keendns().await.unwrap().unwrap().direct);
        for empty in [r#"{"booked":"","domain":""}"#, r#"{"booked":"example","domain":""}"#, r#"{"domain":"crazedns.ru"}"#] {
            answer(Reply::Raw(empty));
            assert_eq!(n.keendns().await.unwrap(), None, "{empty}");
        }
        answer(Reply::Http { status: 404, detail: "" });
        assert_eq!(n.keendns().await.unwrap(), None);
        answer(Reply::Http { status: 500, detail: "" });
        assert!(matches!(n.keendns().await, Err(RciError::Http { status: 500, .. })));
    }

    // Мутации: `tolerate_none`; терпеть любой отказ → красный.
    #[tokio::test]
    async fn httpproxy_unpublish_absent_is_done() {
        let (f, n, _d) = chan().await;
        n.proxy_unpublish(&label()).await.unwrap();
        assert_eq!(f.posts().iter().filter(|p| !awgm_devkit::is_save(p)).count(), 1);
        for refusal in ["boom", "no such command: proxy"] {
            f.clear_rules();
            f.rule("proxy", Reply::Status(refusal));
            assert!(matches!(n.proxy_unpublish(&label()).await, Err(WriteError::Status { .. })), "{refusal}");
        }
    }

    // Мутации: `proxy_publish` не шлёт команду; `ssl` всегда false → красный.
    #[tokio::test]
    async fn httpproxy_channel_reads_what_it_writes() {
        let (f, n, _d) = chan().await;
        assert_eq!(n.proxy_records().await.unwrap(), (vec![], false));
        n.proxy_publish(&label(), TO).await.unwrap();
        let (list, _) = n.proxy_records().await.unwrap();
        assert!(list.len() == 1 && list[0].name == "cloud" && matches(&list[0], TO), "{list:?}");
        n.proxy_unpublish(&label()).await.unwrap();
        assert_eq!(n.proxy_records().await.unwrap().0, vec![]);
        f.get_rule("/rci/show/rc/ip/http", Reply::Raw(r#"{"ssl":{"enable":true,"port":"443"}}"#));
        assert_eq!(n.proxy_records().await.unwrap(), (vec![], true));
    }
}
