//! Полное применение записи: включение не нами и правки, стоявшие в это время в очереди.

use super::*;
use super::stale::peer_edit;

const KEYS: [&str; 2] = ["CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=", "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDA="];

impl Fx {
    /// Выключенная запись с неприменённой правкой; задача запущена.
    async fn off_stale(be: Be, dev: Option<&str>) -> Fx {
        let mut x = fx(be, "disabled", dev, |_| {}).await;
        x.intent(false).await;
        x.stale(true).await;
        x.go();
        x
    }

    /// Записи в NDMS больше нет и `link` снят: следующий старт (`Created`) её импортирует.
    pub(super) async fn unlink(&self) {
        self.f.drop_iface(self.be.ndms());
        self.f.rule("\"import\"", Reply::Imported { created: "Wireguard2", intersects: "" });
        self.owned(|d, id| record::set_link(d, id, None)).await;
        self.w.ndms.ifaces().mark_dirty();
    }

    /// Хук `ifcreated` на POST импорта — подтверждение создания (контракт фасада).
    pub(super) async fn import_seen(&self) {
        until(|| self.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
        let line = "type=ifcreated&id=Wireguard2&system_name=nwg2&layer=&level=&address=&t=0.00\n";
        let spool = self._d.join("spool").join(crate::ndms::hooks::SPOOL_FILE);
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(spool).unwrap(), line.as_bytes()).unwrap();
    }

    /// Правка в хранилище, событие ещё не послано; ответ — прежняя запись.
    async fn stored(&self, f: impl FnOnce(&mut record::PeerEdit)) -> Tunnel {
        let old = self.t();
        let e = peer_edit(&old, f);
        self.owned(move |d, id| record::edit(d, id, e, None)).await;
        old
    }
}

// Включение не нами при отказе полного применения: приём всё равно идёт (адрес сервера и WAN — в NDMS и в
// памяти), а запись остаётся `stale` с видимой причиной. Мутация: выход при отказе / причина стёрта
// удачным приёмом → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_external_enable_adopts_even_when_reapply_refused() {
    let x = Fx::off_stale(Be::N, None).await;
    x.f.rule("description", Reply::Status("nope"));
    x.raised_outside().await;
    assert!(x.t().enabled());
    let last = x.posts().last().unwrap().to_string();
    assert!(last.contains("192.0.2.1:51820") && last.contains(r#""connect""#), "{last}");
    let m = x.mem();
    assert!(m.endpoint.is_some() && m.active_wan.is_some(), "{m:?}");
    assert_eq!((x.t().stale(), matches!(m.reason, Some(Reason::Rejected(_)))), (true, true), "{:?}", m.reason);
}

// У kernel неприменённую запись включение не нами применяет так же. Мутация: только nativewg → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_external_enable_applies_stale_kernel_record() {
    let x = Fx::off_stale(Be::K, Some("amneziawg")).await;
    x.raised_outside().await;
    assert!(x.t().enabled());
    assert!(x.batch_text().contains("description"), "{}", x.batch_text());
    assert_eq!((x.t().stale(), x.reason()), (false, None));
}

// Запись сменили, пока шло полное применение: приём ведёт на новый сервер, а сама правка — она новее
// применённого — применяется по своему событию. Мутация: приём по снимку до применения / правка сверяется
// с новой записью, а не с применённой → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_edit_during_reapply_is_adopted_and_applied() {
    const NEW: &str = "192.0.2.77:2408";
    let x = Fx::off_stale(Be::N, None).await;
    x.f.rule("description", Reply::Delay(Duration::from_secs(2), Box::new(Reply::Ok)));
    let (old, ()) = tokio::join!(
        async {
            let applying = x.f.wait_reqs(|r| r.iter().any(|q| q.body.to_string().contains("description")));
            tokio::time::timeout(Duration::from_secs(60), applying).await.expect("полного применения нет");
            x.stored(|p| p.endpoint = NEW.into()).await
        },
        x.raised_outside()
    );
    assert!(!x.posts()[0].to_string().contains(NEW));
    assert!(x.posts().last().unwrap().to_string().contains(NEW), "{:?}", x.posts());
    x.f.clear();
    x.ev(Event::Edited(Box::new(old)));
    x.sync().await;
    let text = x.batch_text();
    assert!(text.contains(NEW) && text.contains("allow-ips") && text.contains(r#"=","no":true}"#), "{text}");
    assert_eq!((x.t().stale(), x.reason()), (false, None));
}

// Правка ключа уже в хранилище, `Edited` ещё в очереди, а запись применена целиком («Включить» или
// включение не нами) либо соседним `Edited`: второй раз она не идёт — прежнего ключа в NDMS нет, `peer no`
// дал бы отказ и `stale`. Следующая правка применяется, от применённого ключа. Мутация: различия с прежней
// записью из события / применённое не запомнено после полного / после правки / правка после — мимо →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_reapplied_edit_is_not_applied_twice() {
    for by in ["enable", "external", "edited"] {
        let mut x = if by == "external" { Fx::off_stale(Be::N, None).await } else { fx(Be::N, "running", None, |_| {}).await };
        let first = x.t();
        let mut old = x.stored(|p| p.public_key = KEYS[0].into()).await;
        match by {
            "external" => x.raised_outside().await,
            "enable" => {
                x.stale(true).await;
                x.go();
                x.ev(Event::Enable);
            }
            _ => {
                old = x.stored(|p| p.public_key = KEYS[1].into()).await;
                x.go();
                x.ev(Event::Edited(Box::new(first)));
            }
        }
        x.sync().await;
        let key = x.t().peer().public_key.clone();
        assert!(x.batch_text().contains(&key), "{by}: {}", x.batch_text());
        x.f.clear();
        x.f.rule(r#"=","no":true}"#, Reply::Status("no such peer"));
        x.ev(Event::Edited(Box::new(old)));
        x.sync().await;
        assert!(!x.batch_text().contains(r#""no":true}"#), "{by}: {}", x.batch_text());
        assert_eq!((x.t().stale(), x.reason()), (false, None), "{by}");

        x.f.clear_rules();
        x.f.clear();
        let e = peer_edit(&x.t(), |p| p.public_key = "EEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEA=".into());
        x.edit(e).await;
        let text = x.batch_text();
        assert!(text.contains(&format!(r#"{{"key":"{key}","no":true}}"#)) && text.contains("EEEE"), "{by}: {text}");
        assert_eq!((x.t().stale(), x.reason()), (false, None), "{by}");
    }
}

/// `peer no` ключу `key` среди посланного.
fn gone(x: &Fx, key: &str) -> usize {
    x.batch_text().matches(&format!(r#"{{"key":"{key}","no":true}}"#)).count()
}

/// Все события разобраны — или срок.
async fn done(x: &Fx) {
    tokio::time::timeout(Duration::from_secs(60), x.sync()).await.expect("шаг не кончился");
}

// Запись снесли, ключ сменили, и импорт (старта или создания) собрал её уже с новым ключом, а `Edited` ещё
// в очереди: прежнего пира в новой записи нет, снимать его нельзя — отказ и `stale`. Правка после импорта
// применяется от его ключа. Мутация: импорт не запомнен → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_imported_edit_is_not_applied_twice() {
    for ev in [Event::Enable, Event::Created] {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.go();
        // Применённой запомнена запись с прежним ключом.
        x.edit(x.new_mtu()).await;
        x.unlink().await;
        let old = x.stored(|p| p.public_key = KEYS[0].into()).await;
        x.ev(ev);
        x.import_seen().await;
        done(&x).await;
        assert!(x.t().link().is_some(), "{:?}", x.reason());
        x.f.clear();
        let was = old.peer().public_key.clone();
        x.f.rule(&format!(r#""key":"{was}","no":true"#), Reply::Status("no such peer"));
        x.ev(Event::Edited(Box::new(old)));
        done(&x).await;
        assert_eq!((gone(&x, &was), x.t().stale(), x.reason()), (0, false, None), "{}", x.batch_text());
        let next = x.stored(|p| p.public_key = KEYS[1].into()).await;
        x.f.clear();
        x.ev(Event::Edited(Box::new(next)));
        done(&x).await;
        assert_eq!((gone(&x, KEYS[0]), x.t().stale(), x.reason()), (1, false, None), "{}", x.batch_text());
    }
}

// Лежащая запись, ключ сменили, `Edited` в очереди: старт снимает не прежний ключ, а новый (его ещё нет —
// отказ прощён), прежний пир остаётся в записи. Снимает его `Edited`, один раз и без отказа. Мутация: старт
// запомнил запись применённой → прежний пир остался бы навсегда, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_start_before_queued_key_edit_leaves_old_peer_to_it() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.go();
    x.edit(x.new_mtu()).await;
    x.f.clear();
    let old = x.stored(|p| p.public_key = KEYS[0].into()).await;
    let was = old.peer().public_key.clone();
    x.f.rule(&format!(r#""key":"{}","no":true"#, KEYS[0]), Reply::Status("no such peer"));
    x.conf("disabled");
    x.ev(Event::Enable);
    done(&x).await;
    assert_eq!((x.ups(), gone(&x, KEYS[0]), gone(&x, &was)), (vec![true], 1, 0), "{}", x.batch_text());
    x.ev(Event::Edited(Box::new(old)));
    done(&x).await;
    assert_eq!((gone(&x, &was), x.t().stale(), x.reason()), (1, false, None), "{}", x.batch_text());
}
