//! Политики доступа для страницы: состав вместе с удержанными туннелями и подключения, которые можно поставить выходом.
//! Чтение — под тем же замком, что удержание (`World::policy_lock`): между снятием разрешения и записью о нём туннеля
//! не видно ни там, ни там.

mod steps;
mod write;

pub use write::PolicyError;

use std::hash::{DefaultHasher, Hash, Hasher};

use awgm_proto::manifest::L10n;
use awgm_proto::name::ModuleName;
use awgm_proto::ndms::{owner_of, unlabeled};
use awgm_proto::policies::{Connection, Exit, Owner, Policies, Policy as Out};

use super::own::foreign::of_fircd;
use super::record::{Records, TunnelId};
use super::supervisor::Tunnels;
use super::wan::running;
use super::world::World;
use crate::ndms::hotspot::Bindings;
use crate::ndms::ifaces::Iface;
use crate::ndms::policy::Policy;
use crate::ndms::transport::RciError;

/// Имя компонента FIRC: метки ядра у его интерфейсов нет.
const FIRC: &str = "firc";

/// Туннели, удержанные в политике: чей, его интерфейс и место в полном списке, по возрастанию места. Разрешённый сейчас
/// не удержан, что бы ни говорила его запись: снятие не прошло или роутер перезагрузили.
pub(super) fn held<'a>(records: &'a Records, p: &Policy) -> Vec<(&'a TunnelId, &'a str, u32)> {
    let absent = records.iter().filter_map(|(id, t)| Some((id, t.link()?.ndms(), t))).filter(|(_, n, _)| !p.allows(n));
    let mut all: Vec<_> = absent.flat_map(|(id, n, t)| t.holds().iter().filter(|h| h.policy == p.name).map(move |h| (id, n, h.order))).collect();
    all.sort_unstable_by_key(|(_, _, at)| *at);
    all
}

/// Политика, как её видит человек: удержанный туннель стоит на своём месте.
fn view(p: &Policy, b: &Bindings, records: &Records) -> Out {
    let mut exits: Vec<Exit> = p.permits.iter().map(|i| Exit { interface: i.clone(), held: false }).collect();
    for (_, interface, at) in held(records, p) {
        exits.insert((at as usize).min(exits.len()), Exit { interface: interface.to_owned(), held: true });
    }
    let devices: Vec<String> = b.hosts.iter().filter(|(_, n)| **n == p.name).map(|(mac, _)| mac.clone()).collect();
    let mut segments: Vec<String> = b.segments.iter().filter(|(_, n)| *n == p.name).map(|(i, _)| i.clone()).collect();
    segments.sort_unstable();
    let mut h = DefaultHasher::new();
    // `held` сюда не входит: падение и возврат туннеля — не правка.
    (&p.description, p.standalone, exits.iter().map(|e| &e.interface).collect::<Vec<_>>(), &devices, &segments).hash(&mut h);
    let rev = format!("{:016x}", h.finish());
    Out { name: p.name.clone(), title: p.title().to_owned(), standard: p.standard(), standalone: p.standalone, rev, exits, devices, segments }
}

fn connection(i: &Iface, records: &Records, title: &dyn Fn(&ModuleName) -> L10n) -> Connection {
    let own = records.iter().find(|(_, t)| t.link().is_some_and(|l| l.ndms() == i.id));
    let (owner, text) = match own {
        Some((id, t)) => (Owner::Tunnel { id: id.clone() }, t.name()),
        None => {
            let fircd = of_fircd(i);
            let module = owner_of(&i.description).map(|(m, _)| m).or_else(|| fircd.and(FIRC.parse().ok()));
            let owner = module.map_or(Owner::Router, |name| Owner::Module { title: title(&name), name });
            (owner, fircd.unwrap_or_else(|| unlabeled(&i.description)))
        }
    };
    let title = if text.is_empty() { &i.id } else { text }.to_owned();
    Connection { interface: i.id.clone(), title, owner, up: running(i) }
}

async fn read(w: &World) -> Result<(Vec<Policy>, Bindings), RciError> {
    Ok((w.ndms.policies().await?, w.ndms.policy_bindings().await?))
}

impl Tunnels {
    /// `title` — подпись компонента.
    pub async fn policies(&self, title: &(dyn Fn(&ModuleName) -> L10n + Sync)) -> Result<Policies, RciError> {
        let w = self.world();
        let _turn = w.policy_lock.lock().await;
        let (list, bound) = read(w).await?;
        let map = w.ndms.ifaces().seen().await?;
        let records = &w.store.get().tunnels;
        Ok(Policies {
            policies: list.iter().map(|p| view(p, &bound, records)).collect(),
            connections: map.values().filter(|i| i.global).map(|i| connection(i, records, title)).collect(),
        })
    }
}
