//! Привязанное к интерфейсу в настройках роутера помимо него самого: статические маршруты, маршруты по доменам и
//! серверы DNS. Со сносом интерфейса роутер убирает их сам; такую же запись на другом интерфейсе держит рядом (стенд
//! 5.02.C.2, 02.01.2027).

use std::fmt;

use awgm_proto::ndms::answer::listed;
use awgm_proto::ndms::route::destination;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::facade::Ndms;
use super::transport::RciError;
use super::write::escape;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum Bound {
    /// Сеть; маршрут по умолчанию — [`Bound::DEFAULT`].
    Route(String),
    /// Группа имён (`dns-proxy route`).
    DnsRoute(String),
    NameServer(String),
}

impl Bound {
    pub const DEFAULT: &str = "default";
}

impl fmt::Display for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Bound::Route(r) if r == Bound::DEFAULT => f.write_str("маршрут по умолчанию"),
            Bound::Route(r) => write!(f, "статический маршрут {r}"),
            Bound::DnsRoute(g) => write!(f, "маршрут по доменам «{}»", escape(g)),
            Bound::NameServer(a) => write!(f, "DNS-сервер {a}"),
        }
    }
}

/// Раздел и список настроек: читается `show/rc/<раздел>/<список>`, туда же и пишется.
type List = (&'static str, &'static str);

const DOMAINS: List = ("dns-proxy", "route");
const SERVERS: List = ("ip", "name-server");
const LISTS: [List; 4] = [("ip", "route"), ("ipv6", "route"), DOMAINS, SERVERS];

/// Запись настроек, привязанная к интерфейсу.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub what: Bound,
    pub list: List,
    /// Место среди всех записей списка; `None` — роутер отдал их без порядка.
    pub place: Option<usize>,
    /// Хеш содержимого вместе с интерфейсом: им запись называют, а в команде он правил бы прежнюю.
    pub index: Option<String>,
    /// Всё, что отдал роутер, кроме `index`: знакомое и нет.
    fields: Map<String, Value>,
}

impl Entry {
    pub fn is_on(&self, interface: &str) -> bool {
        self.fields["interface"] == interface
    }

    /// Поля такой же записи на `interface`.
    pub fn moved(&self, interface: &str) -> Map<String, Value> {
        let mut fields = self.fields.clone();
        fields.insert("interface".into(), json!(interface));
        fields
    }

    pub fn is(&self, fields: &Map<String, Value>) -> bool {
        self.fields == *fields
    }

    /// Сервер DNS — только для своего домена.
    pub fn has_domain(&self) -> bool {
        self.fields.get("domain").and_then(Value::as_str).is_some_and(|d| !d.is_empty())
    }
}

/// Поставить доменный маршрут `index` на место `place` общего списка, с нуля: новая запись встаёт в конец, а выигрывает
/// первая совпавшая группа.
pub(crate) fn place_domain(index: &str, place: usize) -> Value {
    json!({"dns-proxy": {"route": {"rule": {"index": index, "new-index": place.to_string()}}}})
}

/// Место в списке и поля записи.
type Row = (Option<usize>, Map<String, Value>);

/// Записи списка с местами. Доменные маршруты бывают и объектом, где группа — ключ: порядок групп в нём не виден.
/// `Err` — список не прочитан ([`listed`]).
fn rows(list: List, v: &Value) -> Result<Vec<Row>, String> {
    let fields = |e: &Value| e.as_object().cloned().unwrap_or_default();
    let Some(by) = v.as_object().filter(|_| list == DOMAINS) else {
        return Ok(listed(v)?.iter().map(fields).enumerate().map(|(i, e)| (Some(i), e)).collect());
    };
    let mut out = Vec::new();
    for (group, all) in by {
        for mut e in listed(all)?.iter().map(fields) {
            e.entry("group").or_insert_with(|| json!(group));
            out.push(((by.len() == 1).then_some(out.len()), e));
        }
    }
    Ok(out)
}

fn what(list: List, e: &Value) -> Option<Bound> {
    let text = |key: &str| e[key].as_str().map(str::to_owned);
    match list {
        DOMAINS => text("group").map(Bound::DnsRoute),
        SERVERS => text("address").map(Bound::NameServer),
        _ if e["default"] == true => Some(Bound::Route(Bound::DEFAULT.to_owned())),
        _ => destination(e).map(|n| Bound::Route(n.to_string())),
    }
}

/// Записи списка на интерфейсах `on`.
fn entries(list: List, v: &Value, on: &[&str]) -> Result<Vec<Entry>, String> {
    let ours = rows(list, v)?.into_iter().filter(|(_, e)| e.get("interface").and_then(Value::as_str).is_some_and(|i| on.contains(&i)));
    ours.map(|(place, mut fields)| {
        let index = fields.remove("index").and_then(|i| i.as_str().map(str::to_owned));
        let what = what(list, &Value::Object(fields.clone())).ok_or("незнакомая форма записи")?;
        Ok(Entry { what, list, place, index, fields })
    })
    .collect()
}

impl Ndms {
    /// Привязанное к интерфейсам `on` — свежим чтением, в порядке роутера.
    pub async fn bound(&self, on: &[&str]) -> Result<Vec<Entry>, RciError> {
        let mut all = Vec::new();
        for list in LISTS {
            let path = format!("show/rc/{}/{}", list.0, list.1);
            match self.rc(&path, |v| entries(list, &v, on)).await {
                // Раздела в прошивке нет (компонент IPv6 не установлен) — нет и записей.
                Err(RciError::Http { status: 404, .. }) => {}
                read => all.extend(read?),
            }
        }
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, ndms_on_fake};

    const ID: &str = "OpkgTun9";
    const ROUTES: List = LISTS[0];

    fn read(list: List, v: Value) -> Result<Vec<(Option<usize>, Bound)>, String> {
        Ok(entries(list, &v, &[ID])?.into_iter().map(|e| (e.place, e.what)).collect())
    }

    // Формы — KN-1810 02.01.2027; объекты — из 2.x. Мутации: чужой интерфейс тоже; место — среди своих; объект групп не
    // разобран / место в нём названо; `default` не узнан → красный.
    #[test]
    fn bound_lists_only_this_interface() {
        let route = |s: &str| Bound::Route(s.into());
        let v4 = json!([
            {"network": "192.168.77.0", "mask": "255.255.255.0", "interface": ID, "auto": true, "metric": 10, "index": "a", "comment": "дача"},
            {"host": "203.0.113.7", "interface": "Wireguard0", "index": "b", "comment": ""},
            {"network": "10.5.0.0", "mask": "255.255.0.0", "gateway": "10.99.0.1", "interface": ID, "index": "c", "comment": ""},
            {"default": true, "interface": ID},
        ]);
        assert_eq!(read(ROUTES, v4), Ok(vec![(Some(0), route("192.168.77.0/24")), (Some(2), route("10.5.0.0/16")), (Some(3), route("default"))]));
        assert_eq!(read(LISTS[1], json!({"prefix": "fc00::/18", "interface": ID})), Ok(vec![(Some(0), route("fc00::/18"))]));
        let video = |place| Ok(vec![(place, Bound::DnsRoute("video".into()))]);
        assert_eq!(read(DOMAINS, json!([{"group": "other", "interface": "ISP"}, {"group": "video", "interface": ID}])), video(Some(1)));
        assert_eq!(read(DOMAINS, json!({"video": {"interface": ID, "auto": true}})), video(Some(0)));
        assert_eq!(read(DOMAINS, json!({"video": [{"interface": "ISP"}, {"interface": ID}]})), video(Some(1)));
        assert_eq!(read(DOMAINS, json!({"video": {"interface": ID, "auto": true}, "other": {"interface": "ISP"}})), video(None));
        // Группа-ключ переходит в запись.
        let one = &entries(DOMAINS, &json!({"video": {"interface": ID, "auto": true, "index": "a"}}), &[ID]).unwrap()[0];
        assert_eq!(Value::Object(one.moved("Wireguard2")), json!({"group": "video", "interface": "Wireguard2", "auto": true}));
        let dns = json!([{"address": "10.9.9.9", "domain": "", "interface": ID}, {"address": "1.1.1.1", "domain": ""}]);
        assert_eq!(read(SERVERS, dns), Ok(vec![(Some(0), Bound::NameServer("10.9.9.9".into()))]));
        for list in LISTS {
            assert_eq!((read(list, json!([])), read(list, json!({}))), (Ok(vec![]), Ok(vec![])));
        }
        assert_eq!(serde_json::to_value(Bound::DnsRoute("video".into())).unwrap(), json!({"kind": "dnsRoute", "value": "video"}));
    }

    // Раздел, которого в прошивке нет, — 404 с пустым телом (стенд 02.01: `show/rc/crypto/map`). Мутации: 404 — отказ;
    // любой отказ HTTP — «нет раздела»; после 404 дальше не читают → красный.
    #[tokio::test]
    async fn bound_section_absent_from_firmware_is_empty() {
        let (f, n, _d) = ndms_on_fake("bound").await;
        f.bound(|[v4, _, _, servers]| {
            v4.push(json!({"host": "203.0.113.7", "interface": ID}));
            servers.push(json!({"address": "10.9.9.9", "domain": "", "interface": ID}));
        });
        let want = [Bound::Route("203.0.113.7/32".into()), Bound::NameServer("10.9.9.9".into())];
        for absent in ["ipv6/route", "dns-proxy/route"] {
            let answer = |status| {
                f.clear_rules();
                f.get_rule(&format!("/rci/show/rc/{absent}"), Reply::Http { status, detail: "" });
            };
            answer(404);
            let all: Vec<_> = n.bound(&[ID]).await.unwrap().into_iter().map(|e| e.what).collect();
            assert_eq!(all, want, "{absent}");
            answer(500);
            assert!(matches!(n.bound(&[ID]).await, Err(RciError::Http { status: 500, .. })), "{absent}");
        }
    }

    // Отказ внутри ответа 200 (стенд: сразу после сноса интерфейса) и незнакомое — «не прочитано», а не «пусто». Мутации:
    // `status` не смотрят; вложенное принято за одну запись; своя запись без сети — маршрут по умолчанию → красный.
    #[test]
    fn unread_list_is_not_empty() {
        for list in LISTS {
            assert_eq!(read(list, awgm_devkit::unread()), Err("unable to resolve interface names.".into()), "{list:?}");
            assert!(read(list, json!("x")).is_err() && read(list, json!(["x"])).is_err(), "{list:?}");
        }
        assert!(read(ROUTES, json!({"route": []})).is_err());
        assert!(read(ROUTES, json!([{"target": "10.0.0.0/8", "interface": ID}])).is_err());
        assert_eq!(read(ROUTES, json!([{"target": "10.0.0.0/8", "interface": "ISP"}])), Ok(vec![]));
    }
}
