//! Чью версию ставить: негодную ядру — сама, отставшую годную — по кнопке, не под это ядро — никогда.

use super::*;

/// `<d>/mods/<n>` годной версии `v` и архив версии `1.5`.
fn at(d: &Path, n: &str, v: &str) -> Found {
    tree(d, n, |m| (m.version, m.exclusive) = ("1.5".into(), None));
    Found::Ok(put_at(d, n, v, "exit 0", |m| (m.version, m.exclusive) = (v.into(), None)))
}

/// То же, но стоит негодная `0.9`.
fn unfit(d: &Path, n: &str) -> Found {
    tree(d, n, |m| (m.version, m.exclusive) = ("1.5".into(), None));
    Found::Ok(put_at(d, n, "0.9", "exit 0", |m| (m.version, m.contract, m.exclusive) = ("0.9".into(), None, None)))
}

/// Каталог: эти компоненты версии `1.5`.
fn offered(mods: &[(&str, &[&str])]) -> Catalog {
    let mods: Vec<_> = mods.iter().map(|(n, req)| (*n, disk::ARCH, *req)).collect();
    let mut c = catalog_of(&mods);
    c.modules.iter_mut().for_each(|e| e.version = "1.5".into());
    c
}

impl Ix {
    /// Что обновит «Обновить все»: каталог и список модулей говорят одно. Мутации: в списке — `all = false`; версия из
    /// ссылки `current` не прочитана; `update` всегда `false` → красный.
    async fn updates(&self) -> Vec<String> {
        let names: Vec<String> = self.inst.usage(self.inst.listing().catalog).await.updates.iter().map(ToString::to_string).collect();
        let (_, list) = self.call("GET", "/api/modules", "").await;
        let told: Vec<&str> = list.as_array().unwrap().iter().filter(|r| r["update"] == true).map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(told, names, "{list}");
        names
    }

    fn links(&self, names: &[&str]) -> Vec<String> {
        names.iter().map(|n| self.link(n).unwrap()).collect()
    }
}

// B18, B19, B30: сам ставится только негодный; отставший годный — по «Обновить все»; новее каталога — только кнопкой у
// него самого; повреждённый той же версии чинит пользователь. Версия — из каталога, не ядра (R152). Мутации: годных
// обновлять и без просьбы; не обновлять и по просьбе; «новее» — любое отличие; сравнить строками (`1.10`); повод во
// время операции — как просьба; просьба во время операции забыта → красный.
#[tokio::test]
async fn b18_only_unfit_is_updated_unasked() {
    let all = ["aa", "bb", "cc", "dd", "ee"];
    let c = offered(&all.map(|n| (n, &[] as &[&str])));
    let mut x = ix_of(c, spawn, |d| {
        let broken = crate::module::Broken { name: name("ee"), version: None, reason: "x".into() };
        at(d, "ee", "1.5");
        vec![unfit(d, "aa"), at(d, "bb", "1.4"), at(d, "cc", "1.5"), at(d, "dd", "1.10"), Found::Broken(broken)]
    })
    .await;
    assert_eq!(x.updates().await, ["aa", "bb"]);
    assert_eq!(x.done("aa").await, None);
    assert_eq!((x.fetched(), x.updates().await), (vec!["aa".to_owned()], vec!["bb".to_owned()]));
    // Поводы во время операции: сначала без просьбы, потом с ней.
    for asked in [false, true] {
        x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{GOT}"));
        x.inst.install("cc").await.unwrap();
        x.line("at").await;
        x.wan_up();
        if asked {
            x.inst.update();
        }
        x.fetch(GOT);
        x.gate();
        x.finished().await;
        if asked {
            assert_eq!(x.done("bb").await, None);
        } else {
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
        }
        assert_eq!(x.link("bb").as_deref(), Some(if asked { "1.5" } else { "1.4" }));
    }
    assert_eq!(x.fetched(), ["aa", "cc", "cc", "bb"]);
    assert!(x.updates().await.is_empty());
    assert_eq!(x.links(&all), ["1.5", "1.5", "1.5", "1.10", "1.5"]);
    assert_eq!(x.install("dd").await, None);
    assert_eq!(x.link("dd").as_deref(), Some("1.5"));
    // Архив не той версии, что в записи, — хотя бы и версии ядра.
    tree(&x.d, "ee", |_| {});
    let e = x.install("ee").await.unwrap();
    assert!(e.code == Code::BadArchive && e.message.ends_with("в каталоге 1.5"), "{e:?}");
    x.fin().await;
}

// B11: нужный компонент уже стоит и годен — его не переставляют, хоть каталог и новее; негодный — ставится. Мутации:
// зависимость — только версии каталога; стоящая любой годности → красный.
#[tokio::test]
async fn b11_fit_dependency_is_left_alone() {
    let mut x = ix_of(offered(&[("aa", &[]), ("bb", &["aa"]), ("cc", &["dd"]), ("dd", &[])]), launch, |d| {
        for n in ["bb", "cc"] {
            tree(d, n, |m| (m.version, m.exclusive) = ("1.5".into(), None));
        }
        vec![at(d, "aa", "1.4"), unfit(d, "dd")]
    })
    .await;
    assert_eq!(x.install("bb").await, None);
    assert_eq!((x.fetched(), x.link("aa").as_deref()), (vec!["bb".to_owned()], Some("1.4")));
    assert_eq!(x.install("cc").await, None);
    assert_eq!(x.fetched(), ["bb", "dd", "cc"]);
    x.fin().await;
}

// B20: в каталоге — версия не под это ядро: стоящее не тронуто и помощник не звали, причина — у компонента, у
// установки и у набора. Мутации: `offer` без сверки; `needs_core` без версии; причина — «нет в списке» → красный.
#[tokio::test]
async fn b20_version_for_another_core_is_refused() {
    let mut c = offered(&[("aa", &[]), ("bb", &[]), ("cc", &["aa"])]);
    c.modules[0].core = Some("99.0".into());
    c.modules[1].contract += 1;
    let mut x = ix_of(c, spawn, |d| vec![stale(d, "aa"), stale(d, "bb")]).await;
    for (n, code, details, why) in [
        ("aa", "needs_core", json!({"core": "99.0"}), "нужен AWG Manager не старее 99.0"),
        ("bb", "no_version", Value::Null, "нет версии для этого AWG Manager"),
    ] {
        x.until(n, ModuleState::Outdated).await;
        let row = x.row(n).await.unwrap();
        assert_eq!((&row["reason"]["code"], &row["reason"]["details"], &row["reason"]["message"]), (&json!(code), &details, &json!(why)), "{row}");
        assert_eq!(row["actions"], json!(["reset", "uninstall"]));
        let (s, v) = x.call("POST", &format!("/api/modules/{n}/install"), "").await;
        assert_eq!((s, &v["code"], &v["message"], &v["details"]), (409, &json!("conflict"), &json!(format!("компонент {n}: {why}")), &details));
    }
    // Не годится нужный — назван он.
    let (s, v) = x.apply(&["cc"], &[]).await;
    assert_eq!((s, &v["message"]), (409, &json!("компонент aa: нужен AWG Manager не старее 99.0")));
    x.inst.update();
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert!(x.updates().await.is_empty() && x.fetched().is_empty());
    x.old("aa");
    x.fin().await;
}

// П9: прежняя версия срезана ради места, новая не загрузилась — обновление не закончено, а не «файлы повреждены»; то
// же и после перезапуска ядра. Следующий повод его доделывает, хоть версия и та же. Мутации: срезанная — повреждённая;
// причины нет; доделывать только другую версию; кнопка обещана и тогда, когда ставить нечего → красный.
#[tokio::test]
async fn p9_stripped_version_is_an_unfinished_update() {
    let mut x = ix_of(offered(&[("aa", &[])]), launch, |d| vec![at(d, "aa", "1.5")]).await;
    std::fs::write(x.d.join("space"), (16 + disk::SPACE_RESERVE - 1).to_string()).unwrap();
    x.fetch("exit 10");
    assert_eq!(x.install("aa").await.map(|e| e.code), Some(Code::DownloadFailed));
    assert_eq!(x.ls("mods/aa/1.5"), ["manifest.json"]);
    x.until("aa", ModuleState::Outdated).await;
    let row = x.row("aa").await.unwrap();
    assert_eq!((&row["version"], &row["reason"]["code"], &row["actions"]), (&json!("1.5"), &json!("update_unfinished"), &json!(["reset", "install", "uninstall"])), "{row}");
    let found = disk::find(&x.d.join("mods")).unwrap().remove(0);
    assert!(found.installed().is_some_and(|i| i.bare && !i.fits()));
    assert_eq!(x.updates().await, ["aa"]);

    let listing = x.listing.send_replace(Listing { catalog: Arc::new(offered(&[("bb", &[])])), ..Listing::default() });
    let row = x.row("aa").await.unwrap();
    assert_eq!((&row["reason"]["code"], &row["actions"]), (&json!("not_in_release"), &json!(["reset", "uninstall"])), "{row}");
    x.listing.send_replace(listing);
    std::fs::remove_file(x.d.join("space")).unwrap();
    x.fetch(GOT);
    x.wan_up();
    assert_eq!(x.done("aa").await, None);
    assert_eq!(x.ls("mods/aa/1.5"), ["awgm-mod", "manifest.json"]);
    x.fin().await;
}

// B18, B20: строка компонента — обе версии, есть ли что обновить, какой AWG Manager нужен, что нового и адреса страниц;
// версия не для этого ядра видна. Сверху — когда получен список и почему не удался последний запрос. Мутации: строка с
// `misfit` спрятана; `update` — любое отличие версий; `installedVersion` — версия каталога; `needsCore` — и при другом
// контракте; причина или время не отданы → красный.
#[tokio::test]
async fn b18_catalog_shows_versions_and_refusal() {
    let mut c = offered(&[("aa", &[]), ("bb", &[]), ("cc", &[]), ("dd", &[])]);
    (c.modules[0].notes, c.modules[0].routes) = (Some(awgm_proto::manifest::L10n { ru: "новое".into(), en: "new".into() }), vec!["/aa".into()]);
    c.modules[1].core = Some("99.0".into());
    c.modules[2].contract += 1;
    let x = ix_of(c, launch, |d| vec![at(d, "aa", "1.4"), at(d, "bb", "1.4"), at(d, "dd", "1.10")]).await;
    x.listing.send_modify(|l| (l.at, l.error) = (Some(42), Some(awgm_proto::error::ErrorBody::new(Code::DownloadFailed, "нет ответа"))));
    let v = x.catalog().await;
    assert_eq!((&v["receivedAt"], &v["catalogError"]), (&json!(42), &json!({"code": "download_failed", "message": "нет ответа"})));
    let told = ["name", "version", "installedVersion", "update", "needsCore", "noVersion", "notes", "routes"];
    let rows: Vec<Value> = v["modules"].as_array().unwrap().iter().map(|m| told.iter().filter_map(|k| Some((k.to_string(), m.get(k)?.clone()))).collect()).collect();
    assert_eq!(json!(rows), json!([
        {"name": "aa", "version": "1.5", "installedVersion": "1.4", "update": true, "notes": {"ru": "новое", "en": "new"}, "routes": ["/aa"]},
        {"name": "bb", "version": "1.5", "installedVersion": "1.4", "update": false, "needsCore": "99.0", "routes": []},
        {"name": "cc", "version": "1.5", "update": false, "noVersion": true, "routes": []},
        {"name": "dd", "version": "1.5", "installedVersion": "1.10", "update": false, "routes": []},
    ]));
    x.fin().await;
}
