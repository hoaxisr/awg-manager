//! Заготовки тестов задачи: мир с фейками, фикстура `Fx`, ожидания.

use super::*;

pub(super) use crate::tunnel::tests::kit::*;
pub(super) const PARENT: &str = "t-bbbbbb";

/// Задача родителя подняла его.
pub(super) fn parent_up() -> Event {
    Event::ParentUp(PARENT.parse().unwrap())
}

/// Хук `conf` родителя.
pub(super) fn parent_hook(up: bool) -> Event {
    Event::Parent(PARENT.parse().unwrap(), up)
}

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
    pub(super) fn backend(self) -> Backend {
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
    let d = TmpDir::new("task");
    let (w, rec, wg) = ppp0_world(&f, &d).await;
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
    if be == Be::N {
        x.f.set_peer(be.ndms(), &c.peer.public_key, "192.0.2.1");
        if c.relay_port.is_none() {
            // Каким «Авто» оставил прошлый старт.
            x.f.bind_peers(be.ndms(), "PPPoE0");
        }
    }
    let l = Link::from_system(be.backend(), be.ndms().into(), be.kernel().into());
    x.owned(move |d, id| enrol(d, id, c, Some(l))).await;
    if let Some(k) = dev {
        x.dev(be.kernel(), k);
    }
    // Список мог быть снят до правки фейка: карта наблюдения — с неё.
    x.w.ndms.ifaces().mark_dirty();
    x
}

stored!(Fx);

impl Fx {
    /// Родитель упал, и задача подняла его снова: конец её шага раньше хука подъёма. Виден ли он — по карте.
    pub(super) async fn parent_restarted(&self) {
        self.ev(parent_hook(false));
        self.ev(parent_up());
        self.sync().await;
    }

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
        set_iface(&self.f, id, desc, conf);
    }

    pub(super) fn conf(&self, conf: &str) {
        self.iface(self.be.ndms(), LABEL, conf);
    }

    /// «Удалить» и ответ на него.
    pub(super) async fn delete(&self) -> Result<(), Reason> {
        let (tx, rx) = oneshot::channel();
        self.ev(Event::Delete(tx));
        rx.await.unwrap()
    }

    pub(super) async fn intent(&self, on: bool) {
        self.owned(move |d, id| record::set_enabled(d, id, on)).await;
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

/// Включённый туннель с именем сервера, которое не разрешается.
pub(super) async fn unresolved(be: Be) -> Fx {
    let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.dns(&[]);
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    x
}

posts_method!(Fx);
dev_method!(Fx);
recorded_methods!(Fx);
