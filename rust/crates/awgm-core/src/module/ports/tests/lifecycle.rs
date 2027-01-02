//! Тесты перезапуска ядра, прав модулей и снятия по метке.

use super::*;

// I2: ядро упало, модуль и его слушатель живы. Мутации: без `early` → строка снята; `early` и у
// остановленного или после pid → чужая служба открыта, красный.
#[tokio::test]
async fn ports_survive_core_crash() {
    let mut x = px().await;
    x.opened(2053).await;
    process(&x.w.proc, 42, GROUP, &[100]);
    socket(&x.w.proc, "tcp", 2053, "0A", 100);
    x.restart();
    x.events();
    x.f.clear();
    let was = x.file();
    // Прежний процесс ещё не снят, затем модуль запущен.
    for (state, pid) in [(ModuleState::Starting, None), (ModuleState::Running, Some(GROUP))] {
        x.module(state, pid);
        x.p.converge(None).await;
        assert_eq!((x.posts(), x.file()), (vec![], was));
    }
    assert_eq!((x.state().await, x.events()), (APPLIED, vec![PortState::Applied]));
    // Порт у чужого: судят и работающего, и остановленного.
    for (state, pid) in [(ModuleState::Running, Some(50)), (ModuleState::Waiting, None), (ModuleState::Stopped, None), (ModuleState::Failed, None), (ModuleState::Outdated, None)] {
        x.f.acl(|l, _| *l = vec![open("_WEBADMIN_PPPoE0", "hello", 2053)]);
        x.module(state, pid);
        x.p.converge(None).await;
        assert_eq!(x.lines(), Vec::<Value>::new(), "{state:?}");
    }
}

// M2, B8: интернета нет, на одном WAN строка стоит, на другом пропала. Мутация: без текущего WAN — не
// открыт → `not_applied`, красный.
#[tokio::test]
async fn ports_applied_without_current_wan() {
    let mut x = px().await;
    x.go(Some(PPP), &[PPP, LTE]);
    x.opened(2053).await;
    x.events();
    x.f.acl(|l, _| l.truncate(1));
    x.go(None, &[PPP, LTE]);
    x.p.converge(None).await;
    assert_eq!(x.state().await, (PortState::Applied, Some(at("UsbLte0", GONE))));
    assert_eq!(x.events(), [PortState::Applied]);
    x.f.acl(|l, _| l.clear());
    assert_eq!(x.state().await, removed(GONE));
}

// M3: удаление мимо отказа роутера, затем модуль с тем же именем. Мутации: `shut` не ставит отметку →
// порт остался; закрывает и чужие → красный.
#[tokio::test]
async fn ports_forced_removal_leaves_no_open_claim() {
    let mut x = px().await;
    x.opened(2053).await;
    assert_eq!(x.put("other", 2054).await, Ok(APPLIED));
    x.f.rule("access-list", Reply::Status("boom"));
    x.p.purge(Some(&m("hello"))).await.unwrap_err();
    x.p.shut(&m("hello")).await.unwrap();
    x.f.clear_rules();
    x.restart();
    x.go(Some(PPP), &[PPP, LTE]);
    x.p.converge(Some(&m("hello"))).await;
    x.p.converge(None).await;
    assert_eq!(x.lines(), [open("_WEBADMIN_PPPoE0", "other", 2054), open("_WEBADMIN_UsbLte0", "other", 2054)]);
    x.p.shut(&m("other")).await.unwrap();
    x.opened(2053).await;
}

// M4: обновление забрало право. Мутации: `barred` смотрит только на наличие; запуск модуля — не повод;
// сверка ведёт и такую заявку → строка на LTE, красный.
#[tokio::test]
async fn ports_module_without_right_is_forgotten() {
    let x = px().await;
    x.opened(2053).await;
    x.f.clear();
    let task = x.p.start(true);
    x.until(reads(2)).await;
    x.idle().await;
    let bare = crate::module::Installed { manifest: Arc::new(crate::grant::manifest(&[])), dir: PathBuf::new(), source: crate::module::Source::Disk, bare: false, shell_pages: false };
    let slot = Arc::new(crate::module::Slot::new(crate::module::Found::Ok(bare)));
    x.p.0.modules.x.reg.lock().slots.insert(m("hello"), slot);
    let left = with(open("USER", "x", 1), json!({"description": "моё"}));
    x.f.acl(|l, _| l.push(left.clone()));
    // Каталог не прочитан: не трогаем, но и нового не открываем.
    x.wan.send_if_modified(|w| {
        *w = wans(Some(PPP), &[PPP, LTE]);
        false
    });
    x.p.converge(None).await;
    assert_eq!(x.lines().len(), 2);
    x.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: m("hello"), state: ModuleState::Running }));
    x.until(|r| r.iter().any(|q| q.body.to_string().contains("\"no\":true"))).await;
    x.idle().await;
    task.abort();
    assert_eq!((x.lines(), x.saved()), (vec![left], Value::Null));
}

// Модуль удалили мимо отказа роутера. Мутации: сверка ведёт и его заявку → строка на LTE; `start` снимает и
// без каталога модулей; отказ роутера стирает заявку; панель оставляет `off` → красный.
#[tokio::test]
async fn ports_absent_module_is_forgotten() {
    let x = px().await;
    x.f.acl(|l, _| l.extend([ssh(), open("_WEBADMIN_PPPoE0", "gone", 2053), open("_WEBADMIN_PPPoE0", "gone", 2054)]));
    for n in [2053, 2054] {
        seed(&x, "gone", n).await;
    }
    x.go(Some(LTE), &[PPP, LTE]);
    // Каталог не прочитан: модуль может быть установлен.
    x.p.converge(None).await;
    let task = x.p.start(false);
    x.until(reads(1)).await;
    x.idle().await;
    task.abort();
    assert_eq!((x.posts(), x.lines().len(), x.w.store.get().ports.len()), (vec![], 3, 2));

    x.f.rule("access-list", Reply::Status("boom"));
    x.f.clear();
    let task = x.p.start(true);
    x.until(reads(2)).await;
    drop(x.p.0.st.lock().await);
    assert_eq!((x.lines().len(), x.w.store.get().ports.len()), (3, 2));
    assert!(warns().iter().any(|w| w.contains("gone") && w.contains("не закрыты") && w.contains("boom")));
    // Следующий повод доводит.
    x.f.clear_rules();
    x.go(Some(PPP), &[PPP]);
    x.until(|r| r.iter().filter(|q| q.method == "POST" && q.body.to_string().contains("\"no\":true")).count() >= 4).await;
    drop(x.p.0.st.lock().await);
    task.abort();
    assert_eq!((x.lines(), x.saved()), (vec![ssh()], Value::Null));
    only_lines(&x);

    seed(&x, "gone", 2053).await;
    x.f.acl(|l, _| l.push(open("USER", "gone", 2053)));
    x.p.close(tcp(2053)).await.unwrap();
    assert_eq!((x.lines(), x.saved()), (vec![ssh()], Value::Null));
}

// Снятие по метке, без заявки. Чужое, строка туннеля ядра и правленая человеком стоят; отказ по одной
// строке другую не держит, и заявка на неё остаётся. Мутации: по заявкам, а не по меткам; метка другого
// модуля; выход на первом отказе; заявка стирается и при отказе; правка человека снимается → красный.
#[tokio::test]
async fn ports_purge_by_label() {
    let x = px().await;
    let line = |acl: &str, module: &str, n: u16| open(acl, module, n);
    let tunnel = with(open("USER", "x", 81), json!({"description": "[awgm:t-abcdef]"}));
    let edited = with(line("USER", "hello", 82), json!({"source": "203.0.113.5", "source-mask": "255.255.255.255"}));
    let acl = with(line("USER", "hello", 83), json!({"description": "[awgm:hello/srv-1]"}));
    let deny = with(line("USER", "hello", 84), json!({"action": "deny", "description": "[awgm:hello/srv-1]"}));
    let all = [ssh(), tunnel.clone(), edited.clone(), acl, deny.clone(), line("USER", "hello", 2053), line("USER", "hello", 2054), line("OLD", "hello", 2055), line("USER", "other", 2056)];
    x.f.acl(|l, _| *l = all.to_vec());
    for (who, n) in [("hello", 2053), ("hello", 2054), ("other", 2056)] {
        seed(&x, who, n).await;
    }
    x.f.rule("\"destination-port\":\"2053\"", Reply::Status("boom"));
    let left = vec![Unremoved { id: Some("список USER, port-tcp-2053".into()), why: boom() }];
    assert_eq!(x.p.purge(Some(&m("hello"))).await, Err(left));
    assert_eq!(x.lines(), [ssh(), tunnel.clone(), edited.clone(), deny.clone(), line("USER", "hello", 2053), line("USER", "other", 2056)]);
    assert_eq!(x.w.store.get().ports.keys().map(ToString::to_string).collect::<Vec<_>>(), ["tcp/2053", "tcp/2056"]);
    let w: Vec<_> = warns().into_iter().filter(|w| w.contains("оставлена")).collect();
    assert!(w.len() == 2 && w[0].contains("tcp/82") && w[1].contains("USER"), "{w:?}");
    // Без имени — любого модуля.
    x.f.clear_rules();
    x.p.purge(None).await.unwrap();
    assert_eq!((x.lines(), x.saved()), (vec![ssh(), tunnel, edited, deny], Value::Null));
    only_lines(&x);
}

// Нет ответа: дальше не идём, нетронутые заявки целы. Мутации: продолжать; заявки непройденных строк
// стираются; чтение списка не вышло — `Ok` → красный.
#[tokio::test]
async fn ports_purge_stops_without_answer() {
    let x = px().await;
    for n in [2053, 2054] {
        x.opened(n).await;
    }
    x.f.clear();
    x.f.rule("access-list", Reply::Transport);
    let left = x.p.purge(None).await.unwrap_err();
    assert!(matches!(&left[..], [Unremoved { id: Some(_), why: GuestError::Timeout }]), "{left:?}");
    assert_eq!((x.posts().len(), x.w.store.get().ports.len()), (1, 2));
    x.f.clear_rules();
    x.f.get_rule("/rci/show/rc/access-list", Reply::Http { status: 500, detail: "0x1" });
    assert!(x.p.purge(None).await.is_err());
    assert_eq!(x.w.store.get().ports.len(), 2);
}

// Удаление во время сверки. Мутация: `purge` без очереди → сверка вернула заявку, красный.
#[tokio::test]
async fn ports_purge_waits_for_converge() {
    let x = px().await;
    x.w.store.update(|d| { d.ports.insert(tcp(2053), PortClaim { module: m("hello"), on: on(&[]), closed: BTreeSet::new(), off: false }); Ok::<(), ()>(()) }).await.unwrap();
    x.f.rule("access-list", Reply::Delay(std::time::Duration::from_millis(50), Box::new(Reply::Ok)));
    let p = x.p.clone();
    let task = tokio::spawn(async move { p.converge(None).await });
    x.until(|r| r.iter().any(|q| q.method == "POST" && q.body.get("access-list").is_some())).await;
    x.p.purge(Some(&m("hello"))).await.unwrap();
    task.await.unwrap();
    assert_eq!((x.lines(), x.saved()), (vec![], Value::Null));
}

// Панель узнаёт о заявке, появившейся и снятой без смены состояния. Мутация: без публикации в `write` →
// красный.
#[tokio::test]
async fn ports_claims_invalidate_panel() {
    let mut x = px().await;
    x.go(None, &[]);
    let told = |x: &mut P| std::iter::from_fn(|| x.tap.try_recv().ok()).filter(|e| **e == Event::Invalidated { resource: Resource::Ports.into(), reason: "changed".into() }).count();
    assert_eq!(x.put("hello", 2053).await.unwrap().0, PortState::NotApplied);
    assert_eq!(told(&mut x), 1);
    x.put("hello", 2053).await.unwrap();
    assert_eq!(told(&mut x), 0);
    x.delete("hello", 2053).await.unwrap();
    assert_eq!(told(&mut x), 1);
}

// Обрыв соединения посреди `PUT`. Мутация: `claim` без своей задачи → строки нет, красный.
#[tokio::test]
async fn ports_put_survives_dropped_request() {
    let x = px().await;
    x.f.rule("access-list", Reply::Delay(std::time::Duration::from_millis(50), Box::new(Reply::Ok)));
    let (p, f) = (x.p.clone(), x.f.clone());
    tokio::select! {
        _ = async { p.claim(&granted(), &m("hello"), tcp(2053)).await } => panic!("ответ раньше обрыва"),
        () = f.wait_reqs(|r| r.iter().any(|q| q.method == "POST" && q.body.get("access-list").is_some())) => {}
    }
    drop(x.p.0.st.lock().await);
    assert_eq!(x.saved(), json!({"tcp/2053": {"module": "hello", "on": [PPP]}}));
}

// Старт ядра: заявка из `core.json` доведена без `PUT`, заявка модуля, которого нет, снята. Мутации: задача не
// запущена; WAN супервизора не передан → срок; `start(false)` → строка `gone` осталась — красный.
#[tokio::test]
async fn ports_applied_at_core_start() {
    use crate::ndms::hooks::SpoolLock;
    let f = FakeNdms::start(KN1810).await;
    f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
    let d = TmpDir::new("ports-serve");
    let root = d.join("root");
    std::fs::create_dir_all(root.join("sys/class/net/ppp0")).unwrap();
    empty(&d.join("proc"));
    std::fs::write(d.join("core.json"), json!({"schema": 1, "ports": {"tcp/2053": {"module": "hello"}, "tcp/2054": {"module": "gone"}}}).to_string()).unwrap();
    let cfg = crate::ndms_config(&root, Some(f.addr()), None, Arc::new(SpoolLock::take(d.join("spool")).unwrap()));
    f.acl(|l, _| l.push(open("_WEBADMIN_PPPoE0", "gone", 2054)));
    let l = crate::listen::First::any();
    let hello = crate::module::Found::Broken(crate::module::Broken { name: m("hello"), version: None, reason: "r".into() });
    let env = crate::TunnelEnv { modules: crate::module::Registry::new(vec![hello]).unwrap(), ..crate::test_env(&d) };
    let core = tokio::spawn(crate::serve_with(l, cfg, env, std::future::pending()));
    let bind = json!({"parse": "interface PPPoE0 ip access-group _WEBADMIN_PPPoE0 in"});
    awgm_devkit::within("порт не открыт", f.wait_post(&bind)).await;
    assert_eq!(f.acl(|l, _| l.clone()), [open("_WEBADMIN_PPPoE0", "hello", 2053)]);
    // Обычная остановка ждала бы 10 с конца сохранения: шины ndm у фейка нет.
    core.abort();
}
