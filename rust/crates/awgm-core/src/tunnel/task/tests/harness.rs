//! Заготовки тестов задачи: мир с фейками, фикстура `Fx`, ожидания.

use super::*;

pub(super) const KN1810: &str = include_str!("../../../ndms/testdata/show_interface_kn1810.json");
pub(super) const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
pub(super) const LABEL: &str = "tun [awgm:t-aaaaaa]";
pub(super) const PARENT: &str = "t-bbbbbb";
pub(super) const HOST: &str = "vpn.example";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Be {
    K,
    N,
}

impl Be {
    pub(super) fn ndms(self) -> &'static str {
        match self {
            Be::K => "OpkgTun3",
            Be::N => "Wireguard2",
        }
    }
    pub(super) fn kernel(self) -> &'static str {
        match self {
            Be::K => "opkgtun3",
            Be::N => "nwg2",
        }
    }
    fn backend(self) -> Backend {
        match self {
            Be::K => Backend::Kernel,
            Be::N => Backend::NativeWg,
        }
    }
    /// Пачки хуков стенда: nativewg — `Wireguard2`, kernel — строки `OpkgTun0` задачи 2.
    pub(super) fn burst(self, native: std::ops::RangeInclusive<usize>, kernel: std::ops::RangeInclusive<usize>) -> Vec<(Duration, Hook)> {
        match self {
            Be::N => hookcap(native, Some(("Wireguard2", self.ndms(), self.kernel()))),
            Be::K => hookcap(kernel, Some(("OpkgTun0", self.ndms(), self.kernel()))),
        }
    }
}

pub(super) struct Fx {
    pub(super) f: FakeNdms,
    pub(super) _d: TmpDir,
    pub(super) w: World,
    pub(super) rec: Arc<Recorder>,
    pub(super) wg: Arc<FakeWg>,
    pub(super) id: TunnelId,
    pub(super) be: Be,
    pub(super) wan: Arc<std::sync::Mutex<WanModel>>,
    pub(super) h: Option<TaskHandle>,
    pub(super) notices: Option<mpsc::UnboundedReceiver<Notice>>,
    pub(super) resolver: Option<Arc<FakeResolve>>,
    /// Команды до этого номера `lines` не показывает (счёт с нуля после приёма).
    pub(super) lines_from: usize,
}

/// Мир с WAN `PPPoE0` (устройство `ppp0`) и туннель `t-aaaaaa`, включённый, с `link` на
/// свою запись NDMS (`conf`; `dev` — вид устройства kernel). Задача не запущена (`go`).
pub(super) async fn fx(be: Be, conf: &str, dev: Option<&str>, edit: impl FnOnce(&mut TunnelCreate)) -> Fx {
    let f = FakeNdms::start(KN1810).await;
    f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
    let d = TmpDir::new("task");
    let (mut w, rec, _dns, wg) = test_world(&f, &d).await;
    w.release = Some(Release { fw: Firmware { major: 5, minor: 2 }, stage: 'C', build: 2, model: "KN-1810".into() });
    std::fs::create_dir_all(w.sysfs.join("ppp0")).unwrap();
    rec.rule("route get", Run::Ok("192.0.2.1 via 10.1.1.1 dev ppp0 src 10.1.1.2"));
    let mut wan = WanModel::default();
    wan.update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
    let x = Fx {
        f,
        _d: d,
        w,
        rec,
        wg,
        id: "t-aaaaaa".parse().unwrap(),
        be,
        wan: Arc::new(std::sync::Mutex::new(wan)),
        h: None,
        notices: None,
        resolver: None,
        lines_from: 0,
    };
    x.iface(be.ndms(), LABEL, conf);
    let mut c = sample("tun");
    c.backend = be.backend();
    c.interface.private_key = PRIV.into();
    edit(&mut c);
    let l = Link::from_system(be.backend(), be.ndms().into(), be.kernel().into());
    x.owned(move |d, id| {
        record::create(d, id.clone(), c, None, 1)?;
        record::set_enabled(d, id, true)?;
        record::set_link(d, id, Some(l))
    })
    .await;
    if let Some(k) = dev {
        x.dev(be.kernel(), k);
    }
    // Список мог быть снят до правки фейка: карта наблюдения — с неё.
    x.w.ndms.ifaces().mark_dirty();
    x
}

impl Fx {
    pub(super) fn go(&mut self) {
        let (tx, rx) = mpsc::unbounded_channel();
        self.h = Some(spawn(self.id.clone(), self.w.clone(), self.wan.clone(), tx));
        self.notices = Some(rx);
    }

    pub(super) fn ev(&self, e: Event) {
        assert!(self.h.as_ref().unwrap().send(e));
    }

    /// Все события до этого места разобраны.
    pub(super) async fn sync(&self) {
        let (tx, rx) = oneshot::channel();
        self.ev(Event::Probe(tx));
        rx.await.unwrap();
    }

    pub(super) fn mem(&self) -> Mem {
        self.h.as_ref().unwrap().observed_mem()
    }

    pub(super) fn reason(&self) -> Option<Reason> {
        self.mem().reason
    }

    pub(super) fn iface(&self, id: &str, desc: &str, conf: &str) {
        let state = if conf == "running" { "up" } else { "down" };
        // `conf-layer` — тоже: фейк ставит его на `up`, и разбор списка берёт его первым.
        let v = json!({"description": desc, "state": state, "summary": {"layer": {"conf": conf}}, "conf-layer": conf});
        self.f.set_iface(id, v);
    }

    pub(super) fn conf(&self, conf: &str) {
        self.iface(self.be.ndms(), LABEL, conf);
    }

    pub(super) async fn owned(&self, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
        let id = self.id.clone();
        self.w.store.update(move |d| f(d, &id)).await.unwrap();
    }

    pub(super) async fn intent(&self, on: bool) {
        self.owned(move |d, id| record::set_enabled(d, id, on)).await;
    }

    pub(super) fn t(&self) -> Tunnel {
        self.w.store.get().tunnels.get(&self.id).unwrap().clone()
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

    /// Резолвер с ответами — до `go`: задача берёт копию мира.
    pub(super) fn dns(&mut self, answers: &[(&str, Result<Vec<IpAddr>, String>)]) {
        let answers = answers.iter().map(|(h, r)| ((*h).to_owned(), r.clone())).collect();
        let r = Arc::new(FakeResolve { answers, calls: AtomicUsize::new(0) });
        self.w.dns = r.clone();
        self.resolver = Some(r);
    }

    pub(super) fn dns_calls(&self) -> usize {
        self.resolver.as_ref().unwrap().calls()
    }

    /// POST записи — без сохранения и резолвера имён.
    pub(super) fn posts(&self) -> Vec<Value> {
        self.f.posts().into_iter().filter(keep).collect()
    }

    pub(super) fn lines(&self) -> Vec<String> {
        self.rec.lines().split_off(self.lines_from)
    }

    /// `up` всех POST по порядку (батч — по элементам).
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

    /// Сколько ушло к этому моменту: POST и команд.
    pub(super) fn sent(&self) -> (usize, usize) {
        (self.posts().len(), self.lines().len())
    }

    /// Хуки с их задержками. `mirror` — `conf` хука виден и в списке фейка (NDMS отразил
    /// переключение), и в карте.
    pub(super) async fn hooks(&self, hs: Vec<(Duration, Hook)>, mirror: bool) {
        let t0 = Instant::now();
        for (at, h) in hs {
            tokio::time::sleep_until(t0 + at).await;
            if mirror && h.kind == HookKind::IfLayerChanged && h.layer == "conf" {
                self.conf(&h.level);
            }
            self.w.ndms.ifaces().apply(h.clone());
            self.ev(Event::Hook(h));
        }
        self.sync().await;
    }

    pub(super) async fn observed(&self) -> State {
        observe(&self.w, &self.t(), &self.mem()).await.state
    }

    pub(super) fn closed(&self) -> bool {
        self.h.as_ref().unwrap().events.is_closed()
    }

    /// Пришло `Up` этой задачи (`Changed` пропускаются).
    pub(super) fn notice_up(&mut self) -> bool {
        loop {
            match self.notices.as_mut().unwrap().try_recv() {
                Ok(Notice::Up(id)) => return id == self.id,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    }

    /// `Changed` этой задачи, уже пришедшие (после `sync` — все от разобранного).
    pub(super) fn changes(&mut self) -> usize {
        let (id, rx) = (self.id.clone(), self.notices.as_mut().unwrap());
        std::iter::from_fn(|| rx.try_recv().ok()).filter(|m| matches!(m, Notice::Changed(c) if *c == id)).count()
    }

    /// Очередь задачи не пуста, пока держим (F2): опустения нет — уведомления после
    /// `hold` — только о памяти. Своего «начала работы» удержание не шлёт; пришедшее до
    /// него отброшено.
    pub(super) fn hold(&mut self) {
        self.h.as_ref().unwrap().load.enter();
        self.changes();
    }

    pub(super) fn release(&self) {
        self.h.as_ref().unwrap().load.leave();
    }

    /// Свести: старт по `Enable` до конца шага.
    pub(super) async fn converge(&mut self) {
        self.go();
        self.ev(Event::Enable);
        self.sync().await;
        // Карту ведут хуки (П1): эхо нашего `up`, как от NDMS.
        self.hooks(self.be.burst(11..=11, 110..=110), true).await;
        assert_eq!(self.reason(), None);
        assert!(self.notice_up());
        // Адрес — из отчёта бэкенда (`Started::Up`), у обоих.
        assert_eq!(self.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
    }
}

pub(super) fn keep(v: &Value) -> bool {
    *v != json!({"system":{"configuration":{"save":{}}}}) && !v.to_string().contains("system-name")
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

pub(super) fn has(lines: &[String], s: &str) -> bool {
    lines.iter().any(|l| l.contains(s))
}
