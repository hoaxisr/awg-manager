//! Запись nativewg на прошивке без него: такой она приходит из резервной копии (backup B15).

use super::*;
use crate::ndms::Firmware;
use crate::ndms::firmware::Release;

// Туннель виден с причиной, а роутер не тронут: ни импорта, ни правки. Мутация: проверка прошивки в `native`
// убрана → импорт, красный.
#[tokio::test(start_paused = true)]
async fn nativewg_without_support_sends_nothing() {
    let old = Release { fw: Firmware { major: 5, minor: 1 }, ..Release::kn1810() };
    for release in [None, Some(old)] {
        let mut x = sx().await;
        x.w.release = release;
        for (i, on) in [(A, true), (B, false)] {
            let mut c = sample(i);
            (c.backend, c.enabled) = (Backend::NativeWg, on);
            x.owned(i, move |d, id| record::create(d, id.clone(), c, None, 1)).await;
        }
        x.reset();
        x.go();
        tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(matches!(x.state(A).await, State::Error(Reason::Unsupported(_))), "{:?}", x.state(A).await);

        let old = Box::new(x.rec_of(A).unwrap());
        for (i, ev) in [(A, Event::Edited(old.clone())), (B, Event::Edited(old)), (A, Event::Enable), (B, Event::Created), (A, Event::Disable), (A, Event::Enable)] {
            x.t().x.send(&id(i), ev).unwrap();
            x.sync().await;
        }
        // Включение пользователем — и у стоявшего.
        x.t().set_enabled(&id(B), true).await.unwrap();
        x.sync().await;
        for i in [A, B] {
            assert!(matches!(x.state(i).await, State::Error(Reason::Unsupported(_))), "{i}: {:?}", x.state(i).await);
        }
        assert_eq!((x.posts(), x.lines()), (Vec::new(), Vec::<String>::new()));
        x.t().delete(&id(A)).await.unwrap();
        assert_eq!((x.posts(), x.rec_of(A).is_none()), (Vec::new(), true));
    }
}
