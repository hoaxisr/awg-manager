//! Перезагрузка модуля ядра (Q11).

use super::*;

// --- Модуль ядра (Q11) ---

impl Sx {
    /// Модуль на диске (маркер — сырой `model`), выгрузка и загрузка правят фейковый
    /// `/sys/module`.
    fn kmod_files(&self, disk: &str, loaded: &str) {
        let k = &self.w.kmod;
        std::fs::create_dir_all(&k.dir).unwrap();
        std::fs::write(k.dir.join("amneziawg.ko"), b"\x7fELF").unwrap();
        std::fs::write(k.dir.join("model"), "KN-1810\n").unwrap();
        std::fs::write(k.dir.join("version"), format!("{disk}\n")).unwrap();
        let sys = k.sys_module.join(crate::sys::kmod::MODULE);
        std::fs::write(sys.join("version"), format!("{loaded}\n")).unwrap();
        let (gone, back) = (sys.clone(), sys.clone());
        self.rec.rule(crate::sys::kmod::MODULE, Run::Call(Box::new(move || {
            if gone.exists() {
                std::fs::remove_dir_all(&gone).unwrap();
            } else {
                std::fs::create_dir_all(&back).unwrap();
            }
        })));
    }
}

/// Runner теста: `rmmod` ждёт ворот (`reached` — дошёл до них), прочее — Recorder.
struct Gated {
    rec: Arc<Recorder>,
    gate: Mutex<Option<oneshot::Receiver<()>>>,
    reached: Arc<tokio::sync::Notify>,
}

impl Runner for Gated {
    fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
        Box::pin(async move {
            if cmd.program == RMMOD {
                let gate = self.gate.lock().unwrap().take();
                if let Some(g) = gate {
                    self.reached.notify_one();
                    let _ = g.await;
                }
            }
            self.rec.run(cmd).await
        })
    }
}

// Ревью I3: пока `rmmod` держат ворота, доставлены хуки остановки, прошло своё окно,
// пришли хук-повод `World` и правка (`Edited`) — `link add` нет. Мутации: `KmodLoaded` между ответами
// `Suspend` и `reload`; стоп без причины `NoModule` (task.rs); `Suspend` без ожидания
// ответов; `KmodLoaded` и nativewg → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q11_reload_suspends_kernel_only_then_restarts() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.kmod_files("1.0.2", "1.0.1");
    let (open, gate) = oneshot::channel();
    let reached = Arc::new(tokio::sync::Notify::new());
    x.w.run = Arc::new(Gated { rec: x.rec.clone(), gate: Mutex::new(Some(gate)), reached: reached.clone() });
    x.go();
    x.sync().await;
    x.reset();
    let t = x.t().clone();
    let job = tokio::spawn(async move { t.kmod_reload().await });
    reached.notified().await;
    // К выгрузке остановка уже закончена: ответы `Suspend` дождались.
    assert!(has(&x.lines(), "link del dev opkgtun3"), "{:?}", x.lines());
    for (_, h) in hookcap(114..=117, Some(("OpkgTun0", "OpkgTun3", "opkgtun3"))) {
        x.hook(h).await;
    }
    x.sync().await;
    tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
    x.hook(layer("Bridge0", "br0", "link", "running")).await;
    // Правка — повод старта у туннеля без причины; у `NoModule` — нет (таблица причин).
    x.t().edit(&id(A), TunnelEdit { name: Some("renamed".into()), ..TunnelEdit::default() }).await.unwrap();
    x.sync().await;
    let lines = x.lines();
    assert!(!has(&lines, "link add") && !has(&lines, RMMOD), "{lines:?}");
    open.send(()).unwrap();
    job.await.unwrap().unwrap();
    x.sync().await;
    let lines = x.lines();
    let at = |s: &str| lines.iter().position(|l| l.contains(s)).unwrap_or_else(|| panic!("{s}: {lines:?}"));
    let (rmmod, insmod) = (at(RMMOD), at(INSMOD));
    assert!(at("link del dev opkgtun3") < rmmod, "{lines:?}");
    assert!(rmmod < insmod, "{lines:?}");
    assert!(!lines[..insmod].iter().any(|l| l.contains("link add")), "{lines:?}");
    assert!(lines[insmod..].iter().any(|l| l.contains("link add dev opkgtun3")), "{lines:?}");
    assert!(!x.posts().iter().any(|p| p.to_string().contains("Wireguard2")), "{:?}", x.posts());
    assert!(x.rec_of(A).unwrap().enabled() && x.rec_of(B).unwrap().enabled());
    assert!(!matches!(x.state(A).await, State::Error(_)), "{:?}", x.state(A).await);
}

// Ревью I2: задача кончилась (ответ `Suspend` брошен) — «туннеля нет», перезагрузка идёт
// дальше, остальные поднимаются. Мутация: брошенный ответ — возврат `Closed` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q11_reload_survives_gone_task() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.add(B, Backend::Kernel, 4, "running", Some("amneziawg"), |_| {}).await;
    x.kmod_files("1.0.2", "1.0.1");
    x.go();
    x.sync().await;
    // Запись B снята — задача кончается на следующем событии; запись вернули, ручка в
    // карте осталась от кончившейся задачи (удаление посреди перезагрузки).
    x.owned(B, record::remove).await;
    x.t().x.send(&id(B), Event::World).unwrap();
    let closed = || lock(&x.t().x.tasks).as_ref().unwrap()[&id(B)].is_closed();
    until(closed).await;
    let l = Link::from_system(Backend::Kernel, "OpkgTun4".into(), "opkgtun4".into());
    x.owned(B, move |d, id| {
        record::create(d, id.clone(), sample("tun"), None, 1)?;
        record::set_enabled(d, id, true)?;
        record::set_link(d, id, Some(l))
    })
    .await;
    x.reset();
    x.t().kmod_reload().await.unwrap();
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, RMMOD) && has(&lines, INSMOD), "{lines:?}");
    assert!(has(&lines, "link add dev opkgtun3"), "{lines:?}");
    assert!(!matches!(x.state(A).await, State::Error(_)), "{:?}", x.state(A).await);
}

#[tokio::test(start_paused = true)]
async fn tunnels_q11_status_reports_mismatch() {
    let mut x = sx().await;
    x.kmod_files("1.0.2", "1.0.1");
    x.go();
    let s = x.t().kmod();
    assert_eq!(
        s,
        KmodStatus {
            loaded: true,
            available: true,
            loaded_version: Some("1.0.1".into()),
            disk_version: Some("1.0.2".into()),
            restart_needed: true,
        }
    );
}
