//! Принятые записи Wireguard (`ndms/adopt.rs`).

use super::*;
use crate::ndms::adopt::{Adopted, Records, owner};
use crate::testutil::{WgRow, wireguard_rows};
use awgm_proto::ndms::{AclSet, BUILTIN_SERVER};

const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAE=";
const OTHER: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAI=";

const SERVER: WgRow = ("Wireguard1", "дача", KEY, "");
const BUILTIN: WgRow = ("Wireguard0", BUILTIN_SERVER, KEY, "");

/// Канал на роутере с записями `rows`; устройство ядра есть у каждой.
async fn chan_rows(rows: &[WgRow]) -> Chan {
    let f = FakeNdms::start(KN1810).await;
    f.get_rule("/rci/show/rc/ip/", Reply::Raw("{}"));
    let names = wireguard_rows(&f, rows);
    let c = chan_on(f).await;
    for name in names {
        std::fs::create_dir(c._d.join("sysfs").join(name)).unwrap();
    }
    c
}

impl Chan {
    async fn adopt(&self, id: &str, own: &str) -> Result<String, GuestError> {
        self.r.ndms.adopt_guest(&granted(), &hello(), id, &own_id(own)).await
    }

    fn adopted(&self) -> Vec<(String, String)> {
        self.r.ndms.store.get().adopted.iter().map(|(id, a)| (id.clone(), format!("{}/{}", a.module, a.own_id))).collect()
    }

    /// Каждая ручка модуля над `id`: что ответила.
    async fn every(&self, id: &str) -> Vec<(&'static str, Option<GuestError>)> {
        let (n, h) = (&self.r.ndms, hello());
        let none = AclSet { permit: vec![], permit_out: vec![] };
        vec![
            ("write", gw(self, &[json!({"interface": {id: {"up": true}}})], &[]).await.err()),
            ("read", n.read_guest(&granted(), &h, &format!("show/rc/interface/{id}")).await.err()),
            ("egress", n.egress(&granted(), &h, id).await.err()),
            ("acl", n.set_acl(&granted(), &h, id, &none).await.err()),
            ("description", n.describe_guest(&granted(), &h, id, "новое").await.err()),
            ("remove", n.remove_guest(&granted(), &h, id).await.err()),
        ]
    }
}

fn one(id: &str) -> Vec<(String, String)> {
    vec![(id.to_owned(), "hello/s-1".to_owned())]
}

// R150 п.1. Мутации: при принятии пишется описание или заказывается сохранение → POST; повтор — отказ; в запись не
// идёт ключ → ручки отказывают: красный.
#[tokio::test(start_paused = true)]
async fn adopt_writes_nothing_to_the_router() {
    let c = chan_rows(&[SERVER]).await;
    for _ in 0..2 {
        assert_eq!(c.adopt("Wireguard1", "s-1").await.as_deref(), Ok("nwg1"));
    }
    assert_eq!(c.adopted(), one("Wireguard1"));
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(c.f.posts().into_iter().filter(|p| !p.to_string().contains("system-name")).collect::<Vec<_>>(), Vec::<Value>::new());
    for (what, refused) in c.every("Wireguard1").await {
        assert_eq!(refused, None, "{what}");
    }
}

// R150 п.3: под тем же номером другой ключ или ключа нет — прав нет ни у одной ручки, и по карте, где ключ ещё
// прежний. Мутации: ключ не сверяется; принятый разрешается по карте без свежего списка → красный.
#[tokio::test(start_paused = true)]
async fn adopt_ends_with_the_key() {
    for key in [OTHER, ""] {
        let c = chan_rows(&[SERVER]).await;
        c.adopt("Wireguard1", "s-1").await.unwrap();
        c.f.set_iface("Wireguard1", json!({"wireguard": {"public-key": key}}));
        for (i, want) in c.every("Wireguard1").await.into_iter().enumerate() {
            assert_eq!(want.1, Some(GuestError::NotOwned), "{i} {}: {key:?}", want.0);
        }
        // По карте с прежним ключом — первой же командой.
        let c = chan_rows(&[SERVER]).await;
        c.adopt("Wireguard1", "s-1").await.unwrap();
        c.f.set_iface("Wireguard1", json!({"wireguard": {"public-key": key}}));
        assert_eq!(gw(&c, &[json!({"interface": {"Wireguard1": {"down": true}}})], &[]).await, Err(GuestError::NotOwned));
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
    }
}

// Пустой ключ не совпадает и с пустым, а метка сильнее принятия. Мутации: сравнение без проверки на пустоту;
// принятый раньше метки → красный.
#[test]
fn adopt_owner_needs_a_key_and_yields_to_a_label() {
    let record = |key: &str| Records::from([("Wireguard1".to_owned(), Adopted { module: hello(), own_id: own_id("s-1"), public_key: key.to_owned() })]);
    let iface = |description: &str, key: &str| {
        let mut i = Iface::created("Wireguard1", "Wireguard", "nwg1");
        (i.description, i.public_key) = (description.to_owned(), key.to_owned());
        i
    };
    let whose = |r: &Records, i: &Iface| owner(r, i).map(|(m, o)| format!("{m}/{o}"));
    assert_eq!(whose(&record(KEY), &iface("", KEY)).as_deref(), Some("hello/s-1"));
    assert_eq!(whose(&record(""), &iface("", "")), None);
    assert_eq!(whose(&Records::new(), &iface("", KEY)), None);
    assert_eq!(whose(&record(KEY), &iface("x [awgm:aa/b]", KEY)).as_deref(), Some("aa/b"));
}

// Мутации: без проверки на клиента, на метку, на ключ; занятый `ownId` — успех → красный.
#[tokio::test(start_paused = true)]
async fn adopt_refuses_what_is_not_a_free_server() {
    let rows = [
        SERVER,
        ("Wireguard2", "x [awgm:other/a]", KEY, ""),
        ("Wireguard3", "t [awgm:t-abcdef]", KEY, ""),
        ("Wireguard4", "VPN", KEY, "192.0.2.1"),
        ("Wireguard5", "без ключа", "", ""),
        ("Wireguard6", "ещё", KEY, ""),
        ("Wireguard7", "x [awgm:hello/s-7]", KEY, ""),
    ];
    let c = chan_rows(&rows).await;
    for (id, want) in [("Wireguard2", "уже под управлением"), ("Wireguard3", "уже под управлением"), ("Wireguard4", "подключение к серверу"), ("Wireguard5", "нет открытого ключа"), ("Wireguard7", "уже под управлением"), ("Bridge0", "не WireGuard")] {
        match c.adopt(id, "s-1").await {
            Err(GuestError::Taken(why)) => assert!(why.contains(want), "{id}: {why}"),
            r => panic!("{id}: {r:?}"),
        }
    }
    assert!(matches!(c.adopt("Wireguard9", "s-1").await, Err(GuestError::Unknown(_))));
    assert_eq!(c.adopt("Wireguard6", "s-7").await, Err(GuestError::Exists("Wireguard7".into())));
    c.adopt("Wireguard1", "s-1").await.unwrap();
    assert_eq!(c.adopt("Wireguard6", "s-1").await, Err(GuestError::Exists("Wireguard1".into())));
    assert_eq!((c.adopted(), cmds(&c.f)), (one("Wireguard1"), vec![]));
}

// R150 п.6: у встроенного описание не меняется; у прочих принятых — меняется, но метка не появляется, и встроенным
// запись не становится. Мутации: встроенный пишется; принятому дописывается метка; «Wireguard VPN Server» принят как
// новое имя → красный.
#[tokio::test(start_paused = true)]
async fn adopt_keeps_the_builtin_description() {
    let c = chan_rows(&[BUILTIN, SERVER]).await;
    c.adopt("Wireguard0", "s-0").await.unwrap();
    c.adopt("Wireguard1", "s-1").await.unwrap();
    let describe = async |id: &str, text: &str| c.r.ndms.describe_guest(&granted(), &hello(), id, text).await;
    for text in ["Дом", "", BUILTIN_SERVER] {
        assert!(matches!(describe("Wireguard0", text).await, Err(GuestError::Taken(_))), "{text}");
    }
    assert!(matches!(describe("Wireguard1", BUILTIN_SERVER).await, Err(GuestError::Invalid(_))));
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    describe("Wireguard1", "Дом").await.unwrap();
    assert_eq!(cmds(&c.f), [forms::describe("Wireguard1", "Дом")]);
}

// Вернуть — только своё; роутер не тронут. Мутации: забывается чужое; забытое ещё своё → красный.
#[tokio::test(start_paused = true)]
async fn adopt_forget_only_own() {
    let c = chan_rows(&[SERVER]).await;
    c.adopt("Wireguard1", "s-1").await.unwrap();
    let forget = async |m: &str, id: &str| c.r.ndms.forget_guest(&granted(), &m.parse().unwrap(), id).await;
    assert_eq!(forget("other", "Wireguard1").await, Err(GuestError::NotOwned));
    assert_eq!((forget("hello", "Wireguard9").await, c.adopted()), (Ok(()), one("Wireguard1")));
    // Ключ сменился: забыть всё равно можно.
    c.f.set_iface("Wireguard1", json!({"wireguard": {"public-key": OTHER}}));
    assert_eq!((forget("hello", "Wireguard1").await, c.adopted()), (Ok(()), vec![]));
    c.f.set_iface("Wireguard1", json!({"wireguard": {"public-key": KEY}}));
    assert_eq!(gw(&c, &[json!({"interface": {"Wireguard1": {"down": true}}})], &[]).await, Err(GuestError::NotOwned));
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
}

// R150 п.10: удаление модуля и `cleanup` снимают помеченные, а принятые только забывают — свои или все. Мутации:
// `owner` вместо метки → принятый снят; не забыты; забыты и чужие → красный.
#[tokio::test(start_paused = true)]
async fn adopt_survives_module_removal() {
    for (module, left) in [(Some("hello"), vec![("Wireguard4".to_owned(), "other/s-4".to_owned())]), (None, vec![])] {
        let c = chan_rows(&[SERVER, ("Wireguard2", "x [awgm:hello/s-2]", KEY, ""), ("Wireguard4", "чужой", KEY, "")]).await;
        c.adopt("Wireguard1", "s-1").await.unwrap();
        c.r.ndms.adopt_guest(&granted(), &"other".parse().unwrap(), "Wireguard4", &own_id("s-4")).await.unwrap();
        let module = module.map(|m| m.parse().unwrap());
        assert_eq!(c.r.ndms.remove_labeled(module.as_ref()).await, Ok(vec!["Wireguard2".to_owned()]));
        assert_eq!((c.adopted(), cmds(&c.f)), (left, vec![forms::remove("Wireguard2")]));
        // Помеченных больше нет: забываются и тогда.
        c.adopt("Wireguard1", "s-1").await.unwrap();
        assert_eq!(c.r.ndms.remove_labeled(module.as_ref()).await, Ok(vec![]));
        assert!(!c.adopted().iter().any(|(id, _)| id == "Wireguard1"));
    }
}

// Удаление принятого пользователем — обычное, и память о нём уходит; снятого в Keenetic — тоже, а новый интерфейс
// под тем же `ownId` — с меткой (R150 п.11). Мутации: запись остаётся после снятия, после отсутствия или после
// создания → красный.
#[tokio::test(start_paused = true)]
async fn adopt_ends_with_the_interface() {
    let c = chan_rows(&[SERVER]).await;
    c.adopt("Wireguard1", "s-1").await.unwrap();
    assert_eq!(c.r.ndms.remove_guest(&granted(), &hello(), "Wireguard1").await, Ok(GuestRemoved::Gone));
    assert_eq!((c.adopted(), cmds(&c.f)), (vec![], vec![forms::remove("Wireguard1")]));

    let c = chan_rows(&[SERVER]).await;
    c.adopt("Wireguard1", "s-1").await.unwrap();
    c.f.drop_iface("Wireguard1");
    assert_eq!(c.r.ndms.remove_guest(&granted(), &hello(), "Wireguard1").await, Ok(GuestRemoved::Absent));
    assert_eq!((c.adopted(), cmds(&c.f)), (vec![], vec![]));

    // Ключ под номером другой: «Восстановить» ставит новый, хотя прежний номер занят.
    let c = chan_rows(&[SERVER]).await;
    c.r.ndms.adopt_guest(&granted(), &hello(), "Wireguard1", &own_id("srv-1")).await.unwrap();
    c.f.set_iface("Wireguard1", json!({"wireguard": {"public-key": OTHER}}));
    c.f.rule(&forms::create("Wireguard2").to_string(), Reply::Created("Wireguard2"));
    c.f.rule(r#""name":"Wireguard2""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg2"}}}"#));
    std::fs::create_dir(c._d.join("sysfs/nwg2")).unwrap();
    assert_eq!(create_wg(&c, "дача").await.unwrap().id(), "Wireguard2");
    assert_eq!(c.adopted(), vec![]);
    assert!(cmds(&c.f).contains(&forms::describe("Wireguard2", "дача [awgm:hello/srv-1]")), "{:?}", cmds(&c.f));
}
