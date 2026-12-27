//! Остановка и удаление (B9, B10).

use super::*;

/// Поднятый туннель с маршрутом до endpoint, DNS и маршрутом по умолчанию.
pub(super) async fn raised() -> Fx {
    let c = tun_with(|c| {
        c.default_route = true;
        c.interface.dns = vec!["1.1.1.1".parse().unwrap()];
    });
    let x = linked(c, LABEL, "running", Some("amneziawg")).await;
    x.owned(|d, id| {
        record::set_endpoint_route(d, id, Some(route("192.0.2.1")))?;
        record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])
    })
    .await;
    x
}

// Мутация: снос до подмены устройства / `no ip global` после `no interface` → красный.
#[tokio::test]
async fn tunnels_b9_remove_order() {
    let x = raised().await;
    let r = super::remove(&x.w, &x.id).await;
    assert_eq!(r.result, Ok(()));
    let n = "OpkgTun3";
    assert_eq!(
        x.ribbon(),
        vec![
            s(up_b(n, false)),
            ip("link del dev opkgtun3"),
            ip("tuntap add dev opkgtun3 mode tun"),
            ip("route del 192.0.2.1/32 dev eth3 proto boot"),
            s(ns_b(n, "1.1.1.1", true)),
            s(droute_b(n, true)),
            s(json!({"parse": "interface OpkgTun3 no ip global"})),
            s(remove_b(n)),
            ip("link del dev opkgtun3"),
        ]
    );
    let t = x.t();
    assert_eq!((t.link(), t.endpoint_route(), t.dns_set().is_empty()), (None, None, true));
}

#[tokio::test]
async fn tunnels_b10_name_server_removed_before_no_interface() {
    let x = raised().await;
    assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
    let p = x.posts();
    let at = |v: Value| p.iter().position(|x| *x == v).unwrap_or_else(|| panic!("{v}: {p:?}"));
    assert!(at(ns_b("OpkgTun3", "1.1.1.1", true)) < at(remove_b("OpkgTun3")));
}

// Мутация: `down`, сервер имён и маршрут по умолчанию снимаются без признака → красный.
#[tokio::test]
async fn tunnels_i6_remove_stopped_sends_only_what_was_set() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("tun")).await;
    let r = super::remove(&x.w, &x.id).await;
    assert_eq!(r.result, Ok(()));
    assert_eq!(r.sent.updown, None);
    assert_eq!(x.posts(), vec![json!({"parse": "interface OpkgTun3 no ip global"}), remove_b("OpkgTun3")]);
}

#[tokio::test]
async fn tunnels_i6_second_stop_sends_nothing() {
    let x = raised().await;
    assert_eq!(super::stop(&x.w, &x.id).await.result, Ok(()));
    let (posts, lines) = (x.posts().len(), x.lines().len());
    let r = super::stop(&x.w, &x.id).await;
    assert_eq!((r.result, r.sent), (Ok(()), Sent::default()));
    assert_eq!((x.posts().len(), x.lines().len()), (posts, lines));
}

#[tokio::test]
async fn tunnels_stop_keeps_record() {
    let x = raised().await;
    assert_eq!(super::stop(&x.w, &x.id).await.result, Ok(()));
    assert!(!x.posts().contains(&remove_b("OpkgTun3")), "{:?}", x.posts());
    assert!(x.t().link().is_some());
    assert_eq!(x.kind("opkgtun3"), DevKind::Tun);
}

fn saves(x: &Fx) -> Vec<Instant> {
    x.f.requests().into_iter().filter(|r| r.body == json!({"system":{"configuration":{"save":{}}}})).map(|r| r.at).collect()
}

// Мутация: удержание после шагов `stop` / без удержания → сохранение во время сноса, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b9_remove_holds_save_until_done() {
    let x = raised().await;
    let delay = SAVE_MAX_WAIT + Duration::from_secs(5);
    x.f.rule(&s(remove_b("OpkgTun3")), Reply::Delay(delay, Box::new(Reply::Ok)));
    // Шаги `stop` длиннее окна сохранения: заказ от `up:false` созрел бы посреди них.
    let slow = SAVE_WINDOW + Duration::from_secs(1);
    x.f.rule(&s(ns_b("OpkgTun3", "1.1.1.1", true)), Reply::Delay(slow, Box::new(Reply::Ok)));
    assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
    let sent = x.f.requests().into_iter().find(|r| r.body == remove_b("OpkgTun3")).unwrap().at;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let s = saves(&x);
    assert!(!s.is_empty());
    assert!(s.iter().all(|at| *at >= sent + delay + SAVE_AFTER_REMOVAL), "{s:?} {sent:?}");
}

// Мутация: удержание до проверки записи → сохранение ждёт паузу сноса, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b9_foreign_refusal_takes_no_hold() {
    let x = linked(tun_with(|_| {}), "Home VPN", "running", None).await;
    let t0 = Instant::now();
    x.w.ndms.saver().request();
    assert_eq!(super::remove(&x.w, &x.id).await.result, Err(Reason::Foreign("OpkgTun3".into())));
    tokio::time::sleep(Duration::from_secs(60)).await;
    let s = saves(&x);
    assert_eq!(s.len(), 1, "{s:?}");
    assert!(s[0] - t0 <= SAVE_WINDOW, "{:?}", s[0] - t0);
}

#[tokio::test]
async fn tunnels_b9_leftover_device_absent_is_ok() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("tun")).await;
    x.rec.rule("link del", Run::FailWith("Cannot find device \"opkgtun3\""));
    assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
    assert!(x.t().link().is_none());
}

/// На первом `link del` запускает параллельный `confirm` (карта грязная) и уступает
/// рантайм: без барьера список прошёл бы посреди подмены.
struct ListDuringDel {
    tape: Arc<Tape>,
    ifaces: crate::ndms::ifaces::Ifaces,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Runner for ListDuringDel {
    fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
        Box::pin(async move {
            let r = self.tape.run(cmd).await;
            let first = cmd.line().contains("link del") && self.task.lock().unwrap().is_none();
            if first {
                let i = self.ifaces.clone();
                i.mark_dirty();
                *self.task.lock().unwrap() = Some(tokio::spawn(async move {
                    i.confirm("OpkgTun3").await.unwrap();
                }));
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            r
        })
    }
}

// Мутация: подмена без `hold_lists` → GET списка между `link del` и `tuntap add`, красный.
#[tokio::test]
async fn tunnels_b9_swap_under_list_hold() {
    let mut x = raised().await;
    let run = Arc::new(ListDuringDel { tape: x.tape.clone(), ifaces: x.w.ndms.ifaces().clone(), task: Mutex::default() });
    x.w.run = run.clone();
    let done = x.f.requests().len();
    assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
    let h = run.task.lock().unwrap().take().unwrap();
    h.await.unwrap();
    let log = x.tape.log.lock().unwrap().clone();
    let at = |l: &str| log.iter().find(|(_, c)| *c == ip(l)).unwrap().0;
    let (del, add) = (at("link del dev opkgtun3"), at("tuntap add dev opkgtun3 mode tun"));
    let gets: Vec<Instant> = x.f.requests()[done..].iter().filter(|r| r.method == "GET").map(|r| r.at).collect();
    assert!(gets.iter().all(|g| *g < del || *g > add), "{gets:?} {del:?} {add:?}");
    assert!(gets.iter().any(|g| *g > add), "{gets:?}");
}
