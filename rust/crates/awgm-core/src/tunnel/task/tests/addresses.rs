//! nativewg с несколькими адресами: устройство прошивка заводит с одним, остальные ставятся на каждом подъёме (R149).

use super::*;

// Мутации: без `put_extra` в `start` / при приёме поднятого / по хуку подъёма → красный. Отказ — строка журнала, а не отказ туннеля.
#[tokio::test(start_paused = true)]
async fn tunnels_r149_extra_addresses_put_on_every_raise() {
    for (conf, ev, fail) in [("disabled", Event::Enable, false), ("running", Event::Boot, false), ("disabled", Event::Enable, true)] {
        let mut x = fx(Be::N, conf, None, |c| c.interface.addresses = vec!["10.0.0.2/32".into(), "10.0.0.3/32".into()]).await;
        if fail {
            x.rec.rule("address replace", Run::Fail);
        }
        x.go();
        x.ev(ev);
        x.sync().await;
        let put: Vec<String> = x.lines().into_iter().filter(|l| l.contains(" address ")).collect();
        assert_eq!(put, [format!("{IP} address replace 10.0.0.3/32 dev nwg2")], "{conf}");
        assert_eq!(x.reason(), None, "{conf}");
        assert_eq!(logged("W", "не все адреса стоят на nwg2").len(), usize::from(fail), "{conf}");
        // Выключили и включили в веб-морде: устройство новое.
        let n = x.lines().len();
        x.hooks(Be::N.burst(11..=11, 110..=110), true).await;
        assert!(x.lines()[n..].iter().any(|l| l.contains(" address replace 10.0.0.3/32")), "{conf}");
    }
}
