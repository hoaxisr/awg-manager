//! Заготовки тестов супервизора: фикстура `Sx`, ожидания.

use super::*;

pub(super) const KN1810: &str = include_str!("../../../ndms/testdata/show_interface_kn1810.json");
pub(super) const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
pub(super) const HOST: &str = "vpn.example";
pub(super) const A: &str = "t-aaaaaa";
pub(super) const B: &str = "t-bbbbbb";

/// Розыгрыш id: каждое чтение — следующее число.
pub(super) struct Seq(u32);

impl Read for Seq {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0 += 1;
        let v = (self.0 << 2).to_be_bytes();
        let n = b.len().min(4);
        b[..n].copy_from_slice(&v[..n]);
        Ok(n)
    }
}

pub(super) struct Sx {
    pub(super) f: FakeNdms,
    pub(super) d: TmpDir,
    pub(super) w: World,
    pub(super) rec: Arc<Recorder>,
    pub(super) wg: Arc<FakeWg>,
    pub(super) hooks: mpsc::Sender<Hook>,
    pub(super) rx: Option<mpsc::Receiver<Hook>>,
    pub(super) t: Option<Tunnels>,
    pub(super) resolver: Option<Arc<FakeResolve>>,
    /// Команды до этого номера `lines` не показывает.
    pub(super) lines_from: usize,
}

/// Мир с WAN `PPPoE0` (устройство `ppp0`), записей нет, супервизор не запущен (`go`).
pub(super) async fn sx() -> Sx {
    sx_of(true).await
}

/// `listed: false` — старт канала списка не прочитал: карта пуста, `FailList` ещё действует.
pub(super) async fn sx_of(listed: bool) -> Sx {
    let f = FakeNdms::start(KN1810).await;
    if !listed {
        f.rule("", Reply::FailList);
    }
    f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
    let d = TmpDir::new("sup");
    let (mut w, rec, _dns, wg) = test_world(&f, &d).await;
    w.release = Some(Release { fw: Firmware { major: 5, minor: 2 }, stage: 'C', build: 2, model: "KN-1810".into() });
    std::fs::create_dir_all(w.sysfs.join("ppp0")).unwrap();
    rec.rule("route get", Run::Ok("192.0.2.1 via 10.1.1.1 dev ppp0 src 10.1.1.2"));
    // Имя ядра WAN — из хука (B17): первый список фейка снят до правила резолвера.
    w.ndms.ifaces().apply(layer("PPPoE0", "ppp0", "ipv4", "running"));
    let (hooks, rx) = mpsc::channel(HOOKS_CAP);
    Sx { f, d, w, rec, wg, hooks, rx: Some(rx), t: None, resolver: None, lines_from: 0 }
}

pub(super) fn layer(id: &str, sys: &str, layer: &str, level: &str) -> Hook {
    Hook {
        kind: HookKind::IfLayerChanged,
        id: id.into(),
        system_name: sys.into(),
        layer: layer.into(),
        level: level.into(),
        address: String::new(),
    }
}

pub(super) fn names(be: Backend, n: u8) -> (String, String) {
    match be {
        Backend::Kernel => (format!("OpkgTun{n}"), format!("opkgtun{n}")),
        Backend::NativeWg => (format!("Wireguard{n}"), format!("nwg{n}")),
    }
}

impl Sx {
    /// Запись `id` с `link` на свою запись NDMS (`n` — номер, `conf`; `dev` — вид
    /// устройства kernel), включённая.
    pub(super) async fn add(&self, id: &str, be: Backend, n: u8, conf: &str, dev: Option<&str>, edit: impl FnOnce(&mut TunnelCreate)) {
        let (ndms, kernel) = names(be, n);
        self.iface(&ndms, &format!("tun [awgm:{id}]"), conf);
        let mut c = sample("tun");
        c.backend = be;
        c.interface.private_key = PRIV.into();
        edit(&mut c);
        let l = Link::from_system(be, ndms, kernel.clone());
        self.owned(id, move |d, id| {
            record::create(d, id.clone(), c, None, 1)?;
            record::set_enabled(d, id, true)?;
            record::set_link(d, id, Some(l))
        })
        .await;
        if let Some(k) = dev {
            self.dev(&kernel, k);
        }
        self.w.ndms.ifaces().mark_dirty();
    }

    pub(super) fn iface(&self, id: &str, desc: &str, conf: &str) {
        let state = if conf == "running" { "up" } else { "down" };
        let v = json!({"description": desc, "state": state, "summary": {"layer": {"conf": conf}}, "conf-layer": conf});
        self.f.set_iface(id, v);
    }

    pub(super) fn dev(&self, name: &str, kind: &str) {
        let d = self.w.sysfs.join(name);
        std::fs::create_dir_all(&d).unwrap();
        match kind {
            "amneziawg" => std::fs::write(d.join("uevent"), "DEVTYPE=amneziawg\n").unwrap(),
            "tun" => std::fs::write(d.join("tun_flags"), "0x1001\n").unwrap(),
            _ => panic!("{kind}"),
        }
    }

    pub(super) async fn owned(&self, id: &str, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
        let id: TunnelId = id.parse().unwrap();
        self.w.store.update(move |d| f(d, &id)).await.unwrap();
    }

    /// Резолвер с ответами — до `go`.
    pub(super) fn dns(&mut self, answers: &[(&str, Result<Vec<IpAddr>, String>)]) {
        let answers = answers.iter().map(|(h, r)| ((*h).to_owned(), r.clone())).collect();
        let r = Arc::new(FakeResolve { answers, calls: AtomicUsize::new(0) });
        self.w.dns = r.clone();
        self.resolver = Some(r);
    }

    pub(super) fn dns_calls(&self) -> usize {
        self.resolver.as_ref().unwrap().calls()
    }

    pub(super) fn go(&mut self) {
        self.t = Some(spawn(self.w.clone(), self.rx.take().unwrap(), Box::new(Seq(0)), || 1));
    }

    pub(super) fn t(&self) -> &Tunnels {
        self.t.as_ref().unwrap()
    }

    /// Хук как от насоса фасада: к карте, затем в приёмник.
    pub(super) async fn hook(&self, h: Hook) {
        self.w.ndms.ifaces().apply(h.clone());
        self.hooks.send(h).await.unwrap();
    }

    /// WAN `PPPoE0` поднят/упал: в списке фейка и хуком.
    pub(super) async fn wan(&self, up: bool) {
        let level = if up { "running" } else { "pending" };
        self.f.set_iface("PPPoE0", json!({"summary": {"layer": {"ipv4": level}}}));
        self.hook(layer("PPPoE0", "ppp0", "ipv4", level)).await;
    }

    /// Всё до этого места разобрано: приёмник хуков, супервизор, задачи.
    pub(super) async fn sync(&self) {
        while self.hooks.capacity() < HOOKS_CAP {
            tokio::task::yield_now().await;
        }
        self.t().sync().await;
    }

    pub(super) fn posts(&self) -> Vec<Value> {
        self.f.posts().into_iter().filter(keep).collect()
    }

    pub(super) fn lines(&self) -> Vec<String> {
        self.rec.lines().split_off(self.lines_from)
    }

    pub(super) fn sent(&self) -> (usize, usize) {
        (self.posts().len(), self.lines().len())
    }

    /// Счёт запросов и команд — с нуля.
    pub(super) fn reset(&mut self) {
        self.f.clear();
        self.lines_from = self.rec.lines().len();
    }

    pub(super) fn ups(&self) -> Vec<bool> {
        self.posts()
            .iter()
            .flat_map(|p| match p {
                Value::Array(a) => a.clone(),
                v => vec![v.clone()],
            })
            .filter_map(|c| c["interface"].as_object()?.values().next()?["up"].as_bool())
            .collect()
    }

    pub(super) fn rec_of(&self, id: &str) -> Option<Tunnel> {
        self.w.store.get().tunnels.get(&id.parse().unwrap()).cloned()
    }

    pub(super) async fn state(&self, id: &str) -> State {
        self.t().view(&id.parse().unwrap()).await.unwrap().observed.state
    }
}

pub(super) fn keep(v: &Value) -> bool {
    *v != json!({"system":{"configuration":{"save":{}}}}) && !v.to_string().contains("system-name")
}

pub(super) fn has(lines: &[String], s: &str) -> bool {
    lines.iter().any(|l| l.contains(s))
}

pub(super) fn logged(level: &str, pat: &str) -> Vec<String> {
    crate::log::take_lines().into_iter().filter(|l| l.starts_with(level) && l.contains(pat)).collect()
}

pub(super) async fn until(mut cond: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(60), async {
        while !cond() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("условие не наступило");
}

pub(super) fn id(s: &str) -> TunnelId {
    s.parse().unwrap()
}
