//! Модуль `connections` (BEHAVIOR.md): что открыто через роутер — снимок таблицы conntrack по действию человека.
//! Здесь — старт и остановка по MODULES.md §4.

mod api;
mod classify;
#[cfg(test)]
mod fixtures;
mod flows;
mod groups;
mod keeper;
mod kill;
mod names;
mod proc;
mod query;
mod rules;
mod snapshot;
mod sources;
mod whois;

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;

use awgm_proto::core::Core;
use awgm_proto::events::CoreEvent;
use awgm_proto::{exit, module, start};

use crate::keeper::{Keeper, System};

const NAME: &str = "connections";

fn main() {
    // Хук удаления: вне своих каталогов модуль ничего не создаёт — снимать нечего.
    start::main(async { exit::OK }, |get, stop| run(get, stop, System::router()))
}

/// Модуль от чтения окружения до выхода; результат — код выхода. Файла данных у модуля нет (B2).
async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>, system: System) -> u8 {
    module::run_bare(NAME, get, stop, |core| {
        let keeper = Keeper::new(core.clone(), system);
        (api::router(keeper.clone()), life(core, keeper))
    })
    .await
}

/// Своей работы у модуля нет: он слушает, не закрыли ли панель, — снимок тогда не нужен никому.
async fn life(core: Core, keeper: Arc<Keeper>) -> Result<Infallible, u8> {
    let mut events = start::connected(&core).await?;
    // Ядро сразу говорит, есть ли зрители; узнать это надо до первого запроса, иначе «зрителей нет» снимет его снимок.
    while !matches!(start::next(&mut events).await?, CoreEvent::Viewers { .. }) {}
    start::ready(&core).await?;
    loop {
        if let CoreEvent::Viewers { present: false } = start::next(&mut events).await? {
            keeper.closed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::rig::{Rig, Stop, Vars};
    use awgm_devkit::wired::{foreign_core, manifest, wired};
    use awgm_proto::manifest::{MenuItem, Section, ShellSection};

    async fn rig(name: &str) -> Rig {
        Rig::new(name, NAME).await
    }

    fn nowhere(get: Vars, stop: Stop) -> impl Future<Output = u8> + Send {
        run(get, stop, fixtures::nowhere())
    }

    // B1: каркас подключён.
    #[tokio::test]
    async fn connections_is_wired() {
        wired(async || rig("wired").await, nowhere, api::KILL_PATH).await;
    }

    // Мутация: роутер без `same_version` → красный.
    #[tokio::test]
    async fn connections_refuses_a_foreign_core() {
        let kill = ("POST", api::KILL_PATH, r#"{"proto":"tcp","src":"192.0.2.1","srcPort":1,"dst":"192.0.2.2","dstPort":2}"#);
        let writes = [kill, ("POST", "/api/m/connections/snapshot", ""), ("DELETE", "/api/m/connections/snapshot/a", "")];
        let h = rig("foreign").await;
        foreign_core(&h, h.started(nowhere).await, api::KILL_PATH, &writes).await;
    }

    // B1. Мутация: лишнее право или ключ → красный.
    #[test]
    fn connections_manifest_asks_only_for_reading() {
        let m = manifest(include_bytes!("../manifest.json"), NAME, env!("CARGO_PKG_NAME"));
        assert_eq!(serde_json::to_value(&m.capabilities).unwrap(), serde_json::json!(["tunnels.read", "ndms.read"]));
        assert_eq!(m.reads, [groups::GROUPS, names::PEERS, flows::CONNECTIONS]);
        assert_eq!(m.executors, []);
        assert_eq!(m.requires.modules, Vec::<awgm_proto::name::ModuleName>::new());
        for list in [&m.resources, &m.streams, &m.public, &m.shares] {
            assert_eq!(list, &Vec::<String>::new());
        }
        let [MenuItem { section, id, href, order, .. }] = &m.menu[..] else { panic!("{:?}", m.menu) };
        assert_eq!(section, &Section::Shell(ShellSection::Status));
        // «Обзор» — 100, «Монитор трафика» — 200 (`navMenu.ts`).
        assert_eq!((id.as_str(), href.as_str(), *order), (NAME, "/connections", 300));
        assert_eq!(m.ui.routes, ["/connections"]);
    }
}
