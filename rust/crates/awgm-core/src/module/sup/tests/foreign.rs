//! Тесты сторонних и устаревших модулей и сброса настроек.

use super::*;

// Q11: у стороннего своя версия, сверяется номер контракта. Мутация: сверять версию → `x-foo` не запущен, красный.
#[tokio::test]
async fn third_party_own_version_runs_q11() {
    let third = |i: Installed, contract| {
        edit(i, |m| (m.version, m.contract, m.author) = ("0.4.1".into(), Some(contract), Some("a".into())))
    };
    let mut x = mx(|d| vec![third(module(d, "x-foo", UP_SLEEP), CONTRACT), third(module(d, "x-new", "exit 0"), CONTRACT + 1)]).await;
    x.expect("x-foo", Starting).await;
    assert!(alive(x.up("x-foo").await));
    let foo: ModuleName = "x-foo".parse().unwrap();
    assert_eq!(x.m.ready(&foo, CONTRACT + 1).await, Err(ReadyError::VersionMismatch));
    assert_eq!(x.m.state("x-foo"), Some(Starting));
    assert_eq!(x.m.ready(&foo, CONTRACT).await, Ok(()));
    x.expect("x-foo", Running).await;
    assert_eq!(x.info("x-foo").reason, None);
    x.expect("x-new", Outdated).await;
    assert_eq!((x.count("x-foo"), x.count("x-new")), (1, 0));
    assert_eq!((x.reason("x-new").as_str(), x.code("x-new")), ("нужна версия компонента для контракта 1", (ReasonCode::WrongContract, json!({ "contract": 1 }))));
    x.fin().await;
}

// Q11: манифест чужого контракта целиком не разобрать — модуль `outdated`, а не `failed`; файлы
// целы, запуска нет ни сам по себе, ни хуком. Мутации: состояние `Failed`; строка `E` в журнал;
// отказ хука «файлы повреждены» → красный.
#[tokio::test]
async fn third_party_foreign_contract_outdated() {
    let x = mx(|_| Vec::new()).await;
    let home = x.d.join("x-foo");
    let ver = module(&home, "vv", "exit 0").dir;
    let m = json!({"name": "x-foo", "contract": CONTRACT + 1, "version": "2.0", "bin": "run.sh", "colour": "red"}).to_string();
    std::fs::write(ver.join("manifest.json"), &m).unwrap();
    std::os::unix::fs::symlink("vv", home.join("current")).unwrap();
    let look = || crate::module::disk::inspect(&home, "x-foo".parse().unwrap(), std::fs::read_link(home.join("current")));
    crate::log::take_lines();
    x.m.adopt(look()).unwrap();
    x.m.sync().await;
    let why = "нужна версия компонента для контракта 1";
    let i = x.info("x-foo");
    assert_eq!((i.state, i.reason, i.version.as_deref(), i.startable), (Outdated, crate::module::reason::outdated_reason(&"x-foo".parse().unwrap(), &Misfit::Contract), Some("2.0"), false));
    assert!(i.manifest.is_none());
    assert_eq!(crate::log::take_lines(), Vec::<String>::new());
    for r in [x.m.start("x-foo").await, x.m.stop("x-foo").await, x.m.reset("x-foo").await] {
        assert_eq!(r, Err(ActionError::Conflict(Outdated)));
    }
    let c = x.m.claim("x-foo").await.unwrap();
    assert_eq!(c.hook(None).await, Ok(()));
    assert_eq!(crate::log::take_lines(), [format!("W модуль x-foo: хук удаления пропущен: {why}")]);
    drop(c);
    assert_eq!(x.m.state("x-foo"), Some(Outdated));
    assert!(!ver.join("count").exists());
    assert_eq!(std::fs::read_to_string(home.join("current/manifest.json")).unwrap(), m);
    x.fin().await;
}

// Манифест чужого контракта, прочитанный целиком: модуль не запускается, а хук удаления — да.
// Мутация: не запускать хук у негодного → красный.
#[tokio::test]
async fn third_party_foreign_contract_hook_runs() {
    let mut x = mx(|d| {
        let i = module(d, "x-foo", &with_hook("exit 0", r#"echo "$1" > "$AWGM_MODULE_DIR/hooked""#));
        vec![edit(i, |m| (m.version, m.contract, m.author) = ("0.4.1".into(), Some(CONTRACT + 1), Some("a".into())))]
    })
    .await;
    x.expect("x-foo", Outdated).await;
    assert_eq!(x.count("x-foo"), 0);
    let c = x.m.claim("x-foo").await.unwrap();
    assert_eq!(c.hook(None).await, Ok(()));
    assert_eq!(std::fs::read_to_string(x.d.join("x-foo/hooked")).unwrap(), "uninstall\n");
    assert_eq!((x.count("x-foo"), x.m.state("x-foo")), (1, Some(Outdated)));
    drop(c);
    x.fin().await;
}

// Записи реестра на старте ядра. Мутация: `spawn` отдаёт чужой контракт повреждённым → `failed`,
// красный.
#[tokio::test]
async fn third_party_foreign_contract_at_boot() {
    let x = mx(|_| Vec::new()).await;
    let f = Foreign { name: "x-foo".parse().unwrap(), version: None, why: Misfit::Contract };
    let reg = Registry::new(vec![Found::Foreign(f)]).unwrap();
    let m = crate::module::spawn(reg, paths(&x.d), x.w.bus.clone(), None, Boot::Run);
    m.sync().await;
    let i = m.list().remove(0);
    assert_eq!((i.state, i.version), (Outdated, None));
    m.shutdown().await;
    x.fin().await;
}

// Модуль каталога — по тому же правилу, что сторонний, своя версия ни при чём. Мутации: сверять версию; не смотреть
// `requires.core`; причина компоненту беты 6 → красный.
#[tokio::test]
async fn catalog_module_by_contract_and_core() {
    let of = |d: &Path, n: &str, f: fn(&mut Manifest)| edit(module(d, n, WAIT_CMD), f);
    let mut x = mx(|d| {
        let aa = of(d, "aa", |m| m.version = "0.0.1".into());
        vec![aa, of(d, "bb", |m| m.contract = None), of(d, "cc", |m| m.requires.core = Some("99.0".into()))]
    })
    .await;
    x.expect("aa", Starting).await;
    x.expect("bb", Outdated).await;
    x.expect("cc", Outdated).await;
    assert_eq!((x.count("bb"), x.info("bb").reason, x.count("cc")), (0, None, 0));
    assert_eq!((x.reason("cc").as_str(), x.code("cc")), ("нужен AWG Manager не старее 99.0", (ReasonCode::NeedsCore, json!({ "core": "99.0" }))));
    x.fin().await;
}

// Файлы прежнего ядра сняты и без запуска. Мутации: без сверки контракта → запуск; без `tidy`,
// когда держателя замка нет, → каталог ядра не пуст — красный.
#[tokio::test]
async fn module_outdated_never_started() {
    let mut x = mx(|d| {
        std::fs::create_dir_all(d.join("run/mod-hello")).unwrap();
        std::fs::write(d.join("run/mod-hello/conf"), "secret").unwrap();
        std::fs::write(d.join("run/mod-hello.lock"), "").unwrap();
        vec![edit(module(d, "hello", "exit 0"), |m| m.contract = None)]
    })
    .await;
    x.expect("hello", Outdated).await;
    assert_eq!(std::fs::read_dir(x.d.join("run")).unwrap().count(), 0);
    assert_eq!(x.m.stop("hello").await, Err(ActionError::Conflict(Outdated)));
    assert_eq!(x.count("hello"), 0);
    assert_eq!(x.m.start("hello").await, Err(ActionError::Conflict(Outdated)));
    assert_eq!(x.m.reset("hello").await, Ok(()));
    assert_eq!(x.count("hello"), 0);
    x.fin().await;
}

// В11. Мутация: разрешить сброс в `Running` → файл удалён, красный.
#[tokio::test]
async fn module_reset_deletes_only_own_file_when_stopped() {
    let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
    x.expect("hello", Starting).await;
    x.say("hello", "1").await;
    x.expect("hello", Failed).await;
    let data = x.d.join("data");
    let own = data.join("hello.json");
    for f in ["hello.json", "other.json", "amneziawg.ko"] {
        std::fs::write(data.join(f), "x").unwrap();
    }
    x.m.reset("hello").await.unwrap();
    assert!(!own.exists() && data.join("other.json").exists() && data.join("amneziawg.ko").exists());
    assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Failed), 1));
    x.m.reset("hello").await.unwrap();
    // В `Waiting` — тоже.
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    x.blocked("hello", DepKind::Iface, "Wireguard9").await;
    x.say("hello", "69").await;
    x.expect("hello", Waiting).await;
    std::fs::write(&own, "x").unwrap();
    x.m.reset("hello").await.unwrap();
    assert!(!own.exists());
    assert_eq!(x.m.state("hello"), Some(Waiting));
    // В `Running` — нет.
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    x.ready("hello").await;
    std::fs::write(&own, "x").unwrap();
    assert_eq!(x.m.reset("hello").await, Err(ActionError::Conflict(Running)));
    assert!(own.exists());
    x.fin().await;
}

// Сброс возвращает туннели, принятые этим модулем; с отказом — называет его, повтор доделывает. Мутации: не
// возвращает; возвращает и чужие; возвращает у работающего; возвращает при неудалённом файле; отказ записи проглочен → красный.
#[tokio::test]
async fn module_reset_returns_adopted_tunnels() {
    let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
    let seed = |d: &mut CoreData| {
        for (who, id) in [("hello", "t-aaaaaa"), ("other", "t-bbbbbb")] {
            record::create(d, id.parse().unwrap(), record::sample(id), None, 1)?;
            record::adopt(d, &id.parse().unwrap(), &who.parse().unwrap())?;
        }
        Ok::<(), record::RecordError>(())
    };
    x.w.store.update(seed).await.unwrap();
    let store = x.w.store.clone();
    let held = || store.get().tunnels.iter().filter(|(_, t)| t.adopted_by().is_some()).map(|(id, _)| id.to_string()).collect::<Vec<_>>();
    x.expect("hello", Starting).await;
    x.ready("hello").await;
    x.expect("hello", Running).await;
    assert_eq!(x.m.reset("hello").await, Err(ActionError::Conflict(Running)));
    assert_eq!(held(), ["t-aaaaaa", "t-bbbbbb"]);
    x.m.stop("hello").await.unwrap();
    // Файл не удалить: на его месте каталог.
    let own = x.d.join("data/hello.json");
    std::fs::create_dir_all(&own).unwrap();
    assert!(matches!(x.m.reset("hello").await, Err(ActionError::Io(_))));
    assert_eq!(held(), ["t-aaaaaa", "t-bbbbbb"]);
    std::fs::remove_dir(&own).unwrap();
    std::fs::write(&own, "x").unwrap();
    // Записать `core.json` некуда.
    let part = x.d.join("core.json.part");
    std::fs::create_dir(&part).unwrap();
    let r = x.m.reset("hello").await;
    std::fs::remove_dir(&part).unwrap();
    assert!(matches!(&r, Err(ActionError::Io(m)) if m.starts_with("core.json не записан")), "{r:?}");
    assert_eq!(held(), ["t-aaaaaa", "t-bbbbbb"]);
    x.m.reset("hello").await.unwrap();
    assert_eq!(held(), ["t-bbbbbb"]);
    x.fin().await;
}
