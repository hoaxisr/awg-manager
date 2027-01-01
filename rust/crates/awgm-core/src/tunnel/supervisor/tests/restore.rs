//! Восстановление туннелей и настроек из копии (backup B13): порядок, события задачам, отказы.

use super::*;
use awgm_proto::backup::Named;
use crate::data::CoreBackup;

const C: &str = "t-cccccc";
const KERNEL: Backend = Backend::Kernel;

fn ids(v: &[&str]) -> BTreeSet<TunnelId> {
    v.iter().map(|i| id(i)).collect()
}

fn names_of(v: &[Named]) -> Vec<String> {
    v.iter().map(|n| n.id.to_string()).collect()
}

/// Копия нынешнего с правкой её JSON: поля записи закрыты.
fn backup(x: &Sx, f: impl FnOnce(&mut Value)) -> CoreBackup {
    let mut v = serde_json::to_value(x.w.store.get().backup()).unwrap();
    f(&mut v);
    serde_json::from_value(v).unwrap()
}

impl Sx {
    async fn restore(&self, w: &CoreBackup, deletes: &[&str]) -> Result<(), RestoreError> {
        let r = self.t().restore(w.clone(), ids(deletes)).await;
        self.sync().await;
        r
    }

    fn holds(&self, i: &str, w: &CoreBackup) -> bool {
        self.rec_of(i).unwrap().backup() == w.tunnels[&id(i)]
    }

    fn removals(&self) -> Vec<Value> {
        self.posts().into_iter().filter(|p| p["interface"].as_object().is_some_and(|o| o.values().any(|v| v["no"] == true))).collect()
    }
}

/// Два работающих туннеля: `A` — nativewg, `B` — kernel.
async fn running() -> Sx {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.add(B, KERNEL, 3, "running", Some("amneziawg"), |_| {}).await;
    x.go();
    x.sync().await;
    x.reset();
    x
}

// Мутации: не слать `Edited` → роутер прежний, красный; настройки — не той же записью → версий две, красный.
#[tokio::test(start_paused = true)]
async fn restore_edits_and_settings_in_one_write() {
    let x = running().await;
    let link = x.rec_of(A).unwrap().link().cloned();
    let w = backup(&x, |v| {
        v["tunnels"][A]["name"] = json!("новое");
        v["tunnels"][A]["interface"]["mtu"] = json!(1380);
        v["settings"] = json!({"auth": {"sessionTtlHours": 48}, "checks": {"url": "http://b/"}});
        // Чужой интерфейс: привязка к несуществующему WAN принимается (B15).
        v["tunnels"][B]["wan"] = json!({"iface": "НетТакого0"});
    });
    let plan = x.t().restore_plan(&w).unwrap();
    assert!(plan.deletes.is_empty());
    assert_eq!(names_of(&plan.restarts), [A, B]);
    assert_eq!((x.posts(), x.w.store.get().settings.auth.session_ttl_hours), (vec![], 24));

    let mut seen = x.w.store.subscribe();
    seen.mark_unchanged();
    x.t().restore(w.clone(), BTreeSet::new()).await.unwrap();
    let first = seen.borrow_and_update().clone();
    assert!(first.backup() == w, "туннели и настройки — одной записью");
    x.sync().await;
    assert_eq!(x.rec_of(A).unwrap().link().cloned(), link);
    let posts = json!(x.posts()).to_string();
    assert!(posts.contains("1380") && posts.contains("новое"), "{posts}");
    assert_eq!(x.removals(), Vec::<Value>::new());
}

// Мутация: включённый включается заново → растёт `intentRev`, красный.
#[tokio::test(start_paused = true)]
async fn restore_of_same_changes_nothing() {
    let x = running().await;
    let (w, before) = (backup(&x, |_| {}), x.w.store.get());
    assert_eq!(x.restore(&w, &[]).await, Ok(()));
    assert_eq!(*x.w.store.get(), *before);
    assert_eq!((x.posts(), x.lines()), (vec![], Vec::<String>::new()));
}

// Мутации: созданному нет задачи или `Enable` → не запущен, красный; `toggled` без события → красный.
#[tokio::test(start_paused = true)]
async fn restore_creates_starts_and_stops() {
    let x = running().await;
    let w = backup(&x, |v| {
        let mut t = v["tunnels"][B].clone();
        (t["createdBy"], t["createdAt"], t["wan"]) = (json!("freevpn"), json!(7), json!({"tunnel": B}));
        v["tunnels"][C] = t;
        v["tunnels"][A]["enabled"] = json!(false);
    });
    assert_eq!(x.restore(&w, &[]).await, Ok(()));
    assert!(x.holds(C, &w) && x.holds(A, &w));
    assert!(x.t().x.tasks.lock().unwrap().as_ref().unwrap().contains_key(&id(C)));
    assert!(!matches!(x.state(C).await, State::Stopped), "{:?}", x.state(C).await);
    assert!(x.posts().contains(&json!({"interface": {"Wireguard2": {"up": false}}})), "{:?}", x.posts());
}

// Мутации: настройки пишутся до удалений; не удалять того же ID с другим бэкендом → красный.
#[tokio::test(start_paused = true)]
async fn restore_deletes_first() {
    let x = running().await;
    let w = backup(&x, |v| {
        v["tunnels"].as_object_mut().unwrap().remove(A);
        (v["tunnels"][B]["backend"], v["tunnels"][B]["enabled"]) = (json!("nativewg"), json!(false));
        v["settings"]["auth"]["sessionTtlHours"] = json!(48);
    });
    assert_eq!(names_of(&x.t().restore_plan(&w).unwrap().deletes), [A, B]);
    // Человек согласился не с тем. Мутация: список не сверяется → красный.
    let before = x.w.store.get();
    assert_eq!(x.restore(&w, &[A]).await, Err(RestoreError::Changed(x.t().restore_plan(&w).unwrap().deletes)));
    assert_eq!((x.posts(), *x.w.store.get() == *before), (vec![], true));

    let mut seen = x.w.store.subscribe();
    let old = tokio::spawn(async move {
        // Настройки ложатся, когда лишних уже нет.
        while seen.borrow_and_update().settings.auth.session_ttl_hours != 48 {
            seen.changed().await.unwrap();
        }
        let d = seen.borrow().clone();
        (d.tunnels.get(&id(A)).is_none(), d.tunnels.get(&id(B)).map(Tunnel::backend))
    });
    assert_eq!(x.restore(&w, &[A, B]).await, Ok(()));
    assert_eq!(old.await.unwrap(), (true, Some(Backend::NativeWg)));
    assert_eq!(x.removals().len(), 2, "{:?}", x.posts());
    assert!(x.holds(B, &w) && x.rec_of(A).is_none());
}

// Туннель завели, пока роутер удалял лишний: на него человек не соглашался. Мутации: список в мутаторе не сверяется →
// туннель остался, а ответ — «восстановлено»; отказ пишет настройки → красный.
#[tokio::test(start_paused = true)]
async fn restore_refuses_a_tunnel_made_meanwhile() {
    let x = running().await;
    let w = backup(&x, |v| {
        v["tunnels"].as_object_mut().unwrap().remove(A);
        v["settings"]["auth"]["sessionTtlHours"] = json!(48);
    });
    let (t, want) = (x.t().clone(), w.clone());
    let going = tokio::spawn(async move { t.restore(want, ids(&[A])).await });
    x.f.wait_reqs(|r| r.iter().any(|q| q.body.to_string().contains("\"no\":true"))).await;
    let new = x.t().create(record::sample("новый")).await.unwrap();
    let want = vec![Named { id: new.clone(), name: "новый".into() }];
    assert_eq!(going.await.unwrap(), Err(RestoreError::Changed(want)));
    assert_eq!((x.rec_of(A).is_none(), x.w.store.get().settings.auth.session_ttl_hours), (true, 24));
    // С новым списком — до конца.
    assert_eq!(x.restore(&w, &[&new.to_string()]).await, Ok(()));
    assert!(x.w.store.get().backup() == w);
}

// Отказ роутера удалить: дальше ничего. Мутация: отказ удаления не останавливает → красный.
#[tokio::test(start_paused = true)]
async fn restore_stops_on_refused_delete() {
    let x = running().await;
    let w = backup(&x, |v| {
        v["tunnels"].as_object_mut().unwrap().remove(A);
        v["tunnels"][B]["name"] = json!("другое");
        v["settings"]["auth"]["sessionTtlHours"] = json!(48);
    });
    x.f.rule("\"no\":true", Reply::Status("interface is busy"));
    let before = x.w.store.get();
    let Err(RestoreError::Failed(e)) = x.restore(&w, &[A]).await else { panic!("не отказ роутера") };
    assert!(e.starts_with("туннель «tun» не удалён: ") && e.contains("interface is busy"), "{e}");
    let now = x.w.store.get();
    assert_eq!((now.settings == before.settings, x.rec_of(B).unwrap().name()), (true, "tun"));
}

// Проверка до первого удаления. Мутация: `merge` на копии не зовётся → `A` удалён, красный.
#[tokio::test(start_paused = true)]
async fn restore_refused_before_any_change() {
    let x = running().await;
    for (f, want) in [
        ((|v| v["tunnels"][B]["interface"]["mtu"] = json!(9000)) as fn(&mut Value), "«tun»: mtu"),
        (|v| v["tunnels"][B]["wan"] = json!({"tunnel": A}), "родительского туннеля"),
        (|v| v["settings"]["checks"]["url"] = json!("https://b/"), "settings.checks.url"),
    ] {
        let w = backup(&x, |v| {
            v["tunnels"].as_object_mut().unwrap().remove(A);
            f(v);
        });
        let e = x.t().restore_plan(&w).unwrap_err();
        assert!(e.to_string().contains(want), "{want}: {e}");
        assert_eq!(x.restore(&w, &[A]).await, Err(RestoreError::Invalid(e)));
        assert_eq!((x.posts(), x.rec_of(A).is_some()), (vec![], true));
    }
}

// Проверка туннелей модулей. Мутации: завести запись по копии; негодную принять; проверить её после удаления туннелей →
// красный.
#[tokio::test(start_paused = true)]
async fn restore_brings_checks_to_existing_guests_only() {
    let x = running().await;
    let put = x.w.store.update(|d| {
        d.guest_tunnels.insert("x-foo:de-1".parse()?, serde_json::from_value(json!({"name": "Берлин", "kind": "WDTT"})).unwrap());
        Ok::<_, String>(())
    });
    put.await.unwrap();
    let with = |interval: u32, id: &str| {
        backup(&x, |v| {
            v["guestChecks"][id] = serde_json::to_value(CheckSettings { interval_sec: interval, ..CheckSettings::default() }).unwrap();
            v["tunnels"].as_object_mut().unwrap().remove(B);
        })
    };
    let before = x.w.store.get();
    for id in ["x-foo:de-1", "x-foo:nl"] {
        let want = format!("неверное значение: туннель {id}: неверное значение: check.intervalSec 10…3600");
        assert_eq!(x.t().restore_plan(&with(5, id)).err().unwrap().to_string(), want);
        assert_eq!(x.restore(&with(5, id), &[B]).await.unwrap_err().to_string(), want);
    }
    assert_eq!(x.w.store.get(), before);

    let mut w = with(90, "x-foo:de-1");
    w.guest_checks.insert("x-foo:nl".parse().unwrap(), CheckSettings::default());
    x.restore(&w, &[B]).await.unwrap();
    let mut want = before.guest_tunnels.clone();
    want.get_mut(&"x-foo:de-1".parse().unwrap()).unwrap().check.interval_sec = 90;
    assert_eq!(x.w.store.get().guest_tunnels, want);
}
