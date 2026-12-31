//! «Скачивать через» (package.md Q6): архивы компонентов идут через выбранный туннель или не идут вовсе.

use super::*;
use crate::update::via_kit::{DEV, UP, delete, lower, raise, touched, up};

const DOWN: &str = "туннель «tun» не работает";

/// Каталог с модулем `aa`; туннель `UP` работает и выбран.
async fn routed(mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
    let x = ix(|d| {
        tree(d, "aa", |_| {});
        mods(d)
    })
    .await;
    x.choose_tunnel().await;
    x
}

impl Ix {
    /// Туннель `UP` работает и выбран.
    pub(super) async fn choose_tunnel(&self) {
        up(&self.w, &self.f).await;
        self.choose(json!(UP)).await;
    }

    async fn choose(&self, via: Value) {
        let (s, v) = self.call("PUT", "/api/settings/updates", &json!({"channel": null, "via": via}).to_string()).await;
        assert_eq!(s, 200, "{v}");
    }

    /// `interface` и `dns` запросов помощнику.
    fn bound(&self) -> Vec<(Option<Value>, Option<Value>)> {
        self.reqs().iter().map(|r| (r.get("interface").cloned(), r.get("dns").cloned())).collect()
    }
}

fn refused_by(e: &OpError, why: &str) {
    assert_eq!((e.code, &*e.message, &e.details), (Code::DownloadFailed, why, &Some(json!({"via": UP}))));
}

// Мутации: интерфейс не передан модулю каталога или архиву по ссылке → красный.
#[tokio::test]
async fn q6_archives_go_through_the_tunnel() {
    let mut x = routed(|_| Vec::new()).await;
    assert_eq!(x.install("aa").await, None);
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    assert_eq!(x.probe(URL).await, None);
    let through = (Some(json!(DEV)), None);
    assert_eq!(x.bound(), [through.clone(), through]);
    x.choose(Value::Null).await;
    assert_eq!(x.probe(URL).await, None);
    assert_eq!(x.bound().last(), Some(&(None, None)));
    x.fin().await;
}

// Туннель лежит или удалён: помощник не запускался, установленное цело, хотя место под новую версию освобождают
// заранее (В2). Мутации: `Ok(None)` вместо отказа; путь выбирается после среза → красный.
#[tokio::test]
async fn q6_no_tunnel_no_download() {
    let mut x = routed(|d| own(d, "aa", "exit 0")).await;
    let need = 16 + disk::SPACE_RESERVE;
    std::fs::write(x.d.join("space"), (need - 1).to_string()).unwrap();
    let files = x.ls("mods/aa/current");
    lower(&x.w, &x.f);
    refused_by(&x.install("aa").await.unwrap(), DOWN);
    refused_by(&x.probe(URL).await.unwrap(), DOWN);
    delete(&x.w).await;
    refused_by(&x.install("aa").await.unwrap(), "туннель, выбранный для загрузок, удалён");
    assert_eq!((x.reqs(), x.ls("mods/aa/current")), (Vec::new(), files));
    x.fin().await;
}

// Принятому файлу сеть не нужна. Мутация: туннель спрашивать и ради него → красный.
#[tokio::test]
async fn q6_local_file_needs_no_tunnel() {
    let mut x = routed(|_| Vec::new()).await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    lower(&x.w, &x.f);
    let req = Request::post("/api/modules/probe-file").header("content-type", "application/octet-stream").body(Body::from("архив")).unwrap();
    assert_eq!(x.app.clone().oneshot(req).await.unwrap().status(), 202);
    x.finished().await;
    assert_eq!((x.pending(), x.bound()), (Some(("x-foo".into(), "0.4.1".into())), vec![(None, None)]));
    x.fin().await;
}

// Q2, Q6: обновление, отказавшее при лежащем туннеле, идёт после его подъёма, одной попыткой; повтор того же состояния
// не повод, новый путь — повод. Мутации: `ready` туннеля не видит → висит; не помнит состояния → лишняя попытка; смена
// пути мимо `ready` → висит; красный.
#[tokio::test(start_paused = true)]
async fn q6_refused_update_waits_for_the_tunnel() {
    let mut h = hold();
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        vec![stale(d, "aa")]
    })
    .await;
    x.fetch(&refuse("aa"));
    // Подъёмов WAN здесь нет.
    let wan_ups = watch::channel(0).1;
    let ready = tokio::spawn(crate::update::watch(x.via.clone(), wan_ups, x.w.bus.tap(), x.wan.clone(), || ()));
    up(&x.w, &x.f).await;
    lower(&x.w, &x.f);
    x.choose(json!(UP)).await;
    h = x.quiet(h).await;
    x.inst.update();
    refused_by(&x.done("aa").await.unwrap(), DOWN);
    raise(&x.w, &x.f);
    x.w.bus.publish(touched());
    assert_eq!(x.done("aa").await.unwrap().message, "E сеть");
    x.w.bus.publish(touched());
    h = x.quiet(h).await;
    assert_eq!(x.bound(), [(Some(json!(DEV)), None)]);
    x.fetch(GOT);
    x.choose(Value::Null).await;
    assert_eq!(x.done("aa").await, None);
    x.fresh("aa");
    x.quiet(h).await;
    ready.abort();
    x.fin().await;
}
