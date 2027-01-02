//! Своё окно и `Settle` (задача 13).

use super::*;

// --- Своё окно, `Settle`, переключатель не от нас (задача 13) ---

/// Хуки захвата по записи `from`, переименованные в свою запись.
pub(super) fn cap(lines: std::ops::RangeInclusive<usize>, from: &str, be: Be) -> Vec<(Duration, Hook)> {
    hookcap(lines, Some((from, be.ndms(), be.kernel())))
}

pub(super) const NOT_US_UP: &str = "поднят не нами";
pub(super) const NOT_US_DOWN: &str = "выключен не нами";
pub(super) const NOT_US_ENABLE: &str = "включён не нами";

impl Fx {
    /// Сведён и подтверждён: `Enable`, хук `conf running`, конец окна (`Settle`: `Agreed`).
    pub(super) async fn settled(&mut self) {
        self.converge().await;
        let hs = match self.be {
            Be::N => cap(11..=11, "Wireguard2", Be::N),
            Be::K => cap(110..=110, "OpkgTun0", Be::K),
        };
        self.hooks(hs, true).await;
        tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
        self.sync().await;
        assert_eq!(self.reason(), None);
    }

    /// Пачка «выключено» стенда (строки 20–23 / 114–117), список отражает.
    pub(super) async fn disabled_burst(&self) {
        self.hooks(self.be.burst(20..=23, 114..=117), true).await;
    }

    /// Подъём не нами: пачка хуков стенда, срок пробы вышел, она разобрана.
    pub(super) async fn raised_outside(&self) {
        self.hooks(cap(11..=18, "Wireguard2", self.be), true).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        self.sync().await;
    }

    /// Конец своего окна прошёл, `Settle` разобран.
    pub(super) async fn after_window(&self) {
        tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
        self.sync().await;
    }

    /// Роутер молчал, причина об этом, и он заговорил. Супервизор шлёт `World` только тем, кто ждёт NDMS.
    pub(super) async fn router_speaks(&self) {
        assert!(matches!(self.reason(), Some(Reason::Ndms(_))), "{:?}", self.reason());
        self.f.clear_rules();
        self.after_window().await;
        self.on(Event::World).await;
    }

    pub(super) fn gets(&self) -> usize {
        self.f.gets("/rci/show/interface")
    }

    fn kmod_gone(&self) {
        std::fs::remove_dir_all(self.w.kmod.sys_module.join(crate::sys::kmod::MODULE)).unwrap();
    }
}

// Мутации: убрать строку 5 `settle` → `ExternalDown`; подтверждение только по намерению.
#[tokio::test(start_paused = true)]
async fn tunnels_n1_suspend_then_insmod_fails_keeps_intent_and_reason() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.go();
    let (tx, rx) = oneshot::channel();
    x.ev(Event::Suspend(tx));
    assert_eq!(rx.await.unwrap(), Ok(()));
    x.disabled_burst().await;
    x.kmod_gone();
    x.ev(Event::KmodLoaded);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::NoModule(_))), "{:?}", x.reason());
    x.after_window().await;
    tokio::time::sleep(Duration::from_secs(3600)).await;
    x.sync().await;
    assert!(x.t().enabled());
    assert!(matches!(x.reason(), Some(Reason::NoModule(_))), "{:?}", x.reason());
}

// kernel-старт: шаг 3 послал `down`, батч шага 4 отвергнут, `up` не ушёл. Мутация: без
// строки 5 `settle` → `NotApplied`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_n1_kernel_start_down_then_wan_down_keeps_reason() {
    let mut x = fx(Be::K, "running", Some("tun"), |_| {}).await;
    x.f.rule("\"mask\"", Reply::Status("bad address"));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.ups(), [false]);
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    x.after_window().await;
    assert!(x.t().enabled());
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    assert_eq!(x.ups(), [false]);
}

// Мутация: `Agreed` не подтверждает → `NotApplied` → намерение остаётся, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_n1_lost_confirm_hook_then_user_disables_in_webui() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.converge().await;
        // Хук подтверждения потерян; конец окна — проба `running`.
        x.after_window().await;
        assert_eq!(x.reason(), None);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let posts = x.posts().len();
        crate::log::take_lines();
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled(), "{be:?}");
        assert_eq!(x.posts().len(), posts, "{be:?}: {:?}", x.posts());
        assert_eq!(logged("I ", NOT_US_DOWN).len(), 1, "{be:?}");
    }
}

// Мутация: `conf running` не сбрасывает встречный хук → `ExternalDown`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_t1_bounce_in_window_then_probe_fails_keeps_intent() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.converge().await;
        let posts = x.posts().len();
        x.hooks(cap(11..=11, "Wireguard2", be), true).await;
        // Отскок (B20): строки 23 и 27 с их задержками.
        x.hooks(cap(23..=27, "Wireguard2", be), true).await;
        x.f.rule("", Reply::FailList);
        x.after_window().await;
        assert!(x.t().enabled(), "{be:?}");
        assert_eq!(x.posts().len(), posts, "{be:?}");
    }
}

// Мутация: поколение только при `updown` → окна без `up`/`down` не разбираются, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_t2_window_without_updown_still_settles() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", Some("amneziawg"), |_| {}).await;
        *x.wan.lock().unwrap() = WanModel::default();
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!((x.reason(), x.sent()), (Some(Reason::WanDown), (0, 0)));
        // Интерфейс поднялся (NDMS), затем WAN: приём работающего без `up`/`down`.
        x.hooks(cap(11..=11, "Wireguard2", be), true).await;
        x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        let t0 = Instant::now();
        assert_eq!(x.reason(), None, "{be:?}");
        assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts());
        if be == Be::K {
            assert!(has(&x.lines(), "syncconf"), "{:?}", x.lines());
        } else {
            assert!(!x.posts().is_empty());
        }
        let (posts, gets) = (x.posts().len(), x.gets());
        tokio::time::sleep(Duration::from_secs(10)).await;
        // Окно без `up`/`down` ничего не ждёт (стенд 21.12 08:41): выключение — факт не
        // от нас, проба через `CONF_SETTLE`, а не в конце окна.
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        // Решают хуки — без списка (решение владельца 21.12).
        assert_eq!(x.gets(), gets, "{be:?}");
        assert!(!x.t().enabled(), "{be:?}");
        assert!(Instant::now() < t0 + OWN_WINDOW);
        assert_eq!(x.posts().len(), posts);
    }
}

// Решение владельца 21.12: выключен не нами (или нашим «Стоп» без команд), затем
// включён не нами вне своего окна — намерение «включён», второго `up` нет. Мутация:
// строка 1 `conf_hook` и для ушедшей команды → встречного подъёма нет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_t3_external_up_after_external_down_enables() {
    for via_stop in [false, true] {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        x.disabled_burst().await;
        if via_stop {
            // «Стоп» по уже выключенной: `down` не уходит.
            x.intent(false).await;
            x.ev(Event::Disable);
            x.sync().await;
        }
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled(), "via_stop={via_stop}");
        crate::log::take_lines();
        x.raised_outside().await;
        assert!(x.t().enabled(), "via_stop={via_stop}");
        assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "via_stop={via_stop}");
        assert!(logged("W ", NOT_US_UP).is_empty());
        assert_eq!(x.ups(), [true], "via_stop={via_stop}: {:?}", x.posts());
        assert_ne!(x.observed().await, State::External);
    }
}

// Мутация: без строки 5 `settle` → `ExternalDown`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_t5_failed_delete_is_not_external_down() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.f.rule(r#"{"interface":{"Wireguard2":{"no":true}}}"#, Reply::Transport);
    x.go();
    crate::log::take_lines();
    assert!(x.delete().await.is_err());
    assert_eq!(x.ups(), [false]);
    x.disabled_burst().await;
    x.after_window().await;
    assert!(x.t().enabled());
    assert!(logged("I ", NOT_US_DOWN).is_empty());
}

#[tokio::test(start_paused = true)]
async fn tunnels_t5_import_raising_interface_is_not_external_up() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.intent(false).await;
    x.go();
    crate::log::take_lines();
    x.unlink().await;
    x.ev(Event::Created);
    x.import_seen().await;
    x.sync().await;
    assert_eq!(x.reason(), None);
    assert!(x.t().link().is_some());
    // Импорт поднял запись, затем её гасит наш `down`.
    x.hooks(cap(11..=11, "Wireguard2", Be::N), true).await;
    x.hooks(cap(23..=23, "Wireguard2", Be::N), true).await;
    x.after_window().await;
    assert!(logged("W ", NOT_US_UP).is_empty());
}

// Ревью T7 с решением ревью задачи 12: недонастроенный батч nativewg гасится, и `cmd` —
// этот `down`; хук его подтверждения причину `Rejected` не снимает. kernel: `down`
// шага 3 подтверждён, причина `Ndms` от батча шага 4 — не от команды, остаётся.
// Мутация: `Confirmed` снимает любую причину / любую `Ndms` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_t7_confirm_keeps_reason_of_other_batch_item() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.rule("\"mask\"", Reply::Status("bad address"));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.ups(), [true, false]);
    x.hooks(cap(23..=23, "Wireguard2", Be::N), true).await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());

    let mut x = fx(Be::K, "running", Some("tun"), |_| {}).await;
    x.f.rule("\"global\"", Reply::Transport);
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.ups(), [false]);
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.disabled_burst().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
}

// Мутация: отклонённый `down` становится `cmd` → `NotApplied`, повтор, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_t4_rejected_stop_does_not_become_cmd() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.settled().await;
    x.f.rule("\"up\":false", Reply::Status("busy"));
    x.intent(false).await;
    crate::log::take_lines();
    let t0 = Instant::now();
    x.ev(Event::Disable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))));
    let posts = x.posts().len();
    x.after_window().await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    tokio::time::sleep_until(t0 + Duration::from_secs(50)).await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.posts().len(), posts);
    // Поднят нашей командой — не «не нами».
    assert!(logged("W ", NOT_US_UP).is_empty());
}

// Мутация: подтверждённая команда причину `Ndms` не снимает → второй `up:false`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_n4_confirmed_stop_clears_ndms_reason() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.settled().await;
    x.f.rule("\"up\":false", Reply::Transport);
    x.intent(false).await;
    let t0 = Instant::now();
    x.ev(Event::Disable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    let posts = x.posts().len();
    x.disabled_burst().await;
    assert_eq!(x.reason(), None);
    crate::log::take_lines();
    x.hooks(cap(68..=73, "Wireguard1", Be::N), true).await;
    tokio::time::sleep_until(t0 + Duration::from_secs(50)).await;
    x.ev(Event::World);
    x.sync().await;
    // Подъём после подтверждённого `down` — включение не нами (21.12 (б)): ни второго
    // `up:false`, ни `up:true`.
    let _ = posts;
    assert_eq!(x.ups(), [true, false], "{:?}", x.posts());
    assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1);
}
