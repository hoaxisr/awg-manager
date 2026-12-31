//! Место движка: отказ второму и замена одного другим (B5, ADR-0025).

use super::*;
use crate::update::via_kit::{UP, link};

/// Движки `firc` и `shoes`, `plain` — без группы, `needs` нужен `shoes`. Архивы готовы.
async fn engines(mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
    let a = disk::ARCH;
    let mut c = catalog_of(&[("firc", a, &[]), ("shoes", a, &[]), ("plain", a, &[]), ("needs", a, &["shoes"])]);
    for e in &mut c.modules[..2] {
        e.exclusive = Some("routing".into());
    }
    let x = ix_of(c, launch, mods).await;
    for n in ["firc", "shoes"] {
        tree(&x.d, n, |_| {});
    }
    for n in ["plain", "needs"] {
        tree(&x.d, n, |m| m.exclusive = None);
    }
    // Помощник пишет, стоял ли при загрузке прежний.
    x.fetch(&format!("{SEEN}{GOT}"));
    x
}

const SEEN: &str = "[ -L \"$D/mods/firc/current\" ] && c=есть || c=нет\necho \"качается $n, firc $c\" >> \"$D/log\"\n";
const GONE: &str = "echo \"снят firc, вместо него ${AWGM_REPLACED_BY-никого}\" >> \"$D/log\"";

/// Установленный `firc`, хук которого — `GONE` и `then`.
fn firc(d: &Path, then: &str) -> Found {
    Found::Ok(put(d, "firc", &with_hook("exit 0", &format!("{GONE}\n{then}")), |_| {}))
}

fn occupied(by: &str) -> (u16, Value, Value) {
    (409, json!("conflict"), json!({"occupied": by}))
}

fn answer((s, v): (u16, Value)) -> (u16, Value, Value) {
    (s, v["code"].clone(), v["details"].clone())
}

/// `firc` на месте, от `shoes` не осталось ничего.
fn firc_stays(x: &Ix) {
    assert!(x.has("mods/firc/current/run.sh"));
    assert_eq!((x.link("shoes"), x.has("mods/shoes/.new"), x.has("mods/shoes/.archive")), (None, false, false));
}

// ADR-0025: молча ядро не заменяет. Мутации: нет `vacant` в `install` или в `todo`; зависимости не
// смотреть; двоих в наборе не сравнивать; установленному в своей группе отказать → красный.
#[tokio::test]
async fn second_engine_refused() {
    let mut x = engines(|d| vec![firc(d, "")]).await;
    for n in ["shoes", "needs"] {
        assert_eq!(answer(x.call("POST", &format!("/api/modules/{n}/install"), "").await), occupied("firc"), "{n}");
    }
    for set in [&["shoes"][..], &["plain", "needs"]] {
        assert_eq!(answer(x.apply(set, &[]).await), occupied("firc"), "{set:?}");
    }
    assert!(x.reqs().is_empty() && x.log().is_empty() && x.inst.view().operation.is_none());
    // Сам себе и чужой группе движок не помеха.
    assert_eq!((x.install("firc").await, x.install("plain").await), (None, None));
    assert_eq!(x.uninstall("firc", Settings::Keep, false).await, None);
    assert_eq!(answer(x.apply(&["firc", "shoes"], &[]).await), occupied("firc"));
    x.fin().await;
}

// Манифест установленного не прочитан — группа из каталога. Мутация: `None` вместо неё → 202, красный.
#[tokio::test]
async fn unreadable_engine_still_occupies() {
    let x = engines(|d| {
        firc(d, "");
        std::fs::write(d.join("mods/firc/1.0/manifest.json"), "{").unwrap();
        disk::find(&d.join("mods")).unwrap()
    })
    .await;
    assert_eq!(answer(x.apply(&["shoes"], &[]).await), occupied("firc"));
    x.fin().await;
}

// Порядок пары, `AWGM_REPLACED_BY` и что видит панель. Мутации: прежний снимается первым; имени в окружении
// хука нет; состояние шагов не меняется → красный. Обычное удаление имени не получает.
#[tokio::test]
async fn replacement_downloads_before_removing() {
    let mut x = engines(|d| vec![firc(d, "echo хук > \"$D/at\"; read g < \"$D/gate\"")]).await;
    x.fetch(&format!("{SEEN}echo загрузка > \"$D/at\"; read g < \"$D/gate\"\n{GOT}"));
    x.started(&["shoes"], &[("firc", "keep")]).await;
    assert_eq!(x.line("at").await, "загрузка");
    assert_eq!(x.steps().await, ["firc/uninstall/pending", "shoes/install/running"]);
    x.gate();
    assert_eq!(x.line("at").await, "хук");
    assert_eq!(x.steps().await, ["firc/uninstall/running", "shoes/install/pending"]);
    assert!(x.has("mods/shoes/.new/manifest.json"));
    x.gate();
    x.finished().await;
    assert_eq!(x.log(), ["качается shoes, firc есть", "снят firc, вместо него shoes"]);
    assert!(x.inst.view().errors.is_empty() && !x.has("mods/firc"));
    x.fresh("shoes");
    x.fin().await;

    let mut x = engines(|d| vec![firc(d, "")]).await;
    x.applied(&["plain"], &[("firc", "keep")]).await;
    assert_eq!(x.log(), ["снят firc, вместо него никого", "качается plain, firc нет"]);
    x.fin().await;
}

// Новый не скачался — прежний не тронут и не в отказах. Мутации: снимать и после отказа; `.new` не убрать;
// отказ записать прежнему; не назвать прежнего → красный.
#[tokio::test]
async fn failed_download_keeps_old_engine() {
    let mut x = engines(|d| vec![firc(d, "")]).await;
    x.fetch(&format!("mkdir \"$dir\"\n{}", refuse("shoes")));
    x.applied(&["shoes", "plain"], &[("firc", "keep")]).await;
    assert_eq!((x.code("shoes"), x.code("firc"), x.log()), (Some(Code::DownloadFailed), None, vec![]));
    assert_eq!(x.inst.view().errors[&name("shoes")].error.details, Some(json!({"occupied": "firc"})));
    firc_stays(&x);
    // Прочее в наборе идёт своим чередом.
    assert_eq!(x.fetched(), ["shoes", "plain"]);
    x.fin().await;
}

// Прежний не снялся — новый не ставится. Мутации: ставить всё равно; `.new` остался; нового не назвать в
// отказах; прежнему не назвать нового → красный.
#[tokio::test]
async fn failed_removal_drops_new_engine() {
    let mut x = engines(|d| vec![firc(d, "exit 1")]).await;
    x.applied(&["shoes"], &[("firc", "keep")]).await;
    assert_eq!((x.code("firc"), x.code("shoes")), (Some(Code::HookFailed), Some(Code::Conflict)));
    assert_eq!(x.catalog().await["errors"]["shoes"]["details"], json!({"occupied": "firc"}));
    assert_eq!(x.catalog().await["errors"]["firc"]["details"], json!({"replacedBy": "shoes"}));
    assert_eq!(x.fetched(), ["shoes"]);
    firc_stays(&x);
    x.fin().await;
}

// На оба места нет — прежний первым: и по счёту, и когда место кончилось при загрузке. Мутации: качать без
// `fit`; отказ `no_space` считать отказом загрузки → красный.
#[tokio::test]
async fn no_room_for_both_removes_old_first() {
    let need = 16 + disk::SPACE_RESERVE;
    for counted in [true, false] {
        let mut x = engines(|d| vec![firc(d, "rm -f \"$D/space\"")]).await;
        if counted {
            std::fs::write(x.d.join("space"), (need - 1).to_string()).unwrap();
        } else {
            x.fetch(&format!("{SEEN}[ $c = есть ] && {{ mkdir \"$dir\"; exit {}; }}\n{GOT}", fetch::exit::NO_SPACE));
        }
        x.applied(&["shoes"], &[("firc", "keep")]).await;
        let log = ["качается shoes, firc есть", "снят firc, вместо него shoes", "качается shoes, firc нет"];
        assert_eq!(x.log(), log[usize::from(counted)..]);
        assert!(x.inst.view().errors.is_empty() && !x.has("mods/firc"));
        x.fresh("shoes");
        x.fin().await;
    }
}

// Туннель из «Скачивать через» лежит — прежний движок остаётся и там, где его снимают до загрузки. Мутация: путь
// выбирается после проверки места → красный.
#[tokio::test]
async fn q6_no_tunnel_keeps_old_engine() {
    let mut x = engines(|d| vec![firc(d, "")]).await;
    std::fs::write(x.d.join("space"), (15 + disk::SPACE_RESERVE).to_string()).unwrap();
    x.choose_tunnel().await;
    link(&x.w, &x.f, "down");
    x.applied(&["shoes"], &[("firc", "keep")]).await;
    assert_eq!((x.code("shoes"), x.code("firc")), (Some(Code::DownloadFailed), None));
    assert_eq!(x.catalog().await["errors"]["shoes"]["details"], json!({"via": UP, "occupied": "firc"}));
    assert!(x.log().is_empty() && x.reqs().is_empty());
    firc_stays(&x);
    x.fin().await;
}

// Отмена до снятия прежнего оставляет его, после — скачанный новый встаёт. Мутации: снимать и после отмены;
// шаг с готовым `.new` пропустить → красный.
#[tokio::test]
async fn abort_never_leaves_without_engine() {
    let mut x = engines(|d| vec![firc(d, "")]).await;
    x.fetch(STUCK);
    let id = x.started(&["shoes"], &[("firc", "keep")]).await;
    x.line("at").await;
    assert_eq!(x.abort(id).await.0, 204);
    x.finished().await;
    assert_eq!((x.log(), x.inst.view().errors.len()), (vec![], 0));
    firc_stays(&x);
    x.fin().await;

    let mut x = engines(|d| vec![firc(d, "echo хук > \"$D/at\"; read g < \"$D/gate\"")]).await;
    let id = x.started(&["shoes", "plain"], &[("firc", "keep")]).await;
    x.line("at").await;
    assert_eq!(x.abort(id).await.0, 204);
    x.gate();
    x.finished().await;
    assert!(!x.has("mods/firc") && !x.has("mods/plain") && x.inst.view().errors.is_empty());
    x.fresh("shoes");
    x.fin().await;
}

/// Показан сторонний движок `x-foo`.
async fn shown(mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
    let mut x = engines(mods).await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    tree(&x.d, "x-foo", |m| {
        third(m, "0.4.1");
        m.exclusive = Some(Decl { group: "routing".into(), locks: vec![] });
    });
    assert_eq!(x.probe(URL).await, None);
    x
}

async fn confirm(x: &Ix, replaces: Option<&str>) -> (u16, Value) {
    let mut b = json!({"sha256": sha('a')});
    if let Some(n) = replaces {
        b["replaces"] = json!(n);
    }
    x.call("POST", "/api/modules/confirm", &b.to_string()).await
}

// Сторонний заменяет только названного. Мутации: не смотреть занявшего; не сверять `replaces`; не
// смотреть зависящих; настройки стереть → красный.
#[tokio::test]
async fn third_party_replaces_named_engine() {
    let mut x = shown(|d| vec![firc(d, "")]).await;
    std::fs::write(x.d.join("data/firc.json"), "{}").unwrap();
    for named in [None, Some("shoes")] {
        assert_eq!(answer(confirm(&x, named).await), occupied("firc"), "{named:?}");
    }
    assert!(x.pending().is_some() && x.log().is_empty());
    assert_eq!(confirm(&x, Some("firc")).await.0, 202);
    assert_eq!(x.done("x-foo").await, None);
    assert_eq!(x.log(), ["снят firc, вместо него x-foo"]);
    assert_eq!((x.has("mods/firc"), x.has("data/firc.json"), x.link("x-foo").as_deref(), x.has("mods/.staging")), (false, true, Some("0.4.1"), false));
    // Второй раз место — его: другой движок просит заменить уже `x-foo`.
    assert_eq!(answer(x.apply(&["shoes"], &[]).await), occupied("x-foo"));
    x.fin().await;

    let plain = |d: &Path, n: &str, req: &[&str]| Found::Ok(put(d, n, "exit 0", |m| (m.exclusive, m.requires.modules) = (None, req.iter().map(|n| name(n)).collect())));
    let x = shown(|d| vec![plain(d, "plain", &[])]).await;
    let (s, v) = confirm(&x, Some("plain")).await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &Value::Null), "{v}");
    x.fin().await;
    let x = shown(|d| vec![firc(d, ""), plain(d, "plain", &["firc"])]).await;
    assert_eq!(answer(confirm(&x, Some("firc")).await), (409, json!("conflict"), json!({"dependents": ["plain"]})));
    x.fin().await;
}

// Прежний не снялся: оба отказа названы, скачанного нет. Мутации: ставить дальше; прежнему не назвать нового → красный.
#[tokio::test]
async fn third_party_waits_for_removal() {
    let mut x = shown(|d| vec![firc(d, "exit 1")]).await;
    assert_eq!(confirm(&x, Some("firc")).await.0, 202);
    let e = x.done("firc").await.unwrap();
    assert_eq!((e.code, e.details), (Code::HookFailed, Some(json!({"replacedBy": "x-foo"}))));
    let e = x.inst.view().probe_error.unwrap();
    assert_eq!((e.kind, e.name, e.error.details), ("install", Some(name("x-foo")), Some(json!({"occupied": "firc"}))));
    assert_eq!((x.link("x-foo"), x.has("mods/.staging"), x.has("mods/firc/current")), (None, false, true));
    x.fin().await;
}
