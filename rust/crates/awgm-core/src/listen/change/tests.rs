mod propose;
mod confirm;

use std::os::unix::fs::PermissionsExt;

use awgm_devkit::{Reply, free_port};
use awgm_proto::events::HookName;
use serde_json::{Value, json};
use tokio::time::advance;

use super::*;
use crate::conn::tests::settle;
use crate::listen::tests::{Panel, first_list_failed, lo, panel, panel_on, refuses, serves, unattached};
use crate::listen::{first, spawn};
use crate::ndms::hooks::HookKind;

fn choice(port: u16, interfaces: &[&str]) -> data::Listen {
    data::Listen { port: port.try_into().unwrap(), interfaces: interfaces.iter().map(|i| (*i).to_owned()).collect() }
}

/// Открыты оба набора: `127.0.0.1` и `127.0.0.2` на прежнем порту и на `port`.
struct Changing {
    p: Panel,
    port: u16,
    token: String,
}

/// Панель на `Bridge0` = `127.0.0.2`, порт которой просят сменить.
async fn changing() -> Changing {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    let Ok(Changed::Pending { token, .. }) = p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await else { panic!("смена не началась") };
    Changing { p, port, token: token.as_str().to_owned() }
}

impl Changing {
    fn at(&self, n: u8) -> SocketAddrV4 {
        lo(n, self.port)
    }

    async fn confirm(&self, token: &str, at: SocketAddrV4) -> bool {
        self.p.listen.confirm(token, at.into()).await.unwrap()
    }

    async fn both(&self) {
        self.p.listens(&[self.p.at(1), self.p.at(2), self.at(1), self.at(2)]).await;
    }

    async fn reverted(&self) {
        self.p.listens(&[self.p.at(1), self.p.at(2)]).await;
        serves(self.p.at(2)).await;
        refuses(self.at(1));
        refuses(self.at(2));
        assert_eq!(self.p.view().await.pending, None);
    }
}

/// Модуль `hello` назвал порт целью публикации.
pub(crate) fn publish(c: &mut data::CoreData, port: u16) {
    let claims = json!({"home": {"hello": [{"pathPrefix": "/", "target": {"port": port}}]}});
    c.publications = serde_json::from_value(json!({"claims": claims})).unwrap();
}

/// Модуль `hello` открыл порт на WAN.
pub(crate) fn open_port(c: &mut data::CoreData, proto: &str, port: u16) {
    c.ports.insert(format!("{proto}/{port}").parse().unwrap(), serde_json::from_value(json!({"module": "hello"})).unwrap());
}

async fn pass(secs: u64) {
    advance(Duration::from_secs(secs)).await;
    settle().await;
}

impl Panel {
    fn file(&self) -> String {
        std::fs::read_to_string(self.d.join("core.json")).unwrap()
    }

    async fn view(&self) -> View {
        self.listen.view().await.unwrap()
    }
}
