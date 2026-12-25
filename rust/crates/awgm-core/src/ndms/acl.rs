//! Строки списков доступа NDMS. Опасно: снятие с `index` прошивка понимает как снос ВСЕГО списка
//! вместе с правилами пользователя (стенд KN-1810, 5.02.C.2) — `index` отсюда не уходит, список
//! целиком не снимается никогда.

use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use awgm_proto::ndms::owner_of;
use serde_json::{Map, Value, json};

use super::facade::{Ndms, Removed};
use super::transport::RciError;
use super::write::{self, WriteError, tolerate_none};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleProto {
    Ip,
    Tcp,
    Udp,
}

impl RuleProto {
    const ALL: [RuleProto; 3] = [RuleProto::Ip, RuleProto::Tcp, RuleProto::Udp];

    fn as_str(self) -> &'static str {
        match self {
            RuleProto::Ip => "ip",
            RuleProto::Tcp => "tcp",
            RuleProto::Udp => "udp",
        }
    }
}

/// Сеть в форме NDMS — адрес и маска; бит узла в адресе нет.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4Net {
    addr: Ipv4Addr,
    mask: Ipv4Addr,
}

impl Ipv4Net {
    pub const ANY: Ipv4Net = Ipv4Net { addr: Ipv4Addr::UNSPECIFIED, mask: Ipv4Addr::UNSPECIFIED };

    /// `None` — маска с дырами или в адресе есть биты узла.
    pub fn new(addr: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Net> {
        let m = mask.to_bits();
        (m.leading_ones() == m.count_ones() && addr.to_bits() & !m == 0).then_some(Ipv4Net { addr, mask })
    }
}

/// Разрешающая строка списка. `dport` — только у tcp и udp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub proto: RuleProto,
    pub src: Ipv4Net,
    pub dst: Ipv4Net,
    pub dport: Option<NonZeroU16>,
    pub description: String,
}

impl Rule {
    /// То же правило для NDMS: описание он при сравнении не смотрит.
    fn same(&self, o: &Rule) -> bool {
        (self.proto, self.src, self.dst, self.dport) == (o.proto, o.src, o.dst, o.dport)
    }
}

/// Строка из `show/rc/access-list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Known(Rule),
    /// Не наша форма (`deny`, порт источника, диапазон…): ставить и снимать такую ядро не умеет.
    Other { description: String },
}

impl Line {
    pub fn description(&self) -> &str {
        match self {
            Line::Known(r) => &r.description,
            Line::Other { description } => description,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Added {
    /// Строка с нашим описанием в списке — новая или стоявшая.
    Own,
    /// Такое же правило уже есть у пользователя (B7а): снимать его нельзя.
    Foreign,
}

fn line(acl: &str, r: &Rule) -> Map<String, Value> {
    let mut o = Map::new();
    let mut put = |k: &str, v: &str| o.insert(k.to_owned(), v.into());
    put("acl", acl);
    put("action", "permit");
    put("protocol", r.proto.as_str());
    put("source", &r.src.addr.to_string());
    put("source-mask", &r.src.mask.to_string());
    put("destination", &r.dst.addr.to_string());
    put("destination-mask", &r.dst.mask.to_string());
    if let Some(p) = r.dport {
        put("dst-port-operator", "eq");
        put("destination-port", &p.to_string());
    }
    o
}

pub fn permit(acl: &str, r: &Rule) -> Value {
    let mut o = line(acl, r);
    o.insert("description".to_owned(), r.description.as_str().into());
    json!({"access-list": [o]})
}

/// Снятие одной строки: те же поля и `no`; ни `index`, ни описания.
pub fn remove(acl: &str, r: &Rule) -> Value {
    let mut o = line(acl, r);
    o.insert("no".to_owned(), true.into());
    json!({"access-list": [o]})
}

fn bind(iface: &str, acl: &str) -> Value {
    json!({"parse": format!("interface {iface} ip access-group {acl} in")})
}

/// `show/rc/access-list`: плоский массив строк всех списков, порядок — как у роутера. Пустой
/// объект — списков нет.
pub fn parse(rc: &Value) -> Result<Vec<(String, Line)>, String> {
    let lines = match rc {
        Value::Array(a) => a.as_slice(),
        Value::Object(o) if o.is_empty() => &[],
        _ => return Err("списки доступа: не массив".to_owned()),
    };
    lines
        .iter()
        .map(|v| {
            let o = v.as_object().ok_or("строка списка доступа: не объект")?;
            let acl = o.get("acl").and_then(Value::as_str).ok_or("строка списка доступа без имени списка")?;
            let description = o.get("description").and_then(Value::as_str).unwrap_or_default().to_owned();
            let line = match rule(o, &description) {
                Some(r) => Line::Known(r),
                None => Line::Other { description },
            };
            Ok((acl.to_owned(), line))
        })
        .collect()
}

/// Правило целиком понятно: каждое поле известно и разобрано; иначе `None` — снятие по
/// угаданным полям попало бы в чужую строку.
fn rule(o: &Map<String, Value>, description: &str) -> Option<Rule> {
    const KNOWN: [&str; 11] = [
        "acl", "index", "action", "protocol", "source", "source-mask", "destination", "destination-mask",
        "dst-port-operator", "destination-port", "description",
    ];
    if o.keys().any(|k| !KNOWN.contains(&k.as_str())) {
        return None;
    }
    let s = |k: &str| o.get(k).and_then(Value::as_str);
    let net = |a: &str, m: &str| Ipv4Net::new(s(a)?.parse().ok()?, s(m)?.parse().ok()?);
    let dport = match (s("dst-port-operator"), o.get("destination-port")) {
        (None, None) => None,
        (Some("eq"), Some(p)) => Some(p.as_str()?.parse().ok()?),
        _ => return None,
    };
    if s("action") != Some("permit") {
        return None;
    }
    Some(Rule {
        proto: RuleProto::ALL.into_iter().find(|p| s("protocol") == Some(p.as_str()))?,
        src: net("source", "source-mask")?,
        dst: net("destination", "destination-mask")?,
        dport,
        description: description.to_owned(),
    })
}

/// Первый список, привязанный к `iface` на вход: в него пишет и веб-интерфейс роутера.
/// Интерфейса в настройках нет — отказ: привязка по имени создала бы его.
fn bound_in(rc: &Value, iface: &str) -> Result<Option<String>, String> {
    let i = rc.get(iface).ok_or_else(|| format!("интерфейса {iface:?} нет в настройках роутера"))?;
    let groups = match i.pointer("/ip/access-group") {
        None => return Ok(None),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(format!("{iface}: ip.access-group — не массив")),
    };
    for g in groups {
        match (g["acl"].as_str(), g["direction"].as_str()) {
            (Some(acl), Some("in")) => return Ok(Some(acl.to_owned())),
            (Some(_), Some("out")) => {}
            _ => return Err(format!("{iface}: привязка списка доступа не разобрана")),
        }
    }
    Ok(None)
}

fn duplicate(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("a duplicate was found")
}

fn no_rule(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("no rule found to delete")
}

/// Правки одного списка вызывающий ведёт по очереди: между чтением и записью замка нет.
impl Ndms {
    /// Строки всех списков доступа, свежим чтением.
    pub async fn acl_lines(&self) -> Result<Vec<(String, Line)>, RciError> {
        self.rc("show/rc/access-list", parse).await
    }

    /// См. `bound_in`. Настройки — всем деревом: имя вроде `GigabitEthernet0/Vlan2` в путь не
    /// кладётся, а чтение отсутствующего оставило бы E в журнале роутера.
    pub async fn acl_bound_in(&self, iface: &str) -> Result<Option<String>, RciError> {
        self.rc("show/rc/interface/", |v| bound_in(v, iface)).await
    }

    async fn rc<T>(&self, path: &str, f: impl FnOnce(&Value) -> Result<T, String>) -> Result<T, RciError> {
        let v = self.rci.get(path).await?;
        f(&v).map_err(|msg| RciError::Body { op: format!("GET /rci/{path}"), msg })
    }

    /// Строка в списке, привязанном к `iface` на вход; такого нет — `_WEBADMIN_<iface>`, и он
    /// привязывается после строки. Повтор после обрыва доводит начатое: стоящую строку второй раз
    /// не ставит (NDMS отказал бы с E в журнале), недостающую привязку добавляет.
    pub async fn acl_add(&self, iface: &str, r: &Rule) -> Result<Added, WriteError> {
        let bound = self.acl_bound_in(iface).await?;
        let acl = bound.clone().unwrap_or_else(|| format!("_WEBADMIN_{iface}"));
        let there = self.acl_lines().await?.into_iter().find_map(|(a, l)| match l {
            Line::Known(x) if a == acl && x.same(r) => Some(x.description),
            _ => None,
        });
        let own = match there {
            Some(description) => description == r.description,
            // Терпимый отказ — единственный `status: error`, доходящий сюда как `Ok`.
            None => write::status_errors(&self.write(&permit(&acl, r), duplicate).await?).is_empty(),
        };
        if bound.is_none() {
            self.write(&bind(iface, &acl), tolerate_none).await?;
        }
        Ok(if own { Added::Own } else { Added::Foreign })
    }

    /// Снимает строку, только если по свежему чтению она стоит в `acl` с тем же описанием, а в нём —
    /// метка модуля. Иначе команды нет: строка уже снята или не наша.
    pub async fn acl_remove(&self, acl: &str, r: &Rule) -> Result<Removed, WriteError> {
        let ours = |(a, l): &(String, Line)| a == acl && matches!(l, Line::Known(x) if x == r);
        if owner_of(&r.description).is_none() || !self.acl_lines().await?.iter().any(ours) {
            return Ok(Removed::AlreadyAbsent);
        }
        let v = self.write(&remove(acl, r), no_rule).await?;
        Ok(if write::status_errors(&v).is_empty() { Removed::Gone } else { Removed::AlreadyAbsent })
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

    const DESC: &str = "hello: порт 2053 [awgm:hello/port-tcp-2053]";
    /// Привязок у PPPoE0 нет, список в другую сторону — не наш случай.
    const RC_FREE: &str = r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"OUT","direction":"out"}]}},"Bridge0":{}}"#;
    const RC_BOUND: &str = r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"OUT","direction":"out"},{"acl":"USER","direction":"in"},{"acl":"_WEBADMIN_PPPoE0","direction":"in"}]}}}"#;
    /// Форма ответа — стенд KN-1810, 5.02.C.2: правило SSH пользователя, строка с портом источника.
    const LINES: &str = r#"[
        {"acl":"USER","index":"b1","action":"permit","protocol":"tcp","source":"203.0.113.5","source-mask":"255.255.255.255","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"22","description":"home-ssh"},
        {"acl":"USER","index":"b2","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","src-port-operator":"eq","source-port":"2053"}
    ]"#;
    const OURS: &str = r#"[{"acl":"_WEBADMIN_PPPoE0","index":"b3","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"2053","description":"hello: порт 2053 [awgm:hello/port-tcp-2053]"}]"#;
    /// То же правило, поставленное человеком.
    const THEIRS: &str = r#"[{"acl":"_WEBADMIN_PPPoE0","index":"b3","action":"permit","protocol":"tcp","source":"0.0.0.0","source-mask":"0.0.0.0","destination":"0.0.0.0","destination-mask":"0.0.0.0","dst-port-operator":"eq","destination-port":"2053","description":"mine"}]"#;

    fn port(n: u16) -> Rule {
        Rule { proto: RuleProto::Tcp, src: Ipv4Net::ANY, dst: Ipv4Net::ANY, dport: NonZeroU16::new(n), description: DESC.into() }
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
            dport: None,
            description: "d".into(),
        };
        assert_eq!(
            permit("Y", &r),
            json!({"access-list": [{"acl": "Y", "action": "permit", "protocol": "ip", "source": "10.8.0.0", "source-mask": "255.255.255.0",
                "destination": "192.168.1.0", "destination-mask": "255.255.255.0", "description": "d"}]})
        );
    }

    // Снятие, которое пишет ядро, фильтр модуля считает одной строкой, а не сносом списка.
    // Мутация: `index` в `remove` → отказ, красный.
    #[test]
    fn acl_remove_is_a_single_line_for_the_guest_filter() {
        assert_eq!(crate::ndms::guest::refuse(&[remove("X", &port(2053))]), None);
        let ip = Rule { proto: RuleProto::Ip, dport: None, ..port(1) };
        assert_eq!(crate::ndms::guest::refuse(&[remove("X", &ip)]), None);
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
            description: "home-ssh".into(),
            ..port(22)
        };
        let other = |d: &str| Line::Other { description: d.into() };
        assert_eq!(parse(&v(LINES)).unwrap(), [("USER".to_owned(), Line::Known(ssh)), ("USER".to_owned(), other(""))]);
        assert_eq!(parse(&v(OURS)).unwrap(), [("_WEBADMIN_PPPoE0".to_owned(), Line::Known(port(2053)))]);
        for (k, x) in [
            ("action", json!("deny")),
            ("protocol", json!("icmp")),
            ("dst-port-operator", json!("lt")),
            ("destination-port", json!("0")),
            ("source-mask", json!("0.0.0.255")),
            ("schedule", json!("night")),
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

    // Мутации: последний вместо первого; без проверки направления; нет интерфейса или форма
    // незнакома — «не привязан» → красный.
    #[tokio::test]
    async fn acl_bound_in_first_inbound() {
        let c = chan(RC_BOUND, "[]").await;
        assert_eq!(c.n.acl_bound_in("PPPoE0").await.unwrap().as_deref(), Some("USER"));
        assert!(c.n.acl_bound_in("PPPoE1").await.unwrap_err().to_string().contains("PPPoE1"));
        c.answer(RC_FREE, "[]");
        assert_eq!(c.n.acl_bound_in("PPPoE0").await.unwrap(), None);
        assert_eq!(c.n.acl_bound_in("Bridge0").await.unwrap(), None);
        for bad in [r#"{"PPPoE0":{"ip":{"access-group":[{"acl":"X"}]}}}"#, r#"{"PPPoE0":{"ip":{"access-group":{"acl":"X"}}}}"#] {
            c.answer(bad, "[]");
            assert!(c.n.acl_bound_in("PPPoE0").await.is_err(), "{bad}");
        }
    }

    // B3. Мутации: привязка до строки; имя списка не `_WEBADMIN_`; без привязки → красный.
    #[tokio::test]
    async fn acl_add_without_bound_list_line_then_binding() {
        let c = chan(RC_FREE, "{}").await;
        assert_eq!(c.n.acl_add("PPPoE0", &port(2053)).await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0"), bind_body()]);
    }

    // B3, Review Focus 1: список пользователя — первый. Мутации: всегда `_WEBADMIN_`; привязка и
    // у привязанного → красный.
    #[tokio::test]
    async fn acl_add_into_users_first_list() {
        let c = chan(RC_BOUND, LINES).await;
        assert_eq!(c.n.acl_add("PPPoE0", &port(2053)).await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [permit_body("USER")]);
    }

    // B7а. Мутации: дубликат — отказ; дубликат — `Own`; без сверки описания у стоящей → красный.
    #[tokio::test]
    async fn acl_add_duplicate_is_foreign() {
        // Правило стоит в форме, которую чтение не разобрало: узнаём из ответа.
        let c = chan(RC_BOUND, LINES).await;
        c.f.rule("access-list", Reply::Status("Network::Acl: A duplicate was found for the rule being set."));
        assert_eq!(c.n.acl_add("PPPoE0", &port(2053)).await.unwrap(), Added::Foreign);
        // Видно чтением — команды строки нет, привязка нужна.
        c.answer(RC_FREE, THEIRS);
        assert_eq!(c.n.acl_add("PPPoE0", &port(2053)).await.unwrap(), Added::Foreign);
        assert_eq!(c.sent(), [bind_body()]);
    }

    // Review Focus 4: строка легла, ответ потерян. Повтор — без второй строки, с привязкой.
    // Мутации: без сверки со стоящими; строка в другом списке считается стоящей → красный.
    #[tokio::test]
    async fn acl_add_after_lost_reply_finishes() {
        let c = chan(RC_FREE, "[]").await;
        c.f.rule("access-list", Reply::Transport);
        assert!(matches!(c.n.acl_add("PPPoE0", &port(2053)).await, Err(WriteError::Transport(_))));
        assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0")], "привязка без строки");
        c.answer(RC_FREE, OURS);
        assert_eq!(c.n.acl_add("PPPoE0", &port(2053)).await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [bind_body()]);
        c.answer(RC_BOUND, OURS);
        assert_eq!(c.n.acl_add("PPPoE0", &port(2053)).await.unwrap(), Added::Own);
        assert_eq!(c.sent(), [permit_body("USER")]);
    }

    // Мутации: отказ NDMS терпится; чтение, которое не разобрано, — «пусто» → красный.
    #[tokio::test]
    async fn acl_add_refusals_stop() {
        let c = chan(RC_FREE, "[]").await;
        c.f.rule("access-list", Reply::Status("boom"));
        assert!(matches!(c.n.acl_add("PPPoE0", &port(2053)).await, Err(WriteError::Status { .. })));
        assert_eq!(c.sent(), [permit_body("_WEBADMIN_PPPoE0")]);
        for (rc, lines) in [("{}", "[]"), (RC_FREE, r#""x""#)] {
            c.answer(rc, lines);
            assert!(c.n.acl_add("PPPoE0", &port(2053)).await.is_err());
            assert_eq!(c.sent(), Vec::<Value>::new(), "{rc} {lines}");
        }
    }

    // Мутации: `index` в снятии; снятие без чтения; без сверки описания; без проверки метки;
    // без сверки имени списка → красный.
    #[tokio::test]
    async fn acl_remove_only_own_line() {
        let c = chan(RC_FREE, OURS).await;
        assert_eq!(c.n.acl_remove("_WEBADMIN_PPPoE0", &port(2053)).await.unwrap(), Removed::Gone);
        assert_eq!(c.sent(), [remove_body("_WEBADMIN_PPPoE0")]);
        // Гонка: сняли между чтением и командой.
        c.f.rule("access-list", Reply::Status("no rule found to delete."));
        assert_eq!(c.n.acl_remove("_WEBADMIN_PPPoE0", &port(2053)).await.unwrap(), Removed::AlreadyAbsent);

        let unlabeled = Rule { description: "mine".into(), ..port(2053) };
        for (lines, acl, r) in [
            ("[]", "_WEBADMIN_PPPoE0", port(2053)),
            (OURS, "USER", port(2053)),
            (OURS, "_WEBADMIN_PPPoE0", port(2054)),
            (THEIRS, "_WEBADMIN_PPPoE0", port(2053)),
            (THEIRS, "_WEBADMIN_PPPoE0", unlabeled),
        ] {
            c.answer(RC_FREE, lines);
            assert_eq!(c.n.acl_remove(acl, &r).await.unwrap(), Removed::AlreadyAbsent, "{lines} {acl} {r:?}");
            assert_eq!(c.sent(), Vec::<Value>::new(), "{lines} {acl} {r:?}");
        }
    }
}
