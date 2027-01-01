//! Удаление модуля, который принял серверы из Keenetic: сам сервер остаётся, судьба остального — по настройкам.

use super::*;
use crate::grant::granted;
use crate::ndms::adopt::{Adopted, Records};
use awgm_proto::ndms::{AclPair, AclSet};

const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAE=";
const OTHER: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAI=";

impl Ix {
    /// `aa` принял `Wireguard2` и `Wireguard3`, `bb` — `Wireguard4`; у каждого — по строке на вход и на выход. Ключ
    /// `Wireguard3` потом сменили. Первой строкой списка — правило человека.
    async fn adopted(&self) {
        let all = [("aa", "Wireguard2"), ("aa", "Wireguard3"), ("bb", "Wireguard4")];
        let record = |(who, id): (&str, &str)| (id.to_owned(), Adopted { module: name(who), own_id: id.to_lowercase().parse().unwrap(), public_key: KEY.into() });
        let records: Records = all.into_iter().map(record).collect();
        self.w.store.update(move |d| { d.adopted = records; Ok::<(), ()>(()) }).await.unwrap();
        let mut ssh = port_line("x", 22);
        ssh["description"] = "ssh".into();
        self.f.acl(|l, _| l.push(ssh));
        let pair = || vec![AclPair { from: "10.20.0.0/24".into(), to: "192.168.1.0/24".into() }];
        for (who, id) in all {
            self.f.set_iface(id, json!({"type": "Wireguard", "description": "Дом", "wireguard": {"public-key": KEY}}));
            self.w.ndms.set_acl(&granted(), &name(who), id, &AclSet { permit: pair(), permit_out: pair() }).await.unwrap();
        }
        self.f.set_iface("Wireguard3", json!({"wireguard": {"public-key": OTHER}}));
        self.f.clear();
    }

    /// Списки строк по порядку, свои списки на выход с привязкой и кого ядро помнит.
    fn stands(&self) -> (String, String, String) {
        let lines = self.f.acl(|l, _| l.iter().map(|l| l["acl"].as_str().unwrap().to_owned()).collect::<Vec<_>>());
        let bound = self.f.acl_out(|b, _| b.iter().map(|(i, _)| i.clone()).collect::<Vec<_>>());
        let known = self.w.store.get().adopted.keys().cloned().collect::<Vec<_>>();
        (lines.join(" "), bound.join(" "), known.join(" "))
    }

    /// Команды самому интерфейсу: его состоянию и описанию.
    fn touched(&self) -> bool {
        self.f.posts().iter().any(|p| ["Wireguard2", "Wireguard4"].iter().any(|id| !p["interface"][*id].is_null()))
    }
}

const HELD: &str = "_WEBADMIN_Wireguard2 AWGM_Wireguard2";
const THEIRS: &str = "_WEBADMIN_Wireguard4 AWGM_Wireguard4";

// R150: «с сохранением настроек» принятый работает как работал, и поставленный снова модуль его узнаёт; вместе с
// настройками уходят строки доступа модуля (список на выход привязан) и память. Сменивший ключ — уже не его: строки
// снимаются всегда. Мутации: `purge` не щадит принятых; щадит по записи, а не по ключу; щадит и без записи;
// `close_adopted` или `forget_all_adopted` не зовутся; зовутся и при `Keep`; список на выход не отвязан: красный.
#[tokio::test]
async fn uninstall_adopted_follow_settings() {
    for settings in [Settings::Keep, Settings::Delete] {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
        x.adopted().await;
        assert_eq!(x.uninstall("aa", settings, false).await, None);
        let want = match settings {
            Settings::Keep => (format!("USER {HELD} {THEIRS}"), "Wireguard2 Wireguard3 Wireguard4".to_owned(), "Wireguard2 Wireguard3 Wireguard4".to_owned()),
            Settings::Delete => (format!("USER {THEIRS}"), "Wireguard3 Wireguard4".to_owned(), "Wireguard4".to_owned()),
        };
        assert_eq!(x.stands(), want);
        assert!(!x.touched(), "{:?}", x.f.posts());
        x.gone().await;
        x.fin().await;
    }
}

// R150: роутер отказал — модуль, его настройки и память о принятом на месте; «Удалить всё равно» забывает и снимает
// всё, что снимается. Мутации: отказ — лишь `W`; память стёрта до отказа; с `force` забыто после `purge`: красный.
#[tokio::test]
async fn uninstall_adopted_refused_by_ndms() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
    x.adopted().await;
    x.f.rule(r#""acl":"_WEBADMIN_Wireguard2""#, Reply::Status("boom"));
    let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
    assert_eq!((e.code, e.forcible), (Code::NdmsRejected, true), "{e:?}");
    assert!(e.message.contains("Wireguard2"), "{e:?}");
    assert!(x.has("data/aa.json"));
    assert_eq!(x.stands().2, "Wireguard2 Wireguard3 Wireguard4");
    assert_eq!(x.uninstall("aa", Settings::Delete, true).await, None);
    let (lines, _, known) = x.stands();
    assert_eq!((lines, known), (format!("USER _WEBADMIN_Wireguard2 {THEIRS}"), "Wireguard4".to_owned()));
    x.gone().await;
    x.fin().await;
}
