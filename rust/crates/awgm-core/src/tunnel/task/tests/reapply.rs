//! Полное применение записи: включение не нами и правки, стоявшие в это время в очереди.

use super::*;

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
