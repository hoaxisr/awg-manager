//! Заготовки тестов kernel: лента команд, фикстура `Fx`.

use super::*;

pub(super) use crate::tunnel::tests::kit::*;
pub(super) const WAN: WanDev<'static> = WanDev { id: "GigabitEthernet1", dev: "eth3", src: None };

/// Команды с моментом — для общей ленты с POST фейка (время настоящее).
pub(super) struct Tape {
    pub(super) rec: Arc<Recorder>,
    pub(super) log: Mutex<Vec<(Instant, String)>>,
}

impl Runner for Tape {
    fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
        self.log.lock().unwrap().push((Instant::now(), cmd.line()));
        self.rec.run(cmd)
    }
}

pub(super) struct Fx {
    pub(super) f: FakeNdms,
    pub(super) d: TmpDir,
    pub(super) w: World,
    pub(super) rec: Arc<Recorder>,
    pub(super) tape: Arc<Tape>,
    pub(super) id: TunnelId,
}

pub(super) async fn fx(f: FakeNdms) -> Fx {
    let d = TmpDir::new("kernel");
    let (mut w, rec, _dns, _wg) = test_world(&f, &d).await;
    let tape = Arc::new(Tape { rec: rec.clone(), log: Mutex::default() });
    w.run = tape.clone();
    Fx { f, d, w, rec, tape, id: "t-aaaaaa".parse().unwrap() }
}

/// Запись `OpkgTun3` в NDMS (описание, `conf`) и туннель с `link` на неё; `dev` — вид
/// устройства `opkgtun3` (`None` — нет).
pub(super) async fn linked(c: TunnelCreate, desc: &str, conf: &str, dev: Option<&str>) -> Fx {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("OpkgTun3", iface_of(desc, conf));
    let x = fx(f).await;
    x.seed(c, Some(("OpkgTun3", "opkgtun3"))).await;
    if let Some(k) = dev {
        x.dev("opkgtun3", k);
    }
    x
}

stored!(Fx);

impl Fx {
    pub(super) async fn seed(&self, c: TunnelCreate, link: Option<(&str, &str)>) {
        let l = link.map(|(n, k)| Link::from_system(Backend::Kernel, n.into(), k.into()));
        self.owned(move |d, id| enrol(d, id, c, l)).await;
    }

    pub(super) fn kind(&self, name: &str) -> DevKind {
        netdev::kind(&self.w.sysfs, name)
    }

    pub(super) fn gw(&self) {
        self.rec.rule("route get", Run::Ok("192.0.2.1 via 10.1.1.1 dev eth3 src 10.1.1.2"));
    }

    pub(super) fn lines(&self) -> Vec<String> {
        self.rec.lines()
    }

    /// POST и команды одной лентой по времени.
    pub(super) fn ribbon(&self) -> Vec<String> {
        let mut all: Vec<(Instant, String)> = self
            .f
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && keep(&r.body))
            .map(|r| (r.at, r.body.to_string()))
            .collect();
        all.extend(self.tape.log.lock().unwrap().iter().cloned());
        all.sort_by_key(|(at, _)| *at);
        all.into_iter().map(|(_, s)| s).collect()
    }

    pub(super) async fn start(&self, mode: StartMode) -> Report<Started> {
        super::start(&self.w, &self.id, Some(WAN), None, None, mode).await
    }

    /// NDMS на POST создания: устройство tun и хук `ifcreated` с именем ядра.
    pub(super) async fn ndms_creates(&self, id: &str, k: &str) {
        let body = create_b(id);
        until(|| self.f.posts().contains(&body)).await;
        self.dev(k, "tun");
        let line = format!("type=ifcreated&id={id}&system_name={k}&layer=&level=&address=&t=0.00\n");
        let spool = self.d.join("spool").join(SPOOL_FILE);
        std::fs::OpenOptions::new().append(true).open(spool).unwrap().write_all(line.as_bytes()).unwrap();
    }
}

pub(super) fn ip(s: &str) -> String {
    format!("{IP} {s}")
}

pub(super) fn awg(s: &str) -> String {
    format!("{AWG} {s}")
}

pub(super) fn create_b(n: &str) -> Value {
    json!({"interface": {n: {}}})
}
pub(super) fn describe_b(n: &str) -> Value {
    json!({"interface": {n: {"description": LABEL, "security-level": {"public": true}}}})
}
pub(super) fn droute_b(n: &str, no: bool) -> Value {
    let mut v = json!({"default": true, "interface": n});
    if no {
        v["no"] = json!(true);
    }
    json!({"ip": {"route": v}})
}
pub(super) fn batch_b(n: &str, dns: &[&str]) -> Value {
    let mut b = vec![
        json!({"interface": {n: {"ip": {"address": {"address": "10.0.0.2", "mask": "255.255.255.255"}}}}}),
        json!({"interface": {n: {"ip": {"mtu": 1420, "tcp": {"adjust-mss": {"pmtu": true}}}}}}),
        json!({"interface": {n: {"ip": {"global": {"auto": true}}}}}),
    ];
    b.extend(dns.iter().map(|a| ns_b(n, a, false)));
    Value::Array(b)
}
pub(super) fn s(v: Value) -> String {
    v.to_string()
}

pub(super) fn tun_with(f: impl FnOnce(&mut TunnelCreate)) -> TunnelCreate {
    let mut c = sample("tun");
    c.interface.private_key = PRIV.into();
    f(&mut c);
    c
}

pub(super) fn route(ip: &str) -> EndpointRoute {
    EndpointRoute { ip: ip.parse().unwrap(), dev: "eth3".into(), wan: Some("GigabitEthernet1".into()), guard: false, parent: None }
}

/// Холодный старт с созданием `OpkgTun0`.
pub(super) async fn cold(c: TunnelCreate) -> (Fx, Report<Started>) {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
    let x = fx(f).await;
    x.gw();
    x.seed(c, None).await;
    let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun0", "opkgtun0"));
    (x, r)
}

posts_method!(Fx);
dev_method!(Fx);
