//! Тесты создания, импорта, удаления и хуков.

use super::*;

/// Порядок хуков создания OpkgTunN на стенде 5.02.C.2: ctrl running, ctrl disabled,
/// IfCreated, IfIpChanged (hookcap 106–109).
fn create_hooks(id: &str, kernel: &str) -> Vec<Hook> {
    hookcap(106..=109, Some(("OpkgTun0", id, kernel))).into_iter().map(|(_, h)| h).collect()
}

async fn create_with_hook(c: &Chan) -> Result<Created, CreateError> {
    c.f.rule("OpkgTun3", Reply::Created("OpkgTun3"));
    let n = c.r.ndms.clone();
    let task = tokio::spawn(async move { n.create("OpkgTun3", &n.creation_flight().await).await });
    first_post(&c.f).await;
    c.sp.push_all(&create_hooks("OpkgTun3", "opkgtun3"));
    within(task).await.unwrap()
}

#[tokio::test]
async fn rci_b6_create_confirmed_by_hook_gives_kernel_name() {
    let c = chan().await;
    let created = create_with_hook(&c).await.unwrap();
    assert_eq!((created.id(), created.kernel()), ("OpkgTun3", "opkgtun3"));
    assert_eq!(list_gets(&c.f).len(), 0, "список при подтверждении хуком");
    assert_eq!(cmds(&c.f), vec![json!({"interface":{"OpkgTun3":{}}})]);
}

// Мутация: без проверки фразы → ожидание, список, снос; красный.
#[tokio::test(start_paused = true)]
async fn rci_b6_no_phrase_touches_nothing() {
    let c = chan().await;
    match c.r.ndms.create("OpkgTun3", &c.r.ndms.creation_flight().await).await {
        Err(CreateError::NotCreated { .. }) => {}
        other => panic!("{other:?}"),
    }
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(cmds(&c.f), vec![json!({"interface":{"OpkgTun3":{}}})], "ровно один POST записи");
    assert!(list_gets(&c.f).is_empty());
}

// Мутация: повтор списка после первого «нет устройства» → второй GET, красный.
#[tokio::test(start_paused = true)]
async fn rci_b6_no_hook_one_list_then_removed() {
    let c = chan().await;
    c.f.rule("OpkgTun3", Reply::Created("OpkgTun3"));
    let t0 = tokio::time::Instant::now();
    match c.r.ndms.create("OpkgTun3", &c.r.ndms.creation_flight().await).await {
        Err(CreateError::Unconfirmed { id, removed }) => assert_eq!((id.as_str(), removed), ("OpkgTun3", true)),
        other => panic!("{other:?}"),
    }
    let gets = list_gets(&c.f);
    assert_eq!(gets.len(), 1);
    assert_eq!(gets[0] - t0, CREATE_CONFIRM, "список ровно через срок");
    let done = c.f.requests().len();
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(cmds(&c.f), vec![json!({"interface":{"OpkgTun3":{}}}), json!({"interface":{"OpkgTun3":{"no":true}}})]);
    let later: Vec<Value> = c.f.requests()[done..].iter().map(|r| r.body.clone()).collect();
    assert_eq!(later, vec![save_body()], "после сноса — только сохранение");
}

// Снос отвергнут — `removed: false`, запись осталась: туннель обязан это сообщить.
// Мутация: `removed: true` безусловно → красный.
#[tokio::test(start_paused = true)]
async fn rci_b6_unconfirmed_removal_rejected_reports_not_removed() {
    let c = chan().await;
    c.f.rule("\"no\":true", Reply::Status("boom"));
    c.f.rule("OpkgTun3", Reply::Created("OpkgTun3"));
    match c.r.ndms.create("OpkgTun3", &c.r.ndms.creation_flight().await).await {
        Err(CreateError::Unconfirmed { id, removed }) => assert_eq!((id.as_str(), removed), ("OpkgTun3", false)),
        other => panic!("{other:?}"),
    }
    c.f.clear_rules();
    c.f.rule("\"no\":true", Reply::Transport);
    c.f.rule("OpkgTun4", Reply::Created("OpkgTun4"));
    match c.r.ndms.create("OpkgTun4", &c.r.ndms.creation_flight().await).await {
        Err(CreateError::Unconfirmed { removed, .. }) => assert!(!removed, "обрыв POST сноса"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn rci_b6_import_takes_name_from_reply() {
    let c = chan().await;
    c.f.rule("import", Reply::Imported { created: "Wireguard2", intersects: "" });
    let n = c.r.ndms.clone();
    let task = tokio::spawn(async move { n.import_wireguard(b"[Interface]\n", "a.conf", wg, &n.creation_flight().await).await });
    first_post(&c.f).await;
    c.sp.push(&hk(HookKind::IfCreated, "Wireguard2", "nwg2"));
    let created = within(task).await.unwrap().unwrap();
    assert_eq!((created.id(), created.kernel()), ("Wireguard2", "nwg2"));
    c.f.clear_rules();
    c.f.rule(
        "import",
        Reply::Raw(r#"{"interface":{"wireguard":{"import":{"created":"","intersects":"","status":[{"status":"message","message":"no peers"}]}}}}"#),
    );
    match c.r.ndms.import_wireguard(b"[Interface]\n", "b.conf", wg, &c.r.ndms.creation_flight().await).await {
        Err(CreateError::NotCreated { messages }) => assert_eq!(messages, vec!["no peers"]),
        other => panic!("{other:?}"),
    }
}

pub(super) fn wg(id: &str) -> bool {
    id.starts_with("Wireguard")
}

// П5: засчитать импорту можно только WireguardN — чужой UsbLte0, появившийся в полёте
// импорта, остаётся чужим (обычный путь, «грязно»). Мутация: без проверки `own` →
// кредит уходит UsbLte0, красный.
#[tokio::test]
async fn rci_import_credit_only_wireguard() {
    let c = chan().await;
    c.f.rule("import", Reply::Imported { created: "Wireguard2", intersects: "" });
    let n = c.r.ndms.clone();
    let task = tokio::spawn(async move { n.import_wireguard(b"[Interface]\n", "a.conf", wg, &n.creation_flight().await).await });
    first_post(&c.f).await;
    c.sp.push(&hk(HookKind::IfCreated, "UsbLte0", "usb0"));
    c.sp.push(&hk(HookKind::IfCreated, "Wireguard2", "nwg2"));
    within(task).await.unwrap().unwrap();
    assert_eq!((c.r.ndms.imported("UsbLte0"), c.r.ndms.imported("Wireguard2")), (false, true));
}

#[tokio::test]
async fn rci_b9_remove_unable_to_find_is_already_absent() {
    let c = chan().await;
    c.f.rule("Wireguard9", Reply::Status("unable to find interface \"Wireguard9\"."));
    c.f.rule("Wireguard8", Reply::Status("boom"));
    let hold = c.r.ndms.saver().hold_for_removal().await;
    assert_eq!(c.r.ndms.remove("Wireguard9", &hold).await.unwrap(), Removed::AlreadyAbsent);
    assert_eq!(c.r.ndms.remove("Wireguard0", &hold).await.unwrap(), Removed::Gone);
    match c.r.ndms.remove("Wireguard8", &hold).await {
        Err(WriteError::Status { failures, .. }) => assert_eq!(failures, vec!["boom"]),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn rci_b9_remove_under_hold_then_5s_before_save() {
    let c = chan().await;
    let saves = || c.f.requests().into_iter().filter(|r| r.body == save_body()).map(|r| r.at).collect::<Vec<_>>();
    let hold = c.r.ndms.saver().hold_for_removal().await;
    assert_eq!(c.r.ndms.remove("Wireguard0", &hold).await.unwrap(), Removed::Gone);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(saves().is_empty(), "сохранение при живом удержании");
    drop(hold);
    let released = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(60)).await;
    let s = saves();
    assert_eq!(s.len(), 1);
    assert!(s[0] - released >= save::SAVE_AFTER_REMOVAL, "{:?}", s[0] - released);
}

pub(super) fn hk(kind: HookKind, id: &str, system_name: &str) -> Hook {
    let e = String::new;
    Hook { kind, id: id.into(), system_name: system_name.into(), layer: e(), level: e(), address: e() }
}

fn filler(i: usize) -> Hook {
    hk(HookKind::IfIpChanged, &format!("Filler{i}"), "")
}

/// Ждать условия с потолком `within` (inotify и spool — настоящие, время не подменено).
async fn until(mut cond: impl AsyncFnMut() -> bool) {
    within(async {
        while !cond().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

async fn recv(rx: &mut mpsc::Receiver<Hook>) -> Hook {
    within(rx.recv()).await.expect("приёмник закрыт")
}

// Мутация: хук наружу до применения к карте → насос, ждущий у полного приёмника, хук 23
// не применил, карта показывает conf running (строка 11), красный.
#[tokio::test]
async fn rci_b15_hooks_forwarded_in_spool_order_after_map() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard2", json!({"summary":{"layer":{"conf":"running"}}}));
    let mut c = chan_on(f).await;
    let hs: Vec<Hook> = hookcap(5..=34, None).into_iter().map(|(_, h)| h).collect();
    assert_eq!(hs.len(), 28);
    let line23 = hs.iter().position(|h| (h.layer.as_str(), h.level.as_str()) == ("conf", "disabled")).unwrap();
    assert_eq!(line23, 17, "строка 23 захвата");
    // Заполнители перед захватом: IfCreated (строка 7) — последний, что влезает в
    // приёмник, — полный приёмник значит «IfCreated применён». Список снимается тогда, и
    // хуки 9.. ложатся на чистую карту.
    let created = hs.iter().position(|h| h.kind == HookKind::IfCreated).unwrap();
    let pad = hooks::HOOKS_CAP - 1 - created;
    // Сколько прочитать, чтобы насос применил строку 23 и ждал места, чтобы отдать её.
    // Насос применил HOOKS_CAP + 1 + прочитанные; строка 23 — элемент pad + line23 + 1.
    let reads = pad + line23 - hooks::HOOKS_CAP;
    c.sp.push_all(&(0..pad).map(filler).collect::<Vec<_>>());
    c.sp.push_all(&hs);
    until(async || c.hooks.len() == hooks::HOOKS_CAP).await;
    // Хук, применённый во время списка, метит карту снова (B14): список повторяется,
    // пока snapshot не обойдётся без GET — тогда насос стоит, карта чистая.
    let n = c.r.ndms.clone();
    let f = &c.f;
    until(async || {
        let before = list_gets(f).len();
        n.ifaces().snapshot(Duration::MAX).await.unwrap();
        list_gets(f).len() == before
    })
    .await;
    let base = list_gets(&c.f).len();
    let m = within(c.r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
    assert_eq!(m["Wireguard2"].conf, "running");
    for i in 0..reads {
        assert_eq!(recv(&mut c.hooks).await, filler(i));
    }
    // Мутация «отдать до apply»: строка 23 у насоса, но не применена — условие не наступит.
    until(async || n.ifaces().snapshot(Duration::MAX).await.unwrap()["Wireguard2"].conf == "disabled").await;
    assert_eq!(list_gets(&c.f).len(), base, "карта без нового списка");
    let mut got = Vec::new();
    for _ in reads..pad + hs.len() {
        got.push(recv(&mut c.hooks).await);
    }
    let (fill, ours): (Vec<Hook>, Vec<Hook>) = got.into_iter().partition(|h| h.id.starts_with("Filler"));
    assert_eq!(fill, (reads..pad).map(filler).collect::<Vec<_>>());
    assert_eq!(ours, hs, "порядок spool");
}

// Мутация: насос не отдаёт `Time` дальше → первым приходит `Filler1`, красный.
#[tokio::test]
async fn time_hook_reaches_the_receiver() {
    let mut c = chan().await;
    c.sp.push(&hk(HookKind::Time, "", ""));
    c.sp.push(&filler(1));
    assert_eq!(recv(&mut c.hooks).await, hk(HookKind::Time, "", ""));
    assert_eq!(recv(&mut c.hooks).await, filler(1));
}

// Мутация: приёмник без потолка (unbounded) → насос применил все 200, красный.
#[tokio::test]
async fn rci_r23_full_receiver_backpressures_spool() {
    let mut c = chan().await;
    let conf = |i: usize| Hook { layer: "conf".into(), level: format!("c{i}"), ..hk(HookKind::IfLayerChanged, "OpkgTun10", "opkgtun10") };
    let hs: Vec<Hook> = (1..=200).map(conf).collect();
    c.sp.push_all(&hs);
    let n = c.r.ndms.clone();
    let applied = async || -> usize {
        let m = n.ifaces().snapshot(Duration::MAX).await.unwrap();
        m["OpkgTun10"].conf.trim_start_matches('c').parse().unwrap_or(0)
    };
    until(async || c.hooks.len() >= hooks::HOOKS_CAP && applied().await > hooks::HOOKS_CAP).await;
    // Отсутствие продвижения проверяется только окном: условия «насос больше не пойдёт»
    // снаружи не видно. Без потолка 200 хуков разбираются за единицы мс.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let applied = applied().await;
    // Приёмник полон (HOOKS_CAP) + один у насоса; остальное — в канале читателя и в файле.
    assert!((hooks::HOOKS_CAP..=hooks::HOOKS_CAP + 1).contains(&applied), "применено {applied}");
    let mut got = Vec::new();
    for _ in 0..200 {
        got.push(recv(&mut c.hooks).await);
    }
    assert_eq!(got, hs);
}

#[tokio::test]
async fn rci_b15_waiter_does_not_swallow_hook() {
    let mut c = chan().await;
    create_with_hook(&c).await.unwrap();
    let mut got = Vec::new();
    for _ in 0..4 {
        got.push(recv(&mut c.hooks).await);
    }
    assert_eq!(got, create_hooks("OpkgTun3", "opkgtun3"));
}
#[tokio::test]
async fn tunnels_b9_facade_hold_lists_is_list_barrier() {
    let c = chan().await;
    let hold = c.r.ndms.hold_lists().await;
    // Своя запись карту не грязнит (П1) — список нужен по иной причине.
    c.r.ndms.ifaces().mark_dirty();
    assert!(tokio::time::timeout(Duration::from_millis(200), c.r.ndms.ifaces().snapshot(Duration::MAX)).await.is_err());
    assert!(list_gets(&c.f).is_empty());
    drop(hold);
    within(c.r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
    assert_eq!(list_gets(&c.f).len(), 1);
}
