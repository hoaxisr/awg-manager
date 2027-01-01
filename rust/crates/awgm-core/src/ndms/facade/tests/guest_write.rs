//! Тесты записи и создания интерфейсов модулями.

use super::*;

// Мутация: всегда массив → одиночный POST массивом, красный.
#[tokio::test]
async fn guest_write_single_is_object_batch_is_array() {
    let c = chan_wg2().await;
    let one = json!({"interface":{"Wireguard2":{"up":true}}});
    let two = json!({"parse":"ip route 1.2.3.4 Wireguard2"});
    assert_eq!(gw(&c, std::slice::from_ref(&one), &[]).await.unwrap().len(), 1);
    assert_eq!(gw(&c, &[one.clone(), two.clone()], &[]).await.unwrap().len(), 2);
    assert_eq!(cmds(&c.f), vec![one.clone(), json!([one, two])]);
}

// Review Focus 4. Мутация на каждое условие `refuse`/`interfaces_addressed` — свой случай
// красный; «`no` на любой глубине» — контроль со снятием пира красный.
#[tokio::test]
async fn guest_write_refusals_send_nothing() {
    let c = chan_wg2().await;
    let ok = json!({"interface":{"Wireguard2":{"up":true}}});
    let refused = [
        vec![json!({"interface":{"Wireguard2":{"no":true}}})],
        vec![ok.clone(), json!({"interface":{"Wireguard2":{"no":true}}})],
        vec![json!({"parse":"NO   Interface  Wireguard2"})],
        vec![json!({"parse":"no int Wireguard2"})],
        vec![json!({"parse":"interface Wireguard9"})],
        vec![json!({"parse":"int Wireguard9"})],
        vec![json!({"interface":{"Wireguard9":{"up":true}}})],
        vec![json!({"interface":{"wireguard":{"import":"…","name":"","filename":"x"}}})],
        vec![],
        // Раунд 2 ревью: строгая форма.
        vec![json!([{"show":{"interface":{}}}])],
        vec![json!({"interface":[{"Wireguard2":{"no":true}}]})],
        vec![json!({"interface":{"Wireguard2":[{"no":true}]}})],
        vec![json!({"interface ":{"Wireguard2":{"no":true}}})],
        vec![json!({" show":{"interface":{}}})],
        vec![json!({"interface":{"Wireguard2":{"no ":true}}})],
        vec![json!({"parse":"no\u{b}interface Wireguard2"})],
        vec![json!({"no":{"interface":{"Wireguard2":{}}}})],
        vec![json!({"interface":"Wireguard2"})],
        vec![ok.clone(), json!({"interface":"Wireguard9"})],
        vec![json!({"no":{"interface":"Wireguard2"}})],
        // Раунд 4: описание своего интерфейса пишет только ядро.
        vec![json!({"interface":{"Wireguard2":{"descr":"x"}}})],
        vec![json!({"parse":"interface Wireguard2 description x"})],
    ];
    for cmds in refused {
        match gw(&c, &cmds, &[]).await {
            Err(GuestError::Invalid(_)) => {}
            other => panic!("{cmds:?}: {other:?}"),
        }
    }
    assert!(c.f.posts().is_empty(), "{:?}", c.f.posts());
    // Присланный модулем id в тексте ошибки — в кавычках и экранированным (управляющие
    // символы в ключе отказаны раньше, формой).
    match gw(&c, &[json!({"interface":{"X\"Y":{"up":true}}})], &[]).await {
        Err(GuestError::Invalid(m)) => assert!(m.contains(r#""X\"Y""#), "{m}"),
        other => panic!("{other:?}"),
    }
    let sent = [
        ok,
        json!({"interface":{"Wireguard2":{"wireguard":{"peer":[{"no":true,"key":"K"}]}}}}),
        json!({"parse":"interface Wireguard2 up"}),
        json!({"parse":"ip route 1.2.3.4 255.255.255.255 Wireguard2"}),
        // Интерфейс назван значением — косвенная команда, не обращение к нему.
        json!({"ip":{"route":{"host":"1.2.3.4","interface":"Wireguard2"}}}),
        json!({"ip":{"name-server":[{"address":"1.1.1.1","interface":"Wireguard2"}]}}),
        json!({"ip":{"hotspot":{"policy":{"interface":"Wireguard2","policy":"Policy0"}}}}),
        json!({"interface":{"Wireguard2":{"ip":{"access-group":[{"acl":"x","in":true}]}}}}),
    ];
    // Снятие отсутствующего пира роутер отверг бы.
    c.f.set_peer("Wireguard2", "K", "192.0.2.1");
    for cmd in &sent {
        gw(&c, std::slice::from_ref(cmd), &[]).await.unwrap_or_else(|e| panic!("{cmd}: {e:?}"));
    }
    assert_eq!(cmds(&c.f), sent);
}

/// Ни одна из команд не принята, и ни одна не дошла до NDMS.
async fn all_invalid(c: &Chan, cmds: impl IntoIterator<Item = Value>) {
    for cmd in cmds {
        assert!(matches!(gw(c, std::slice::from_ref(&cmd), &[]).await, Err(GuestError::Invalid(_))), "{cmd}");
    }
    assert!(c.f.posts().is_empty(), "{:?}", c.f.posts());
}

// Ревью I1: метку владельца пишет только ядро. Мутация: без отказа на `[awgm:` → POST
// имени хоста с меткой уходит, красный (описание интерфейса держит ещё и своё правило).
#[tokio::test]
async fn guest_forged_label_refused() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("OpkgTun0", json!({"description":"tun [awgm:t-aaaaaa]"}));
    let c = chan_on(f).await;
    all_invalid(&c, [
        json!({"interface":{"OpkgTun0":{"description":"x [awgm:hello/a]"}}}),
        json!({"parse":"interface OpkgTun0 description x [awgm:hello/a]"}),
        // Не описание интерфейса: этот случай держит только проверка метки.
        json!({"ip":{"host":{"domain":"[awgm:hello/a]","address":"10.0.0.2"}}}),
    ])
    .await;
    // Интерфейс туннеля ядра модулю не снять.
    assert_eq!(c.r.ndms.remove_guest(&granted(), &hello(), "OpkgTun0").await, Err(GuestError::NotOwned));
    assert!(cmds(&c.f).is_empty());
}

// Ревью I3: обходы В4 и сокращения ключей. Мутация на каждое правило `refuse` — свой
// случай красный (`guest_refuse_rules`); здесь — что ни один не доходит до NDMS.
#[tokio::test]
async fn guest_write_v4_bypass_refused() {
    let c = chan_wg2().await;
    all_invalid(&c, [
        json!({"show":{"interface":{}}}),
        json!({"show":{"interface":{"Wireguard2":{}}}}),
        json!({"parse":"show interface"}),
        json!({"parse":"sh int"}),
        json!({"parse":["show interface"]}),
        json!({"int":{"Wireguard2":{"no":true}}}),
        json!({"Interface":{"Wireguard2":{"No":true}}}),
        json!({"parse":"interface \"Wireguard2\" up"}),
    ])
    .await;
    for p in ["sho/interface", "show/rc/interface", "SH/rc/int/"] {
        assert!(matches!(c.r.ndms.read_guest(&granted(), &hello(), p).await, Err(GuestError::Invalid(_))), "{p}");
    }
    assert!(c.f.requests().is_empty());
}

// Мутация: `any` вместо `all` → терпим один из двух — `Ok`, красный.
#[tokio::test]
async fn guest_write_tolerate_requires_every_failure() {
    let c = chan_wg2().await;
    c.f.rule("a-fail", Reply::Status("Boom A"));
    c.f.rule("b-fail", Reply::Status("bang b"));
    let cmds = [json!({"ip":{"a-fail":{}}}), json!({"ip":{"b-fail":{}}})];
    match gw(&c, &cmds, &["boom"]).await {
        Err(GuestError::Rejected(f)) => assert_eq!(f, vec![(0, "Boom A".to_owned()), (1, "bang b".to_owned())]),
        other => panic!("{other:?}"),
    }
    assert_eq!(gw(&c, &cmds, &["BOOM", "Bang"]).await.unwrap().len(), 2);
    match gw(&c, &cmds[..1], &["bang"]).await {
        Err(GuestError::Rejected(f)) => assert_eq!(f, vec![(0, "Boom A".to_owned())]),
        other => panic!("{other:?}"),
    }
    gw(&c, &cmds[..1], &["boom"]).await.unwrap();
    let n = c.f.posts().len();
    // Пустая подстрока терпела бы любой отказ. Мутация: без проверки → `Ok`, красный.
    assert!(matches!(gw(&c, &cmds[..1], &["x", ""]).await, Err(GuestError::Invalid(_))));
    assert_eq!(c.f.posts().len(), n);
}

// Мутация: заказ сохранения только на `Ok` → `Pending` не наступает, красный.
#[tokio::test]
async fn guest_write_requests_save_on_reject_and_timeout() {
    for (reply, want) in [(Reply::Status("boom"), "rejected"), (Reply::Transport, "timeout")] {
        let c = chan_wg2().await;
        c.f.rule("x-cmd", reply);
        let r = gw(&c, &[json!({"ip":{"x-cmd":{}}})], &[]).await;
        match (r, want) {
            (Err(GuestError::Rejected(_)), "rejected") | (Err(GuestError::Timeout), "timeout") => {}
            (r, _) => panic!("{want}: {r:?}"),
        }
        pending(&c.r.ndms).await;
    }
}

// Мутация: прежнее условие `key|preshared` для `parse` → «password x» в журнале, красный.
#[tokio::test]
async fn guest_write_log_line_has_module_and_no_secret() {
    let c = chan_wg2().await;
    crate::log::take_lines();
    let key = format!("{}=", "A".repeat(43));
    gw(&c, &[json!({"interface":{"Wireguard2":{"wireguard":{"private-key":key},"password":"p"}}})], &[]).await.unwrap();
    gw(&c, &[json!({"parse":"ip http password xsecretx"})], &[]).await.unwrap();
    let lines: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.contains("POST")).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for l in &lines {
        assert!(l.starts_with("I [hello] ndms: POST "), "{l}");
        assert!(!l.contains(&key) && !l.contains("\"p\"") && !l.contains("=p") && !l.contains("xsecretx"), "{l}");
    }
}

// Мутация: без `redact_keys` у отказа → ключ в `Rejected`, красный.
#[tokio::test]
async fn guest_rejected_messages_are_redacted() {
    const K: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    let c = chan_wg2().await;
    c.f.rule("x-cmd", Reply::Status("bad key BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA= here"));
    match gw(&c, &[json!({"ip":{"x-cmd":{}}})], &[]).await {
        Err(GuestError::Rejected(f)) => assert_eq!(f, vec![(0, "bad key <ключ> here".to_owned())]),
        other => panic!("{other:?}"),
    }
    assert!(!crate::log::take_lines().iter().any(|l| l.contains(K)));
}

// Мутация: без `escape` в `warn_rejected` → перевод строки в журнале, красный.
#[tokio::test]
async fn guest_rejected_log_line_escaped() {
    let c = chan_wg2().await;
    crate::log::take_lines();
    c.f.rule("x-cmd", Reply::Status("bad\nW [core] fake"));
    assert!(matches!(gw(&c, &[json!({"ip":{"x-cmd":{}}})], &[]).await, Err(GuestError::Rejected(_))));
    let lines = crate::log::take_lines();
    assert!(lines.iter().any(|l| l.contains(r"bad\nW [core] fake")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains('\n')), "{lines:?}");
}

/// `create_guest` в задаче; хук `ifcreated` — когда у фейка появится POST создания `id`.
async fn create_hooked(c: &Chan, id: &str, kernel: &str, desc: &str) -> Result<Created, GuestError> {
    let n = c.r.ndms.clone();
    let desc = desc.to_owned();
    let task = tokio::spawn(async move {
        n.create_guest(&granted(), &hello(), IfaceClass::Wireguard, &own_id("srv-1"), &desc, &no_taken).await
    });
    let body = forms::create(id);
    within(c.f.wait_post(&body)).await;
    c.sp.push(&hk(HookKind::IfCreated, id, kernel));
    within(task).await.unwrap()
}

// Мутация: описание без метки → красный.
#[tokio::test]
async fn guest_create_picks_lowest_free_and_labels() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard1", json!({}));
    f.rule(&forms::create("Wireguard2").to_string(), Reply::Created("Wireguard2"));
    let c = chan_on(f).await;
    let created = create_hooked(&c, "Wireguard2", "nwg2", "srv").await.unwrap();
    assert_eq!((created.id(), created.kernel()), ("Wireguard2", "nwg2"));
    assert_eq!(cmds(&c.f), vec![json!({"interface":{"Wireguard2":{}}}), json!({"interface":{"Wireguard2":{"description":"srv [awgm:hello/srv-1]"}}})]);
}

// В3. Мутация: перебор следующего номера → два POST создания, красный.
#[tokio::test]
async fn index_too_large_is_no_free_number() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&forms::create("Wireguard1").to_string(), Reply::Status("Network::Interface::Repository: index 1 is too large."));
    let c = chan_on(f).await;
    assert_eq!(create_wg(&c, "x").await.unwrap_err(), GuestError::Unavailable("нет свободного номера".into()));
    assert_eq!(cmds(&c.f), vec![forms::create("Wireguard1")]);
}

// Ревью задачи 6 (minor 5): не подтвердилась — `Timeout` и снос под той же единицей.
// Мутация: без сноса → `no` нет, красный.
#[tokio::test(start_paused = true)]
async fn guest_create_unconfirmed_removes_created() {
    let c = chan().await;
    // Фраза есть, а в список фейка запись не попадает (`Raw` список не меняет).
    c.f.rule(
        &forms::create("Wireguard1").to_string(),
        Reply::Raw(r#"{"interface":{"status":[{"status":"message","message":"\"Wireguard1\" interface created."}]}}"#),
    );
    assert_eq!(create_wg(&c, "x").await.unwrap_err(), GuestError::Timeout);
    tokio::time::sleep(Duration::from_secs(600)).await;
    let posts = cmds(&c.f);
    assert_eq!(posts, vec![forms::create("Wireguard1"), forms::remove("Wireguard1")], "{posts:?}");
}

/// `Wireguard2` создаётся, а запись метки NDMS отклоняет.
async fn label_refused() -> FakeNdms {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard1", json!({}));
    f.rule(&forms::create("Wireguard2").to_string(), Reply::Created("Wireguard2"));
    f.rule("description", Reply::Status("boom"));
    f
}

// П8. Мутация: без сноса при отказе метки → `no` нет, красный.
#[tokio::test]
async fn guest_create_label_write_failed_removes_created() {
    let f = label_refused().await;
    let c = chan_on(f).await;
    assert_eq!(create_hooked(&c, "Wireguard2", "nwg2", "srv").await.unwrap_err(), GuestError::Rejected(vec![(0, "boom".into())]));
    assert!(cmds(&c.f).contains(&json!({"interface":{"Wireguard2":{"no":true}}})), "{:?}", cmds(&c.f));
}

// Раунд 5: отказ сноса в журнале — без управляющих символов. Мутация: `{r}` без
// `escape` в `discard_guest` → перевод строки в журнале, красный.
#[tokio::test]
async fn guest_discard_log_escaped() {
    let f = label_refused().await;
    f.rule(r#""no":true"#, Reply::Status("gone\nW [core] fake"));
    let c = chan_on(f).await;
    crate::log::take_lines();
    assert!(create_hooked(&c, "Wireguard2", "nwg2", "srv").await.is_err());
    let lines = crate::log::take_lines();
    assert!(lines.iter().any(|l| l.contains("без метки не снесена")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains('\n')), "{lines:?}");
}

// Review Focus 5. Импорт ждёт подтверждения под замком (хука нет — `CREATE_CONFIRM` по
// приостановленным часам, затем список и снос): создание модуля идёт только после, и его
// `ifcreated` не может уйти в кредит импорта. Мутация: `create_guest` без
// `creation_flight` → POST модуля в полёте импорта, красный.
#[tokio::test(start_paused = true)]
async fn guest_create_serialized_with_import() {
    let c = chan().await;
    c.f.rule("import", Reply::Imported { created: "Wireguard1", intersects: "" });
    for id in ["Wireguard1", "Wireguard2"] {
        c.f.rule(&forms::create(id).to_string(), Reply::Created(id));
    }
    let n = c.r.ndms.clone();
    let import = tokio::spawn(async move { n.import_wireguard(b"[Interface]\n", "a.conf", wg, &n.creation_flight().await).await });
    first_post(&c.f).await;
    let import_at = c.f.requests().into_iter().find(|r| r.body.to_string().contains("import")).unwrap().at;
    let guest = create_wg(&c, "").await;
    assert!(matches!(within(import).await.unwrap(), Err(CreateError::Unconfirmed { .. })));
    assert_eq!(guest.unwrap_err(), GuestError::Timeout);
    let creates: Vec<_> = c
        .f
        .requests()
        .into_iter()
        .filter(|r| r.body["interface"].as_object().is_some_and(|o| o.len() == 1 && o.values().all(|v| *v == json!({}))))
        .collect();
    assert_eq!(creates.len(), 1, "{creates:?}");
    assert!(creates[0].at >= import_at + CREATE_CONFIRM, "POST модуля в полёте импорта");
    let id = creates[0].body["interface"].as_object().unwrap().keys().next().unwrap().clone();
    assert!(!c.r.ndms.imported(&id));
}

// Ревью I2: остановка во время `create_guest` ждёт всё создание; метка ложится, хотя
// приём уже закрыт. Подтверждение — списком через `CREATE_CONFIRM` (часы приостановлены,
// хука нет): между POST создания и меткой есть промежуток без записей в полёте.
// Мутация: внутренние записи под закрытием отклоняются → метка `Closed`, красный; без
// единицы на всё создание → сохранение остановки в промежутке, до метки, красный.
#[tokio::test(start_paused = true)]
async fn guest_create_survives_shutdown() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&forms::create("Wireguard1").to_string(), Reply::Created("Wireguard1"));
    f.rule(r#""name":"Wireguard1""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg1"}}}"#));
    let c = chan_on(f).await;
    std::fs::create_dir(c._d.join("sysfs").join("nwg1")).unwrap();
    let n = c.r.ndms.clone();
    let guest = tokio::spawn(async move { n.create_guest(&granted(), &hello(), IfaceClass::Wireguard, &own_id("srv-1"), "srv", &no_taken).await });
    let body = forms::create("Wireguard1");
    within(c.f.wait_post(&body)).await;
    let sd = tokio::spawn(c.r.shutdown());
    assert_eq!(guest.await.unwrap().unwrap().kernel(), "nwg1");
    // Без `within`: граница сохранения без шины (`SAVE_FALLBACK`) длиннее его потолка.
    sd.await.unwrap().unwrap();
    let done = tokio::time::Instant::now();
    let reqs = c.f.requests();
    let label = json!({"interface":{"Wireguard1":{"description":"srv [awgm:hello/srv-1]"}}});
    let label_at = reqs.iter().find(|r| r.body == label).expect("метки нет").at;
    // Сохранение остановки — после метки (метка во флеше к концу остановки).
    assert!(reqs.iter().any(|r| r.body == save_body() && r.at >= label_at && r.at <= done), "сохранение остановки до метки");
}

#[tokio::test]
async fn guest_create_description_over_256_is_invalid() {
    let c = chan().await;
    // Раунд 5: подделка метки и управляющие символы. Мутация: без проверки → POST, красный.
    for d in ["x".repeat(250), "x [awgm:other/x]".to_owned(), "a\nb".to_owned(), "a\u{1b}b".to_owned()] {
        match create_wg(&c, &d).await {
            Err(GuestError::Invalid(_)) => {}
            other => panic!("{d:?}: {other:?}"),
        }
    }
    assert!(c.f.requests().is_empty(), "{:?}", c.f.requests());
}

// Решение владельца 21.12: запись — только в свои интерфейсы. Мутация: без проверки
// владельца → чужой POST ушёл, красный.
#[tokio::test]
async fn guest_write_own_only() {
    let c = chan_foreign().await;
    for id in ["Wireguard3", "Wireguard4", "Wireguard5"] {
        for cmds in [
            vec![json!({"interface":{id:{"up":true}}})],
            vec![json!({"interface":{"Wireguard2":{"up":true}}}), json!({"int":{id:{"down":true}}})],
            vec![json!({"parse":format!("interface {id} down")})],
        ] {
            assert_eq!(gw(&c, &cmds, &[]).await, Err(GuestError::NotOwned), "{cmds:?}");
        }
    }
    assert!(c.f.posts().is_empty(), "{:?}", c.f.posts());
    gw(&c, &[json!({"interface":{"Wireguard2":{"up":true}}})], &[]).await.unwrap();
    gw(&c, &[json!({"parse":"interface Wireguard2 down"})], &[]).await.unwrap();
    assert_eq!(c.f.posts().len(), 2, "{:?}", c.f.posts());
}
