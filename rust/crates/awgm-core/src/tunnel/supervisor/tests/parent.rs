//! Хук `conf` родителя (B18): ребёнок, ждущий уже поднятого, и родитель, упавший под работающим.

use super::*;

pub(super) const PARENT: u8 = 4;
/// Новый родитель, к которому уводит правка.
const NEXT: u8 = 5;
const C: &str = "t-cccccc";

/// Выключенные родитель `B` и ребёнок `A` через него; супервизор сведён.
async fn family(be: Backend) -> Sx {
    let mut x = sx().await;
    x.dns(&[(HOST, Ok(vec!["192.0.2.9".parse().unwrap()]))]);
    x.add(B, be, PARENT, "disabled", None, |_| {}).await;
    x.add(A, be, 3, "disabled", None, |c| {
        c.wan = WanRef::Tunnel(id(B));
        c.interface.addresses = vec!["10.0.0.3/32".into()];
        c.peer.endpoint = format!("{HOST}:51820");
    })
    .await;
    for i in [A, B] {
        x.owned(i, |d, id| record::set_enabled(d, id, false)).await;
    }
    if be == Backend::NativeWg {
        for n in [3, PARENT] {
            x.f.set_peer(&names(be, n).0, KEY, "192.0.2.1");
        }
    }
    x.go();
    x.sync().await;
    x
}

/// Оба включены, хука родителя ещё нет: ребёнок его ждёт.
pub(super) async fn waiting(be: Backend) -> Sx {
    let x = family(be).await;
    x.turn(B, true).await;
    x.turn(A, true).await;
    assert_eq!((x.reason(), x.routed(be)), (Some(Reason::ParentDown), 0), "{be:?}");
    x
}

impl Sx {
    async fn turn(&self, i: &str, on: bool) {
        self.t().set_enabled(&id(i), on).await.unwrap();
        self.sync().await;
        // Уведомление родителя разбирается после его шага.
        self.sync().await;
    }

    /// NDMS исполнил `up`/`down` записи `n`: список, у kernel — устройство, и хук.
    pub(super) async fn conf(&self, be: Backend, n: u8, up: bool) {
        let (ndms, kernel) = names(be, n);
        let level = if up { "running" } else { "disabled" };
        self.iface(&ndms, &format!("tun [awgm:{}]", match n { PARENT => B, NEXT => C, _ => A }), level);
        if be == Backend::Kernel {
            let _ = std::fs::remove_dir_all(self.w.sysfs.join(&kernel));
            self.dev(&kernel, if up { "amneziawg" } else { "tun" });
        }
        self.hook(layer(&ndms, &kernel, "conf", level)).await;
        self.sync().await;
    }

    pub(super) fn reason(&self) -> Option<Reason> {
        self.t().x.mem(&id(A)).reason
    }

    /// Путь ребёнка — в родителя: сколько раз его ставили с прошлого `reset`.
    pub(super) fn routed(&self, be: Backend) -> usize {
        self.routed_to(be, PARENT)
    }

    fn routed_to(&self, be: Backend, n: u8) -> usize {
        let (ndms, kernel) = names(be, n);
        let (route, bind) = (format!("route replace 192.0.2.9/32 dev {kernel}"), format!(r#""connect":{{"via":"{ndms}"}}"#));
        match be {
            Backend::Kernel => self.lines().iter().filter(|l| l.contains(&route)).count(),
            Backend::NativeWg => self.posts().iter().filter(|p| p.to_string().contains(&bind)).count(),
        }
    }

    /// Родитель и ребёнок работают, хуки обоих пришли; счёт — с нуля.
    async fn both_up(&mut self, be: Backend) {
        self.turn(B, true).await;
        self.conf(be, PARENT, true).await;
        self.turn(A, true).await;
        self.conf(be, 3, true).await;
        assert_eq!(self.reason(), None);
        self.reset();
    }
}

// Ребёнка включили сразу после родителя: `ParentUp` уже прошёл, а хука `conf running` ещё нет — карта
// показывает родителя лежащим. Его приход будит ребёнка; тот же хук ещё раз ничего не шлёт. Мутация: хук
// родителя детям не шлётся / будит и не ждущего → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_hook_wakes_waiting_child() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        let mut x = waiting(be).await;
        x.conf(be, PARENT, true).await;
        assert_eq!((x.reason(), x.routed(be)), (None, 1), "{be:?}");
        x.conf(be, 3, true).await;
        x.reset();
        x.conf(be, PARENT, true).await;
        assert_eq!((x.reason(), x.sent()), (None, (0, 0)), "{be:?}");
    }
}

// Родителя выключили — на роутере или «Стоп» в панели, — либо снесли: у работающего ребёнка причина, команд
// нет, он включён. Подъём её снимает: путь поставлен один раз, на прежнем адресе и без DNS; повтор хука ничего
// не шлёт. Короткое падение, оба хука одной пачкой, — тоже подъём. Мутация: падение не разбирается / снос —
// не падение / ребёнок гасится / подъём идёт полным стартом → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_fall_shown_on_running_child() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        for by_us in [false, true] {
            let case = format!("{be:?} {by_us}");
            let mut x = family(be).await;
            x.both_up(be).await;
            let calls = x.dns_calls();
            if by_us {
                x.turn(B, false).await;
                assert_eq!(x.reason(), None, "{case}: роутер ещё не ответил");
                x.reset();
            }
            for _ in 0..2 {
                x.conf(be, PARENT, false).await;
                assert_eq!((x.state(A).await, x.sent()), (State::Error(Reason::ParentDown), (0, 0)), "{case}");
            }
            assert!(x.rec_of(A).unwrap().enabled(), "{case}");
            if by_us {
                x.turn(B, true).await;
                assert_eq!((x.reason(), x.routed(be)), (Some(Reason::ParentDown), 0), "{case}: роутер ещё не ответил");
            }
            x.conf(be, PARENT, true).await;
            x.conf(be, PARENT, true).await;
            assert_eq!((x.reason(), x.routed(be), x.dns_calls()), (None, 1, calls), "{case}");
        }
        let mut x = family(be).await;
        x.both_up(be).await;
        let (ndms, kernel) = names(be, PARENT);
        for level in ["disabled", "running"] {
            let h = layer(&ndms, &kernel, "conf", level);
            x.w.ndms.ifaces().apply(h.clone());
            x.hooks.try_send(h).unwrap();
        }
        x.sync().await;
        assert_eq!((x.reason(), x.routed(be)), (None, 1), "{be:?}");
        x.reset();
        x.hook(Hook { kind: HookKind::IfDestroyed, ..layer(&ndms, &kernel, "", "") }).await;
        x.sync().await;
        assert_eq!((x.reason(), x.routed(be)), (Some(Reason::ParentDown), 0), "{be:?}");
    }
}

// Правка ведёт работающего ребёнка к лежащему `C`, а прежний родитель `B` перезапустился — на роутере или из
// панели: путь через `B` ставится снова, один раз; повтор хука — ничего. Правка и её причина на месте, и подъём
// `C` её применяет. Мутация: детей искать по записи / причину трогать / правку применять / прежнему слать и без
// падения → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_old_parent_restart_rejoins_waiting_child() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        for by_us in [false, true] {
            let case = format!("{be:?} {by_us}");
            let mut x = family(be).await;
            x.both_up(be).await;
            x.add(C, be, NEXT, "disabled", None, |_| {}).await;
            let via = TunnelEdit { wan: Some(WanRef::Tunnel(id(C))), ..TunnelEdit::default() };
            x.t().edit(&id(A), via).await.unwrap();
            x.sync().await;
            assert_eq!(x.reason(), Some(Reason::ParentDown), "{case}");
            x.reset();
            x.conf(be, PARENT, true).await;
            assert_eq!(x.sent(), (0, 0), "{case}: падения не было");
            if by_us {
                x.turn(B, false).await;
            }
            x.conf(be, PARENT, false).await;
            x.reset();
            if by_us {
                x.turn(B, true).await;
                assert_eq!(x.routed(be), 0, "{case}: роутер ещё не ответил");
            }
            x.conf(be, PARENT, true).await;
            x.conf(be, PARENT, true).await;
            assert_eq!((x.routed(be), x.routed_to(be, NEXT), x.reason()), (1, 0, Some(Reason::ParentDown)), "{case}");
            x.conf(be, NEXT, true).await;
            assert_eq!((x.routed_to(be, NEXT), x.reason()), (1, None), "{case}");
        }
    }
}

// «Старт» упавшего родителя, а его хук раньше конца шага: путь ставит первый из поводов, второй уже ничего.
// «Перезапустить»: до хуков роутер ещё не исполнил команд — путь ставится после подъёма, и один раз. Мутация:
// задача родителя — повод и без падения / падение не забыто → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_start_and_restart_place_path_once() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        let mut x = family(be).await;
        x.both_up(be).await;
        x.turn(B, false).await;
        x.conf(be, PARENT, false).await;
        x.reset();
        x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
        x.t().set_enabled(&id(B), true).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let (ndms, kernel) = names(be, PARENT);
        x.iface(&ndms, &format!("tun [awgm:{B}]"), "running");
        x.dev(&kernel, "amneziawg");
        x.hook(layer(&ndms, &kernel, "conf", "running")).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(x.t().x.mem(&id(B)).busy, "{be:?}: хук раньше конца шага");
        x.sync().await;
        x.sync().await;
        assert_eq!((x.routed(be), x.reason()), (1, None), "{be:?}");

        x.f.clear_rules();
        x.reset();
        assert!(x.t().restart(&id(B)).unwrap());
        x.sync().await;
        x.sync().await;
        assert_eq!(x.ups(), [false, true], "{be:?}");
        assert_eq!(x.routed(be), 0, "{be:?}: хуков ещё нет");
        x.conf(be, PARENT, false).await;
        assert_eq!(x.reason(), Some(Reason::ParentDown), "{be:?}");
        x.conf(be, PARENT, true).await;
        assert_eq!((x.routed(be), x.reason()), (1, None), "{be:?}");
    }
}

// «Перезапустить» родителя, а конец его шага попал между хуками `disabled` и `running`: путь ставит подъём, а
// не сообщение задачи, — один раз. Мутация: `ParentUp` принят без карты → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_restart_step_ends_between_hooks() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        let mut x = family(be).await;
        x.both_up(be).await;
        x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
        assert!(x.t().restart(&id(B)).unwrap());
        tokio::time::sleep(Duration::from_millis(500)).await;
        let (ndms, kernel) = names(be, PARENT);
        x.iface(&ndms, &format!("tun [awgm:{B}]"), "disabled");
        x.hook(layer(&ndms, &kernel, "conf", "disabled")).await;
        assert!(x.t().x.mem(&id(B)).busy, "{be:?}: хук раньше конца шага");
        x.sync().await;
        x.sync().await;
        assert_eq!((x.routed(be), x.reason()), (0, Some(Reason::ParentDown)), "{be:?}");
        x.f.clear_rules();
        x.conf(be, PARENT, true).await;
        assert_eq!((x.routed(be), x.reason()), (1, None), "{be:?}");
    }
}
