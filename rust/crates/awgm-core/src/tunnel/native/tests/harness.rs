//! Заготовки тестов nativewg: фикстура `Fx`, ожидаемые команды.

use super::*;

pub(super) use crate::tunnel::tests::kit::*;
pub(super) const NEW_KEY: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";
pub(super) const PSK: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDA=";
pub(super) const N: &str = "Wireguard2";
pub(super) const K: &str = "nwg2";
/// Выход маршрута до сервера за реле; туннелю без реле он не нужен.
const WAN: WanDev<'static> = WanDev { id: "PPPoE0", dev: "ppp0", src: None };

pub(super) struct Fx {
    pub(super) f: FakeNdms,
    pub(super) d: TmpDir,
    pub(super) w: World,
    pub(super) rec: Arc<Recorder>,
    pub(super) id: TunnelId,
}

pub(super) async fn fx() -> Fx {
    let f = FakeNdms::start(KN1810).await;
    let d = TmpDir::new("native");
    let (mut w, rec, _dns, _wg) = test_world(&f, &d).await;
    w.release = Some(release());
    Fx { f, d, w, rec, id: "t-aaaaaa".parse().unwrap() }
}

/// Туннель без `link`.
pub(super) async fn fresh(c: TunnelCreate) -> Fx {
    let x = fx().await;
    x.f.rule("\"import\"", Reply::Imported { created: N, intersects: "" });
    x.seed(c, false).await;
    x
}

/// Запись `Wireguard2` в NDMS (описание, `conf`) и туннель с `link` на неё.
pub(super) async fn linked(c: TunnelCreate, desc: &str, conf: &str) -> Fx {
    let x = fx().await;
    x.f.set_iface(N, iface_of(desc, conf));
    x.f.set_peer(N, &c.peer.public_key, "192.0.2.1");
    x.seed(c, true).await;
    x
}

stored!(Fx);

impl Fx {
    pub(super) async fn seed(&self, c: TunnelCreate, link: bool) {
        let l = link.then(|| Link::from_system(Backend::NativeWg, N.into(), K.into()));
        self.owned(move |d, id| enrol(d, id, c, l)).await;
    }

    pub(super) fn dns(&mut self, answers: &[(&str, Result<Vec<IpAddr>, String>)]) {
        fake_dns(&mut self.w, answers);
    }

    pub(super) async fn start(&self, via: Option<&str>) -> Report<Started> {
        self.with_hook(super::start(&self.w, &self.id, via, Some(WAN), &mut None)).await
    }

    pub(super) async fn ensure(&self) -> Report<()> {
        self.with_hook(super::ensure_record(&self.w, &self.id, None, &mut None)).await
    }

    /// Создание записи из старта (`resume`, Р22) — без самого старта.
    pub(super) async fn ensure_resume(&self) -> Report<()> {
        self.with_hook(async {
            let mut op = Op::new(&self.w, &self.id);
            let r = super::ensure_steps(&mut op, None, true, None, &mut None).await;
            op.report(r)
        })
        .await
    }

    /// Шаг рядом с «NDMS»: на POST импорта — хук `ifcreated`; шаг кончился без
    /// импорта — ждать нечего.
    async fn with_hook<T>(&self, step: impl Future<Output = T>) -> T {
        let done = AtomicBool::new(false);
        let (r, ()) = tokio::join!(
            async {
                let r = step.await;
                done.store(true, Ordering::SeqCst);
                r
            },
            async {
                while !done.load(Ordering::SeqCst) {
                    if self.f.posts().iter().any(is_import) {
                        self.hook();
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        );
        r
    }

    fn hook(&self) {
        let line = format!("type=ifcreated&id={N}&system_name={K}&layer=&level=&address=&t=0.00\n");
        let spool = self.d.join("spool").join(SPOOL_FILE);
        std::fs::OpenOptions::new().append(true).open(spool).unwrap().write_all(line.as_bytes()).unwrap();
    }

    /// Правка пира записи; возвращает прежнюю запись.
    pub(super) async fn edit(&self, f: impl FnOnce(&mut PeerEdit) + Send + 'static) -> Tunnel {
        self.edit_with(|_, p| f(p)).await
    }

    pub(super) async fn edit_with(&self, f: impl FnOnce(&mut TunnelEdit, &mut PeerEdit)) -> Tunnel {
        let old = self.t();
        let p = old.peer();
        let mut pe = PeerEdit {
            public_key: p.public_key.clone(),
            preshared_key: None,
            endpoint: p.endpoint.clone(),
            allowed_ips: p.allowed_ips.clone(),
            persistent_keepalive: p.persistent_keepalive.clone(),
        };
        let mut e = TunnelEdit::default();
        f(&mut e, &mut pe);
        e.peer = Some(pe);
        self.owned(move |d, id| record::edit(d, id, e, None)).await;
        old
    }
}

/// Правка без известного IPv6-адреса пира.
pub(super) async fn apply_edit(w: &World, id: &TunnelId, old: &Tunnel) -> Report<Option<SocketAddr>> {
    super::super::apply_edit(w, id, old, w.store.get().tunnels.get(id).unwrap(), None, None, false).await
}

pub(super) fn is_import(v: &Value) -> bool {
    v["interface"]["wireguard"]["import"].is_string()
}

/// base64 → текст (тест читает импортированный `.conf`).
pub(super) fn unbase64(s: &str) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    for c in s.as_bytes().chunks(4) {
        let mut n = 0u32;
        let mut pad = 0;
        for &b in c {
            n <<= 6;
            match ABC.iter().position(|&a| a == b) {
                Some(i) => n |= i as u32,
                None => pad += 1,
            }
        }
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    String::from_utf8(out).unwrap()
}

pub(super) fn imported_conf(x: &Fx) -> String {
    let p = x.f.posts().into_iter().find(is_import).expect("импорта нет");
    unbase64(p["interface"]["wireguard"]["import"].as_str().unwrap())
}

pub(super) fn s(v: Value) -> String {
    v.to_string()
}

pub(super) fn iface_b(v: Value) -> Value {
    json!({"interface": {N: v}})
}
pub(super) fn up_b(on: bool) -> Value {
    crate::tunnel::tests::kit::up_b(N, on)
}
pub(super) fn peer_b(p: Value) -> Value {
    iface_b(json!({"wireguard": {"peer": [p]}}))
}
pub(super) fn ns_b(a: &str, no: bool) -> Value {
    crate::tunnel::tests::kit::ns_b(N, a, no)
}
pub(super) fn no_global_b() -> Value {
    json!({"parse": format!("interface {N} no ip global")})
}

pub(super) fn remove_b() -> Value {
    crate::tunnel::tests::kit::remove_b(N)
}
pub(super) fn settings_b() -> Value {
    json!([
        iface_b(json!({"description": LABEL, "security-level": {"public": true}})),
        iface_b(json!({"ip": {"global": {"auto": true}}})),
        iface_b(json!({"ip": {"mtu": 1420, "tcp": {"adjust-mss": {"pmtu": true}}}})),
        peer_b(json!({"key": KEY, "keepalive-interval": {"no": true}})),
        peer_b(json!({"key": KEY, "connect": true})),
        up_b(false),
    ])
}

pub(super) fn tun_with(f: impl FnOnce(&mut TunnelCreate)) -> TunnelCreate {
    let mut c = sample("tun");
    c.backend = Backend::NativeWg;
    c.interface.private_key = PRIV.into();
    f(&mut c);
    c
}

pub(super) fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// Батч старта — последний POST-массив с `up`.
pub(super) fn start_batch(x: &Fx) -> Vec<Value> {
    let up = up_b(true);
    x.posts().into_iter().rev().find_map(|p| p.as_array().filter(|b| b.contains(&up)).cloned()).expect("батча нет")
}

posts_method!(Fx);
