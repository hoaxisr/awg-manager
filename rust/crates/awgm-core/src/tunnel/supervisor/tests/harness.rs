//! Заготовки тестов супервизора: фикстура `Sx`, ожидания.

use super::*;

use super::hooks::stat;
pub(super) use crate::tunnel::tests::kit::*;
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
    let d = TmpDir::new("sup");
    let (w, rec, wg) = ppp0_world(&f, &d).await;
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
        self.owned(id, move |d, id| enrol(d, id, c, Some(l))).await;
        if let Some(k) = dev {
            self.dev(&kernel, k);
        }
        self.w.ndms.ifaces().mark_dirty();
    }

    /// Пир `Wireguard2` в ядре стоит на `ep`, на роутере привязан к `PPPoE0`.
    pub(super) fn settled_peer(&self, ep: &str) {
        self.f.set_peer("Wireguard2", KEY, "192.0.2.1");
        self.f.bind_peers("Wireguard2", "PPPoE0");
        self.wg.set("nwg2", stat(ep));
    }

    pub(super) fn iface(&self, id: &str, desc: &str, conf: &str) {
        set_iface(&self.f, id, desc, conf);
    }

    pub(super) async fn owned(&self, id: &str, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
        let id: TunnelId = id.parse().unwrap();
        self.w.store.update(move |d| f(d, &id)).await.unwrap();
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

    /// Счёт запросов и команд — с нуля.
    pub(super) fn reset(&mut self) {
        self.f.clear();
        self.lines_from = self.rec.lines().len();
    }

    pub(super) fn rec_of(&self, id: &str) -> Option<Tunnel> {
        self.w.store.get().tunnels.get(&id.parse().unwrap()).cloned()
    }

    /// Правка адреса сервера.
    pub(super) async fn server(&self, i: &str, endpoint: &str) {
        let p = self.rec_of(i).unwrap().peer().clone();
        let peer = record::PeerEdit {
            endpoint: endpoint.into(),
            public_key: p.public_key,
            preshared_key: None,
            allowed_ips: p.allowed_ips,
            persistent_keepalive: p.persistent_keepalive,
        };
        self.t().edit(&id(i), record::TunnelEdit { peer: Some(peer), ..Default::default() }).await.unwrap();
    }

    pub(super) async fn state(&self, id: &str) -> State {
        self.t().view(&id.parse().unwrap()).await.unwrap().observed.state
    }
}

pub(super) fn id(s: &str) -> TunnelId {
    s.parse().unwrap()
}

/// Поднятые kernel `A` и nativewg `B`; супервизор не запущен.
pub(super) async fn sx_pair() -> Sx {
    let x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x
}

/// Выключенный nativewg `A` со сведённым супервизором.
pub(super) async fn sx_idle() -> Sx {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    x.go();
    x.sync().await;
    x
}

posts_method!(Sx);
dev_method!(Sx);
recorded_methods!(Sx);
